use super::*;
mod declared;
mod positions;
pub(super) use declared::Declarations;
mod dynamic;
mod extensions;
mod idioms;
pub(super) mod kotlin;
mod swift;
pub(in crate::edges) use dynamic::php_mask;
pub(super) use dynamic::php_properties;
pub(super) use swift::swift_annotations;
use variables::{Source, Variables};

const UNIQUE_IMPL: &str =
    "interface-typed receiver call resolved to the unique TypeScript implementation";
const INTERFACE_IMPL: &str = "interface-typed receiver call carried to an implementing method";
// Both scans operate on byte-preserving masked text. A dot before a
// receiver selects a property (including optional access), except for spread.
fn selector_prefix(prefix: &str) -> bool {
    let before = prefix.trim_end();
    before.ends_with('#') || before.ends_with('.') && !before.ends_with("...")
}

fn js_this_prefix(prefix: &str) -> Option<usize> {
    let before_dot = prefix.trim_end().strip_suffix('.')?;
    let before_opt = before_dot
        .strip_suffix('?')
        .unwrap_or(before_dot)
        .trim_end();
    let before_this = before_opt.strip_suffix("this")?;
    (!before_this
        .as_bytes()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$')
        && !selector_prefix(before_this))
    .then_some(before_this.len())
}

fn js_receiver_calls() -> &'static regex::Regex {
    re!(r"([\w$]+)\s*\??\.\s*([\w$]+)\s*(?:<[^>\n;{}()]*>)?\s*(?:\?\.\s*)?\(")
}

// Read only the adjacent tokens, never the entire body before each call.
fn python_self_prefix(prefix: &str) -> bool {
    let Some(left) = prefix.trim_end().strip_suffix('.') else {
        return false;
    };
    let Some(before) = left.trim_end().strip_suffix("self") else {
        return false;
    };
    !before
        .as_bytes()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

fn scope(from: &Symbol, to: &Symbol) -> &'static str {
    if from.file_path == to.file_path {
        "file"
    } else {
        "module"
    }
}
pub(in crate::edges) fn rank(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let (a, b) = (directory(a), directory(b));
    if a == b {
        return 1;
    }
    let common = a
        .split('/')
        .zip(b.split('/'))
        .take_while(|(a, b)| a == b)
        .count();
    2 + a.split('/').count() + b.split('/').count() - 2 * common
}
impl<'a> Index<'a> {
    pub(super) fn lookup(&self, owner: &str, name: &str) -> Option<(&'a Symbol, bool)> {
        let mut owner = owner;
        for depth in 0..32 {
            if let Some(s) = self.methods.get(owner).and_then(|m| m.get(name)) {
                return Some((*s, depth > 0));
            }
            // A single parent chain is not Python's multiple-inheritance
            // MRO. Keep direct initializers, but never guess across a fork.
            if name == "__init__" && self.python_multiple_bases.contains(owner) {
                return None;
            }
            owner = self.parent.get(owner)?;
        }
        None
    }
    // Follow the same order and bound as typed_members when recovering
    // the declaration of an inherited property.
    fn field_declaration(&self, owner: &str, name: &str) -> Option<&'a Symbol> {
        let mut owner = owner;
        for _ in 0..32 {
            if let Some(field) = self.fields.get(owner).and_then(|fields| fields.get(name)) {
                return Some(*field);
            }
            owner = self.parent.get(owner)?;
        }
        None
    }
    fn implementation(&self, owner: &str, name: &str) -> Option<&'a Symbol> {
        match self.descendant_methods(owner, name, 1, |_| true)[..] {
            [only] => Some(only),
            _ => None,
        }
    }
    /// Every distinct method a call through the interface `owner` can
    /// dispatch to, excluding `declared`. Empty past the fan-out cap, where
    /// a guess at the target is worth less than no edge, and for a static
    /// method, which does not dispatch.
    fn implementations(
        &self,
        owner: &str,
        name: &str,
        declared: Option<&Symbol>,
    ) -> Vec<&'a Symbol> {
        if declared.is_some_and(is_static) {
            return Vec::new();
        }
        let mut result = self.descendant_methods(owner, name, INTERFACE_FANOUT_CAP, |m| {
            declared.is_none_or(|d| d.id != m.id) && !m.bodyless && !is_static(m)
        });
        if result.len() > INTERFACE_FANOUT_CAP {
            return Vec::new();
        }
        result.sort_by(|a, b| a.id.cmp(&b.id));
        result
    }
    /// The distinct methods named `name` that the subtypes of `owner`
    /// declare or inherit and `keep` accepts. The walk stops at the first
    /// one past `limit`, so a caller that rejects more than `limit` targets
    /// pays for `limit + 1` of them, however many subtypes there are.
    fn descendant_methods(
        &self,
        owner: &str,
        name: &str,
        limit: usize,
        keep: impl Fn(&Symbol) -> bool,
    ) -> Vec<&'a Symbol> {
        let mut stack = vec![(owner, 0)];
        let mut seen = HashSet::new();
        let mut ids = HashSet::new();
        let mut result: Vec<&Symbol> = Vec::new();
        while let Some((o, depth)) = stack.pop() {
            if depth > 16 || !seen.insert(o) {
                continue;
            }
            for &child in self.children.get(o).into_iter().flatten() {
                #[cfg(test)]
                DESCENDANT_LOOKUPS.with(|n| n.set(n.get() + 1));
                if let Some((m, _)) = self.lookup(child, name) {
                    if keep(m) && ids.insert(m.id.as_str()) {
                        result.push(m);
                        if result.len() > limit {
                            return result;
                        }
                    }
                }
                stack.push((child, depth + 1));
            }
        }
        result
    }
    /// A Java or Kotlin interface method with a body that `owner` inherits
    /// without redefining it. Only the most specific declarations count, so
    /// an abstract redeclaration in a subinterface hides the default it
    /// overrides; exactly one remaining default resolves.
    fn interface_default(&self, owner: &str, name: &str) -> Option<&'a Symbol> {
        let mut queue = std::collections::VecDeque::from([(owner, 0)]);
        let mut seen = HashSet::new();
        let mut declared: Vec<(&str, &Symbol)> = Vec::new();
        while let Some((o, depth)) = queue.pop_front() {
            if depth > 32 || !seen.insert(o) {
                continue;
            }
            if depth > 0 && self.interfaces.contains(o) {
                if let Some(m) = self
                    .methods
                    .get(o)
                    .and_then(|m| m.get(name))
                    .filter(|m| !is_static(m))
                {
                    declared.push((o, *m));
                    continue;
                }
            }
            for &next in self.supers.get(o).into_iter().flatten() {
                queue.push_back((next, depth + 1));
            }
        }
        let specific: Vec<_> = declared
            .iter()
            .filter(|(o, _)| {
                !declared
                    .iter()
                    .any(|(other, _)| other != o && self.extends(other, o))
            })
            .map(|(_, m)| *m)
            .collect();
        let [only] = specific[..] else {
            return None;
        };
        let default = match only.language.as_str() {
            "Java" => re!(r"\bdefault\s").is_match(&only.signature),
            _ => !only.bodyless,
        };
        default.then_some(only)
    }
    /// Whether `ancestor` is a supertype of `owner`, at any distance.
    fn extends(&self, owner: &str, ancestor: &str) -> bool {
        let mut stack = vec![(owner, 0)];
        let mut seen = HashSet::new();
        while let Some((o, depth)) = stack.pop() {
            if depth > 32 || !seen.insert(o) {
                continue;
            }
            for &next in self.supers.get(o).into_iter().flatten() {
                if next == ancestor {
                    return true;
                }
                stack.push((next, depth + 1));
            }
        }
        false
    }
}
// Past this many implementations an interface call is left at the
// interface method, as the Go resolver does.
const INTERFACE_FANOUT_CAP: usize = 8;
#[cfg(test)]
thread_local! {
    // Subtypes examined by descendant_methods, so tests can bound its work.
    pub(super) static DESCENDANT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn is_static(method: &Symbol) -> bool {
    re!(r"(?:^|\s)static\s").is_match(&method.signature)
}
#[derive(Clone, Copy)]
struct Site<'a> {
    receiver: &'a str,
    method: &'a str,
    // Byte offset of the opening parenthesis or Objective-C message bracket.
    arg_open: Option<usize>,
    resolved: bool,
}
impl Site<'_> {
    /// A nested factory can disambiguate overloaded methods when its
    /// return type intersects exactly one candidate's parameter types.
    fn overload<'s>(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        candidates: impl Iterator<Item = &'s Symbol>,
    ) -> Option<&'s Symbol> {
        let open = self.arg_open?;
        if block.as_bytes().get(open) != Some(&b'(') {
            return None;
        }
        let returns = idx.returns.get(from.file_path.as_str())?;
        let end = idioms::after_args(block, open)?;
        let mut args = &block[open + 1..end - 1];
        let mut types = HashSet::new();
        loop {
            let end = routes::delimiter(args, ',').unwrap_or(args.len());
            if let Some(factory) = re!(r"^([A-Za-z_]\w*)\s*\(").captures(args[..end].trim()) {
                if let Some(names) = returns.get(&factory[1]) {
                    types.extend(names.iter().map(String::as_str));
                }
            }
            if end == args.len() {
                break;
            }
            args = &args[end + 1..];
        }
        if types.is_empty() {
            return None;
        }
        let mut matches = candidates.filter(|to| {
            signature::names(signature::parts(to).0, true)
                .iter()
                .any(|name| types.contains(*name))
        });
        match (matches.next(), matches.next()) {
            (Some(s), None) => Some(s),
            _ => None,
        }
    }

    fn detail(&self) -> String {
        format!("{}.{}", self.receiver, self.method)
    }
    fn call(
        &self,
        from: &Symbol,
        to: &Symbol,
        confidence: f64,
        reason: &str,
        resolution: &str,
    ) -> Relation {
        let mut r = resolved_call(from, to, confidence, reason, scope(from, to), resolution);
        evidence(&mut r, from, "call_site", &self.detail());
        r
    }
}
impl<'a> Calls<'a> {
    fn qualified_receiver<'s>(&self, block: &'s str, token: regex::Match<'s>) -> &'s str {
        let short = variables::receiver_name(&self.source.language, token.as_str());
        let before = &block[..token.start()];
        if matches!(
            self.source.language.as_str(),
            "Java" | "Swift" | "TypeScript"
        ) && crate::unicode::capitalised(short)
            && before.ends_with('.')
        {
            let prefix = before
                .rsplit(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '_' | '.'))
                .next()
                .unwrap();
            if crate::unicode::capitalised(prefix)
                || self
                    .bindings
                    .contains_key(prefix.split('.').next().unwrap())
            {
                return &block[before.len() - prefix.len()..token.end()];
            }
        }
        short
    }
    fn named<'s>(&'s self, name: &str) -> impl Iterator<Item = &'a Symbol> + Clone + 's {
        self.global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| compatible(&self.source.language, &s.language))
    }
    // `import { Cache as Store }` binds Store as a value. The local spelling is
    // not a type, so a static call stays on the import pass.
    fn js_imported_alias(&self, name: &str) -> bool {
        if !js(&self.source.language) {
            return false;
        }
        let root = name.split('.').next().unwrap_or(name);
        if name != root || self.named(root).any(is_type) {
            return false;
        }
        self.bindings.get(root).is_some_and(|binding| {
            !binding.module
                && !binding.js_namespace
                && binding
                    .js_authored_member
                    .as_deref()
                    .is_some_and(|member| member != root && member != "default")
        })
    }
    fn foreign_js_imports(
        &self,
        source: &File,
    ) -> std::sync::Arc<HashMap<String, imports::OwnedJsBinding>> {
        if let Some(found) = self.foreign_js_imports.borrow().get(&source.path) {
            return found.clone();
        }
        let text = edge_source(source);
        let scanned = imports::scan(source, &text, self.modules, &mut |_| {});
        let bindings: std::sync::Arc<HashMap<String, imports::OwnedJsBinding>> =
            std::sync::Arc::new(
                scanned
                    .into_iter()
                    .map(|(name, binding)| (name, binding.owned_js()))
                    .collect(),
            );
        self.foreign_js_imports
            .borrow_mut()
            .insert(source.path.clone(), bindings.clone());
        bindings
    }
    fn receiver_types<'s>(
        &'s self,
        source: &File,
        from: &Symbol,
        name: &str,
    ) -> (
        type_imports::Choice<'a>,
        impl Iterator<Item = &'a Symbol> + Clone + 's,
    ) {
        let root = name.split('.').next().unwrap();
        let named_leaf =
            hierarchy::last_segment(self.type_imports.lookup_name(source, Some(from), name));
        let same_file = source.path == self.source.path;
        let scanned = (js(&source.language) && !same_file && !self.named(named_leaf).any(is_type))
            .then(|| self.foreign_js_imports(source));
        let local_binding = same_file.then(|| self.bindings.get(root)).flatten();
        let foreign_binding = scanned.as_ref().and_then(|bindings| bindings.get(root));
        // Use the authored import spelling. Following a default export can
        // rewrite `member` to the class name even when the local binding is
        // not an `as` alias.
        let imported = local_binding
            .map(|b| (b.module, b.js_namespace, b.js_authored_member.as_deref()))
            .or_else(|| {
                foreign_binding.map(|b| (b.module, b.js_namespace, b.js_authored_member.as_deref()))
            })
            .filter(|(module, namespace, _)| !module && !namespace)
            .and_then(|(_, _, member)| member)
            .filter(|member| {
                *member != root && *member != "default" && crate::unicode::capitalised(member)
            });
        let rewritten = imported
            .filter(|_| js(&source.language) && !self.named(named_leaf).any(is_type))
            .map(|member| {
                if name == root {
                    member.to_owned()
                } else {
                    format!("{member}{}", &name[root.len()..])
                }
            });
        let lookup = rewritten.as_deref().unwrap_or(name);
        let candidates = self
            .named(hierarchy::last_segment(self.type_imports.lookup_name(
                source,
                Some(from),
                lookup,
            )))
            .filter(|s| is_type(s));
        // Same-file TypeScript already constrains through the caller's
        // imports. Cross-file lookups keep the previous unconstrained
        // fallback unless an alias rewrite needs the declaring import.
        let choice = if !same_file && rewritten.is_some() {
            self.type_imports
                .choose_js(source, name, foreign_binding, candidates.clone())
        } else {
            let binding = if same_file { local_binding } else { None };
            self.type_imports
                .choose(source, Some(from), name, binding, candidates.clone())
        };
        (choice, candidates)
    }

    fn js_imported_property_owner(
        &self,
        declaring: &Symbol,
        ty: &str,
        binding: &imports::Binding<'_>,
    ) -> Option<&'a Symbol> {
        if binding.module || binding.js_namespace {
            return None;
        }
        let member = binding
            .member
            .as_deref()
            .or(binding.js_authored_member.as_deref())
            .unwrap_or(ty);
        let mut candidates = self
            .named(hierarchy::last_segment(member))
            .filter(|s| is_type(s) && binding.matches_call(&declaring.file_path, &s.file_path));
        match (candidates.next(), candidates.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    }
    fn js_property_owner(
        &self,
        idx: &Index<'_>,
        declaring: &Symbol,
        ty: &str,
        method: Option<&str>,
    ) -> Option<&'a Symbol> {
        // The property type belongs to the declaring class, which may live in
        // another file from the call. Resolve it through that file's imports.
        if declaring.language == "JavaScript" {
            let root = ty.split('.').next().unwrap();
            if declaring.file_path == self.source.path {
                if let Some(binding) = self.bindings.get(root) {
                    if let Some(owner) = self.js_imported_property_owner(declaring, ty, binding) {
                        return Some(owner);
                    }
                }
            } else if let Some(source) = self.modules.file(&declaring.file_path) {
                let foreign = self.foreign_js_imports(source);
                if let Some(owned) = foreign.get(root) {
                    let binding = owned.as_binding();
                    if let Some(owner) = self.js_imported_property_owner(declaring, ty, &binding) {
                        return Some(owner);
                    }
                }
            }
        }
        self.receiver_owner(idx, declaring, ty, method)
    }
    /// A qualified spelling such as `m.Item` may resolve through the import
    /// or namespace root. An unknown root must not fall back to the leaf name.
    fn js_qualified_type_known(&self, ty: &str) -> bool {
        let Some((root, _)) = ty.split_once('.') else {
            return true;
        };
        if self.bindings.contains_key(root) {
            return true;
        }
        if self
            .named(root)
            .any(|s| is_type(s) || matches!(s.kind.as_str(), "module" | "namespace"))
        {
            return true;
        }
        self.js
            .get(self.source.path.as_str())
            .is_some_and(|scan| scan.namespace.contains_key(root))
    }
    fn js_typed_owners(
        &self,
        idx: &Index<'_>,
        declaring: &Symbol,
        ty: &str,
        method: Option<&str>,
    ) -> Vec<&'a Symbol> {
        let mut owners = Vec::new();
        for member in ty.split('|').map(str::trim).filter(|part| !part.is_empty()) {
            if !self.js_qualified_type_known(member) {
                continue;
            }
            if let Some(owner) = self.js_property_owner(idx, declaring, member, method) {
                if !owners.iter().any(|seen: &&Symbol| seen.id == owner.id) {
                    owners.push(owner);
                }
            }
        }
        owners
    }
    /// Emit the method, interface, and TypeScript implementation edges for one
    /// typed receiver owner. Union and single-owner calls share this tail so
    /// inherited confidence, interface fan-out, and abstract `UNIQUE_IMPL`
    /// edges cannot drift apart.
    fn emit_owner_method(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        call: &Site<'_>,
        container: &str,
        method: &Symbol,
        inherited: bool,
        mut confidence: f64,
        reason: &str,
        send: &dyn Fn(&Site<'_>, Relation, &mut dyn FnMut(Relation)),
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        if method.id == from.id {
            return false;
        }
        let method = self.definition(method);
        let inherited_reason;
        let reason = if inherited {
            confidence = confidence.min(0.82);
            inherited_reason = format!("{reason} (inherited from a base type)");
            inherited_reason.as_str()
        } else {
            reason
        };
        send(
            call,
            call.call(from, method, confidence, reason, "type_inferred"),
            emit,
        );
        if matches!(
            from.language.as_str(),
            "Java" | "Kotlin" | "C#" | "Python" | "TypeScript"
        ) && idx.interfaces.contains(container)
        {
            for to in idx.implementations(container, call.method, Some(method)) {
                if to.id != from.id {
                    send(
                        call,
                        call.call(
                            from,
                            to,
                            confidence.min(0.7),
                            INTERFACE_IMPL,
                            "type_inferred",
                        ),
                        emit,
                    );
                }
            }
        }
        if from.language == "TypeScript" && method.signature.trim().starts_with("abstract ") {
            if let Some(imp) = idx
                .implementation(container, call.method)
                .filter(|s| s.id != method.id)
            {
                send(
                    call,
                    call.call(
                        from,
                        imp,
                        confidence.min(0.72),
                        UNIQUE_IMPL,
                        "type_inferred",
                    ),
                    emit,
                );
            }
        }
        true
    }

    /// Resolve one typed owner when method lookup missed: TypeScript unique
    /// implementation, then interface implementations.
    fn emit_missing_typed_owner(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        call: &Site<'_>,
        container: &str,
        score: f64,
        send: &dyn Fn(&Site<'_>, Relation, &mut dyn FnMut(Relation)),
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        if from.language != "TypeScript" {
            return false;
        }
        if let Some(imp) = idx.implementation(container, call.method) {
            return self.emit_owner_method(
                idx,
                from,
                call,
                container,
                imp,
                false,
                score.min(0.72),
                UNIQUE_IMPL,
                send,
                emit,
            );
        }
        if idx.interfaces.contains(container) {
            let targets = idx.implementations(container, call.method, None);
            for &to in targets.iter().filter(|to| to.id != from.id) {
                send(
                    call,
                    call.call(from, to, score.min(0.7), INTERFACE_IMPL, "type_inferred"),
                    emit,
                );
            }
            return !targets.is_empty();
        }
        false
    }

    fn resolve_typed_owner(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        call: &Site<'_>,
        container: &str,
        score: f64,
        why: &str,
        send: &dyn Fn(&Site<'_>, Relation, &mut dyn FnMut(Relation)),
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        if let Some((method, inherited)) = idx.lookup(container, call.method) {
            return self.emit_owner_method(
                idx, from, call, container, method, inherited, score, why, send, emit,
            );
        }
        self.emit_missing_typed_owner(idx, from, call, container, score, send, emit)
    }

    fn emit_js_union_owners(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        call: &mut Site<'_>,
        owners: Vec<&'a Symbol>,
        score: f64,
        why: &str,
        send: &dyn Fn(&Site<'_>, Relation, &mut dyn FnMut(Relation)),
        emit: &mut dyn FnMut(Relation),
    ) {
        for owner in owners {
            let _ = self.resolve_typed_owner(idx, from, call, &owner.id, score, why, send, emit);
        }
        call.resolved = true;
    }

    fn js_binding_active(
        &self,
        from: &Symbol,
        js_bindings: Option<&crate::syntax::js_properties::LocalBindings>,
        callable_range: &std::ops::Range<usize>,
        name: &str,
    ) -> bool {
        if !js(&from.language) {
            return false;
        }
        let root = name.split('.').next().unwrap_or(name);
        let Some(bindings) = js_bindings else {
            return false;
        };
        bindings.has_any_in(root, callable_range)
    }

    /// One JS/TS shadowing check against the file scan: parameters, typed
    /// locals, live loaders, then lexical shadows. `vars.shadow_at` is only
    /// the timeout fallback when the binding parse did not complete.
    fn js_receiver_shadowed(
        &self,
        from: &Symbol,
        vars: &Variables,
        js_bindings: Option<&crate::syntax::js_properties::LocalBindings>,
        offset: usize,
        name: &str,
        open: Option<usize>,
    ) -> bool {
        if !js(&from.language) {
            return false;
        }
        let root = name.split('.').next().unwrap_or(name);
        if from
            .parameter_names
            .as_deref()
            .is_some_and(|params| params.iter().any(|p| p == root))
        {
            return true;
        }
        if let Some(pos) = open {
            if let Some(bindings) = js_bindings {
                if bindings.at(root, offset + pos).is_some() {
                    return true;
                }
            } else if vars.shadow_at(root, pos).is_some() {
                return true;
            }
            let live_local_loader = self.bindings.get(root).is_some_and(|binding| {
                binding.js_local_loader
                    && if binding.js_whole_require {
                        self.js
                            .get(self.source.path.as_str())
                            .is_some_and(|scan| scan.require_visible(root, offset + pos))
                    } else {
                        binding.js_namespace
                    }
            });
            if !live_local_loader
                && self
                    .js
                    .get(self.source.path.as_str())
                    .is_some_and(|scan| scan.shadows_receiver(root, offset + pos))
            {
                return true;
            }
        }
        false
    }

    fn js_local_typed(
        &self,
        from: &Symbol,
        vars: &Variables,
        js_bindings: Option<&crate::syntax::js_properties::LocalBindings>,
        offset: usize,
        call: &Site<'_>,
    ) -> bool {
        if !js(&from.language) {
            return false;
        }
        let root = call.receiver.split('.').next().unwrap_or(call.receiver);
        if let Some(bindings) = js_bindings {
            call.arg_open
                .and_then(|pos| bindings.at(root, offset + pos))
                .is_some_and(|b| {
                    !matches!(
                        b.kind,
                        crate::syntax::js_properties::BindingKind::Value(None)
                    )
                })
        } else {
            vars.methods.contains_key(call.receiver)
        }
    }
    // The bare-call scanner excludes names after a dot. Resolve a qualified
    // new expression as a type path, never as a call to its final identifier.
    pub(super) fn java_qualified_constructors(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        full: bool,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !block.contains("new") || !block.contains('.') {
            return;
        }
        let masked = resolver::masked(block);
        let mut seen = HashSet::new();
        for cap in re!(r"\bnew\s+((?:[\w$]+\s*\.\s*)+[\w$]+)\s*(?:<[^;{}()]*>\s*)?\(")
            .captures_iter(&masked)
        {
            let site = offset + cap.get(1).unwrap().start();
            // Java call blocks span whole lines, including adjacent methods.
            if !(from.source_start_byte..from.source_end_byte).contains(&site) {
                continue;
            }
            let name: String = cap[1].split_whitespace().collect();
            let (choice, _) = self.receiver_types(self.source, from, &name);
            choice.emit_constructor(|to, confidence, reason, resolution| {
                let first = seen.insert(&to.id);
                if !first && self.sites.is_none() {
                    return;
                }
                let mut edge = resolved_call(from, to, confidence, reason, "module", resolution);
                edge.kind = "CONSTRUCTS".into();
                if let Some(output) = self.sites {
                    let terminal = name.rsplit('.').next().unwrap();
                    output.token(
                        &edge,
                        terminal,
                        offset + cap.get(1).unwrap().end() - terminal.len(),
                    );
                }
                if !first {
                    return;
                }
                if full {
                    let line = self.line_starts.partition_point(|&start| start <= site);
                    edge.evidence.push(Evidence::new(
                        "call_site",
                        &from.file_path,
                        line,
                        line,
                        &cap[1],
                    ));
                }
                emit(edge);
            });
        }
    }

    fn nearest(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        name: &str,
        method: Option<&str>,
    ) -> Option<&'a Symbol> {
        // A field's spelling belongs to its declaration, which can be in a
        // different file from the call. Never apply the caller's imports
        // or proximity ranking to that type.
        let source = if from.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&from.file_path)?
        };
        let (choice, candidates) = self.receiver_types(source, from, name);
        let owner = choice.or_else(|| {
            candidates.clone().min_by_key(|s| {
                (
                    method.is_some_and(|method| idx.lookup(&s.id, method).is_none()),
                    rank(&s.file_path, &source.path),
                )
            })
        })?;
        // Lookup chose a type. Its member may live in a different partial
        // declaration of that same type, even if another namespace has a
        // namesake with a matching method.
        if from.language == "C#" {
            if let Some(member) = method {
                let mut parts = candidates.filter(|s| {
                    self.type_imports.partial_class([owner, *s].into_iter())
                        && idx.lookup(&s.id, member).is_some()
                });
                if let (Some(part), None) = (parts.next(), parts.next()) {
                    return Some(part);
                }
            }
        }
        Some(owner)
    }
    fn definition<'s>(&self, method: &'s Symbol) -> &'s Symbol
    where
        'a: 's,
    {
        if method.language != "C++" || !method.bodyless {
            return method;
        }
        super::super::full_c::definition(
            method,
            self.global
                .get(method.name.as_str())
                .map_or(&[][..], Vec::as_slice),
        )
        .unwrap_or(method)
    }
    fn commonjs_visible(&self, name: &str, pos: usize) -> bool {
        !matches!(self.source.language.as_str(), "JavaScript" | "TypeScript")
            || self
                .js
                .get(self.source.path.as_str())
                .is_some_and(|scan| scan.require_visible(name, pos))
    }

    pub(super) fn commonjs_top_level(
        &self,
        idx: &Index<'a>,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !self.bindings.keys().any(|name| {
            self.commonjs_object(idx, name)
                .is_some_and(|methods| !methods.is_empty())
        }) {
            return;
        }
        let source = resolver::masked(block);
        let file = Symbol {
            id: self.source.id.clone(),
            ..Default::default()
        };
        for c in js_receiver_calls().captures_iter(&source) {
            let receiver = c.get(1).unwrap();
            let Some(to) = self
                .commonjs_object(idx, receiver.as_str())
                .and_then(|m| m.get(&c[2]))
            else {
                continue;
            };
            if selector_prefix(&source[..receiver.start()])
                || !self.commonjs_visible(receiver.as_str(), receiver.start())
            {
                continue;
            }
            let mut r = resolved_call(
                &file,
                to,
                0.84,
                "receiver call resolved through imported module path",
                "module",
                "import_resolved",
            );
            self.call_site(&mut r, None, &format!("{}.{}", &c[1], &c[2]));
            if let Some(output) = self.sites {
                output.token(&r, &c[2], c.get(2).unwrap().start());
            }
            emit(r);
        }
    }

    pub(in crate::edges) fn receivers(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        if is_type(from)
            || (!matches!(from.language.as_str(), "Ruby" | "Kotlin" | "Objective-C")
                && !block.contains('.')
                && !block.contains("->")
                && !(matches!(from.language.as_str(), "Rust" | "PHP") && block.contains("::")))
        {
            return;
        }
        let stripped = match from.language.as_str() {
            "Ruby" => ruby::mask(block),
            "PHP" => dynamic::php_mask(block),
            "Swift" => swift::mask(block),
            _ => resolver::masked(block),
        };
        let mut vars = Variables::infer(idx, from, &stripped);
        if from.language == "Rust" {
            // Infer assigned receiver-factory results without feeding newly
            // inferred names back into the same scan.
            let mut factories = HashMap::new();
            for c in re!(r"\b(?:let\s+(?:mut\s+)?)?([A-Za-z_]\w*)\s*(?::[^=\n]+)?=\s*([A-Za-z_]\w*)\s*\.\s*([A-Za-z_]\w*)\s*\(").captures_iter(&stripped) {
                let Some((ty,_))=vars.methods.get(&c[2])else{continue};
                let Some(owner)=self.nearest(idx, from,ty,None)else{continue};
                let Some((factory,_))=idx.lookup(&owner.id,&c[3])else{continue};
                let Some(ret)=idx.returns.get(factory.file_path.as_str()).and_then(|m|m.get(factory.name.as_str())).and_then(|v|v.first())else{continue};
                let entry=factories.entry(c.get(1).unwrap().as_str()).or_insert(Some(ret));
                if *entry!=Some(ret){ *entry=None; }
            }
            for (name, ty) in factories {
                if let Some(ty) = ty {
                    vars.methods
                        .entry(name.to_owned())
                        .and_modify(|v| v.1 = Source::Factory)
                        .or_insert((ty.clone(), Source::Factory));
                }
            }
        }
        if from.language == "Swift" {
            swift::variables(from, &stripped, idx, &mut vars);
        }
        if matches!(from.language.as_str(), "Kotlin" | "C#") {
            self.typed_members(idx, from, &stripped, &mut vars, emit);
        }
        // After typed_members, which types trailing lambda parameters from
        // their callback.
        if from.language == "Kotlin" {
            let names_type = |name: &str| self.named(name).any(is_type);
            let call = |receiver: Option<&str>, name: &str| {
                self.kotlin_call_type(idx, &from.file_path, &from.container_id, receiver, name)
            };
            // The bindings the syntax tree scopes over this body; without a
            // tree only the signature's parameters and the class's
            // properties shadow.
            let facts = idx.kotlin_facts(self.source);
            let bindings = facts
                .as_deref()
                .map(|f| kotlin::visible(f, offset, stripped.len()))
                .unwrap_or_default();
            let declared = |ty: &str, at: usize| self.kotlin_declared_type(idx, from, ty, at);
            // A type spelled at a file byte, read through the type parameters
            // visible there: a bound, unknown for an unbounded one, or the
            // name itself.
            let scoped = |ty: &str, at: usize| -> String {
                match facts.as_deref().and_then(|f| {
                    crate::syntax::kotlin_members::type_parameters_at(&f.members, at).remove(ty)
                }) {
                    Some(bound) => bound,
                    None => ty.to_owned(),
                }
            };
            // The class around the function, found by the tree.
            let class = self.kotlin_facts(idx, from).and_then(|(f, at)| {
                crate::syntax::kotlin_members::enclosing_class(&f.members, at).map(|c| c.range.0)
            });
            vars.shadows = kotlin::shadows(
                from,
                &stripped,
                offset,
                &bindings,
                class,
                &vars.methods,
                &vars.properties,
                names_type,
                &call,
                &declared,
                &scoped,
            );
            // A type parameter named like a type is that parameter in its
            // declaration's scope: read it as its bound, or as unknown.
            let container = from.qualified_name.rsplit_once('.').and_then(|(owner, _)| {
                self.named(owner.rsplit('.').next().unwrap())
                    .find(|s| s.id == from.container_id)
            });
            // One scope for every type name a binding here is resolved by:
            // the type parameters the syntax tree makes visible where the
            // function is declared (its own, its class's, and each enclosing
            // declaration's it sees). A property resolved its type where it
            // is declared, so only the class-level part applies to the
            // class's own properties.
            let class: HashMap<String, String> = container
                .and_then(|c| self.kotlin_class_type_parameters(idx, c))
                .map(|all| all.into_iter().filter(|(n, _)| names_type(n)).collect())
                .unwrap_or_default();
            let function: HashMap<String, String> = self
                .kotlin_scope_type_parameters(idx, from)
                .map(|all| all.into_iter().filter(|(n, _)| names_type(n)).collect())
                .unwrap_or_default();
            // Without a tree nothing says which declaration binds a name: a
            // binding that shadows is of unknown type, never a guess.
            if facts.is_none() {
                for s in vars.shadows.values_mut().flatten() {
                    s.ty.clear();
                }
            }
            if !function.is_empty() || !class.is_empty() {
                let own = |name: &str| {
                    idx.field_declaration(&from.container_id, name)
                        .is_some_and(|f| f.container_id == from.container_id)
                };
                // The shadows were read where each binding is declared (see
                // `kotlin::shadows`); the flat map still needs this scope.
                let bindings = vars
                    .methods
                    .iter_mut()
                    .map(|(name, (ty, source))| (name.as_str(), ty, *source));
                for (name, ty, source) in bindings {
                    // A property's or a factory's type was written where
                    // it is declared, outside this function.
                    let property = matches!(source, Source::Property);
                    if matches!(source, Source::Factory) {
                        continue;
                    }
                    let bound = (!property)
                        .then(|| function.get(ty.as_str()))
                        .flatten()
                        .or_else(|| (!property || own(name)).then(|| class.get(ty.as_str()))?);
                    if let Some(bound) = bound {
                        ty.clone_from(bound);
                    }
                }
            }
            // A qualified type, as in `val Fallback = b.Other`, names its own
            // declaration, never a same-named type nearer the caller.
            for s in vars.shadows.values_mut().flatten() {
                if s.ty.contains('.') && !s.ty.contains(':') {
                    s.ty = self.kotlin_qualified_type(from, &s.ty);
                }
            }
        }
        self.declared_calls(idx, from, &stripped, offset, &mut vars, emit);
        let mut seen = HashSet::new();
        let mut positions = self
            .sites
            .map(|output| positions::Positions::new(output, &stripped, block, offset, from));
        let mut first = |key, c: &regex::Captures<'_>| {
            if let Some(positions) = &mut positions {
                positions.push(key, c);
            }
            seen.insert(key)
        };
        let capture = |open: usize| {
            self.py
                .as_ref()?
                .captures
                .get(&(offset + open))
                .map(String::as_str)
        };
        let mut calls = Vec::new();
        let mut object_calls = Vec::new();
        // Kotlin sites whose receiver follows a dot, as in ui.Fallback.icon():
        // a qualified name or member, never the local binding it spells.
        let mut dotted = HashSet::new();
        // Of those, sites after `this.`, which name a property of the class.
        let mut this_dotted = HashSet::new();
        let this_prefix = |start: usize| {
            stripped[..start]
                .trim_end()
                .strip_suffix('.')
                .and_then(|p| p.trim_end().strip_suffix("this"))
                .is_some_and(|p| !p.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        };
        let property = |name: &str| {
            vars.shadows
                .get(name)?
                .iter()
                .find(|s| matches!(s.source, Source::Property))
                .map(|s| (s.ty.as_str(), s.source))
        };
        let kotlin_dotted =
            |start: usize| from.language == "Kotlin" && stripped[..start].trim_end().ends_with('.');
        let commonjs = |name: &str| js(&from.language) && self.commonjs_object(idx, name).is_some();
        let javascript = from.language == "JavaScript";
        let js_like = js(&from.language);
        let python = from.language == "Python";
        let callable_range = offset..offset + stripped.len();
        let js_bindings = js_like
            .then(|| {
                let scan = self.js.get(self.source.path.as_str())?;
                idx.attach_js_locals(scan, self.source, self.scope_timeout, self.scope_failures);
                scan.locals()
            })
            .flatten();
        let js_bindings_ref = js_bindings.as_deref();
        let pattern = if javascript {
            js_receiver_calls()
        } else if js_like {
            re!(
                r"([A-Za-z_$][a-zA-Z0-9_$]*)\s*!?\s*\??(?:->|\.)\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>\n;{}()]*>)?\s*(?:\?\.\s*)?\("
            )
        } else if from.language == "C++"
            && stripped.contains("::")
            && idx.properties.contains_key(from.file_path.as_str())
        {
            re!(
                r"((?:::\s*)?(?:[A-Za-z_]\w*\s*::\s*)*[A-Za-z_$][a-zA-Z0-9_$]*)\s*(?:->|\.)\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>\n;{}()]*>)?\("
            )
        } else {
            re!(
                r"([A-Za-z_$][a-zA-Z0-9_$]*)\s*(?:->|\.)\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>\n;{}()]*>)?\("
            )
        };
        for c in pattern.captures_iter(&stripped) {
            let raw = c.get(1).unwrap();
            let mut js_this_prop = false;
            if js_like {
                let this = if raw.as_str() == "this" {
                    Some(raw.start())
                } else {
                    js_this_prefix(&stripped[..raw.start()])
                };
                if this.is_some_and(|pos| {
                    self.js.get(from.file_path.as_str()).is_some_and(|scan| {
                        scan.dynamic_this.contains(&(from.source_start_byte + pos))
                    })
                }) {
                    continue;
                }
                if raw.as_str() != "this" && this.is_some() {
                    js_this_prop = true;
                } else if selector_prefix(&stripped[..raw.start()]) {
                    // Only keep qualified namespace/module receivers (e.g. ns.Host.m()).
                    // Never treat an arbitrary chained property (including Other.Host.m())
                    // as a bare class or local.
                    let qualified = self.qualified_receiver(&stripped, raw);
                    let root = qualified.split('.').next().unwrap_or("");
                    let namespace_root = qualified != raw.as_str()
                        && (self.bindings.contains_key(root)
                            || self
                                .file
                                .get(root)
                                .is_some_and(|syms| syms.iter().any(|s| s.kind == "module")));
                    if !namespace_root {
                        continue;
                    }
                }
            }
            if from.language == "Python"
                && self.bindings.contains_key(raw.as_str())
                && selector_prefix(&stripped[..raw.start()])
            {
                continue;
            }
            // Never treat the tail of self.field.method() as a local Python
            // receiver. The scope walker types the attribute separately.
            if from.language == "Python" && python_self_prefix(&stripped[..raw.start()]) {
                continue;
            }
            if matches!(from.language.as_str(), "Java" | "C++" | "Rust" | "PHP") {
                let before = stripped[..raw.start()].trim_end();
                // Do not treat an attribute as a free variable. Rust ranges
                // and PHP concatenation are not selectors. A qualified Java
                // type can still be the receiver of a static call.
                let dot =
                    before.ends_with('.') && !before.ends_with("..") && from.language != "PHP";
                if from.language == "Java" && stripped[raw.end()..].trim_start().starts_with("->") {
                    // Java uses -> to introduce a lambda body.
                    continue;
                }
                if dot || from.language != "Java" && before.ends_with("->") {
                    if from.language != "Java"
                        || self
                            .nearest(idx, from, self.qualified_receiver(&stripped, raw), None)
                            .is_none()
                    {
                        continue;
                    }
                }
            }
            if from.language == "C#"
                && stripped[..raw.start()]
                    .trim_end()
                    .ends_with(['.', '?', ')', ']'])
            {
                continue;
            }
            let receiver = self.qualified_receiver(&stripped, raw);
            let method = c.get(2).unwrap().as_str();
            let open = c.get(0).unwrap().end() - 1;
            if python && self.python_object_name(idx, receiver) {
                // Never use the merged module fallback for a name that
                // denotes an object in another scope. Module calls are
                // handled by python_selectors, instances by declared_calls.
                if let Some((member, module)) = self
                    .py
                    .as_ref()
                    .and_then(|py| py.imported_receiver(&from.id, offset + open))
                {
                    if let Some(to) = self
                        .python_imported_class(idx, from, member, module, method)
                        .filter(|s| s.id != from.id)
                    {
                        let site = Site {
                            receiver,
                            method,
                            arg_open: Some(open),
                            resolved: true,
                        };
                        let relation = site.call(
                            from,
                            to,
                            0.84,
                            "receiver call resolved through imported module path",
                            "import_resolved",
                        );
                        if let Some(output) = self.sites {
                            output.token(&relation, method, offset + c.get(2).unwrap().start());
                        }
                        emit(relation);
                    }
                    continue;
                }
                if !vars.methods.contains_key(receiver) && capture(open).is_none() {
                    continue;
                }
            }
            // A require of an object literal cannot refer to a private class
            // just because the importing alias has that class's name.
            let required = !js_this_prop && commonjs(receiver);
            if required && self.commonjs_visible(receiver, offset + raw.start()) {
                if first((receiver, method, None, false), &c) {
                    object_calls.push(Site {
                        receiver,
                        method,
                        arg_open: Some(open),
                        resolved: false,
                    });
                }
                continue;
            }
            // A hidden require leaves only local type evidence. Keep each
            // site separate from the imported call, even for the same name.
            if required
                && vars.shadow_at(receiver, open).is_none()
                && !vars.methods.contains_key(receiver)
            {
                continue;
            }
            if js_this_prop {
                this_dotted.insert(open);
            } else if vars.shadows.contains_key(receiver) && kotlin_dotted(raw.start()) {
                dotted.insert(open);
                if this_prefix(raw.start()) {
                    this_dotted.insert(open);
                }
            }
            if !receiver.is_empty()
                && (required
                    || vars.shadows.contains_key(receiver)
                    || (!js_this_prop
                        && self.js_binding_active(
                            from,
                            js_bindings_ref,
                            &callable_range,
                            receiver,
                        ))
                    || first((receiver, method, capture(open), js_this_prop), &c))
            {
                calls.push(Site {
                    receiver,
                    method,
                    arg_open: Some(open),
                    resolved: false,
                });
            }
        }
        if from.language == "PHP" {
            for c in re!(r"\$(\w+)\s*\?->\s*(\w+)\s*\(").captures_iter(&stripped) {
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                if first((receiver, method, None, false), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: Some(c.get(0).unwrap().end() - 1),
                        resolved: false,
                    });
                }
            }
        }
        if from.language == "Swift" {
            for c in
                re!(r"\b([A-Za-z_]\w*)\s*[!?]?\.\s*([A-Za-z_]\w*)\s*\(").captures_iter(&stripped)
            {
                let receiver = self.qualified_receiver(&stripped, c.get(1).unwrap());
                let method = c.get(2).unwrap().as_str();
                if first((receiver, method, None, false), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: Some(c.get(0).unwrap().end() - 1),
                        resolved: false,
                    });
                }
            }
        }
        let mut setters = HashSet::new();
        if matches!(from.language.as_str(), "Dart" | "Objective-C") {
            let dart = from.language == "Dart";
            let pattern = if dart {
                re!(r"\b([A-Za-z_][A-Za-z0-9_$]*)\s*\.\s*([A-Za-z_][A-Za-z0-9_$]*)\s*=")
            } else {
                re!(r"\[\s*([A-Za-z_][A-Za-z0-9_]*)\s+([A-Za-z_][A-Za-z0-9_]*)")
            };
            for c in pattern.captures_iter(&stripped) {
                let whole = c.get(0).unwrap();
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                if dart {
                    if stripped[whole.end()..].starts_with(['=', '>'])
                        || stripped[..whole.start()]
                            .trim_end_matches([' ', '\t'])
                            .ends_with('.')
                    {
                        continue;
                    }
                    setters.insert((receiver, method));
                } else if matches!(
                    method,
                    "alloc" | "class" | "copy" | "init" | "new" | "superclass"
                ) {
                    continue;
                }
                if (!dart && vars.shadows.contains_key(receiver))
                    || first((receiver, method, None, false), &c)
                {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: (!dart).then_some(whole.start()),
                        resolved: false,
                    });
                }
            }
        }
        if from.language == "Kotlin" {
            for c in re!(r"\b([A-Za-z_]\w*)\s*(?:\?\.|!!\.|\.)\s*([A-Za-z_]\w*)\s*[({]")
                .captures_iter(&stripped)
            {
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                let whole = c.get(0).unwrap();
                if vars.shadows.contains_key(receiver) {
                    // The general scan already holds each plain `.m(` site
                    // of a shadowing name, at its own position.
                    let plain = !stripped[whole.start()..whole.end()].contains(['?', '!'])
                        && whole.as_str().ends_with('(');
                    if !plain {
                        if kotlin_dotted(c.get(1).unwrap().start()) {
                            dotted.insert(whole.end() - 1);
                            if this_prefix(c.get(1).unwrap().start()) {
                                this_dotted.insert(whole.end() - 1);
                            }
                        }
                        calls.push(Site {
                            receiver,
                            method,
                            arg_open: Some(whole.end() - 1),
                            resolved: false,
                        })
                    }
                } else if first((receiver, method, None, false), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: None,
                        resolved: false,
                    })
                }
            }
        }
        if from.language == "Ruby" {
            for c in re!(r"\b([A-Za-z_]\w*)\s*\.\s*([a-z_]\w*[!?]?)").captures_iter(&stripped) {
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                let after = stripped[c.get(0).unwrap().end()..].trim_start();
                if after.starts_with('=') && !after.starts_with("==") {
                    continue;
                }
                if first((receiver, method, None, false), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: None,
                        resolved: false,
                    })
                }
            }
        }
        let is_this_dotted =
            |call: &Site<'_>| call.arg_open.is_some_and(|pos| this_dotted.contains(&pos));
        let send = |call: &Site<'_>, edge: Relation, emit: &mut dyn FnMut(Relation)| {
            if let Some(positions) = &positions {
                positions.record(self, call, &edge, true, is_this_dotted(call));
            }
            emit(edge);
        };
        // Qualified calls take precedence over inferred types, including for
        // static methods whose receiver also names a type.
        for call in &mut calls {
            let root = call.receiver.split('.').next().unwrap_or(call.receiver);
            let js_local_typed = self.js_local_typed(from, &vars, js_bindings_ref, offset, call);
            if (js_like
                && (is_this_dotted(call)
                    || js_local_typed
                    || ((self.named(root).any(is_type) || self.bindings.contains_key(root))
                        && self.js_receiver_shadowed(
                            from,
                            &vars,
                            js_bindings_ref,
                            offset,
                            call.receiver,
                            call.arg_open,
                        ))))
                || commonjs(call.receiver)
                || matches!(from.language.as_str(), "Java" | "C++" | "Kotlin")
                    && call
                        .arg_open
                        .filter(|pos| !dotted.contains(pos))
                        .is_some_and(|pos| vars.shadow_at(call.receiver, pos).is_some())
                || is_this_dotted(call) && property(call.receiver).is_some()
            {
                continue;
            }
            let (choice, mut types) = self.receiver_types(self.source, from, call.receiver);
            if types.next().is_some() && !matches!(choice, type_imports::Choice::Unconstrained) {
                // The typed pass below must choose the owner before looking up a method.
                continue;
            }
            let qualified = call.detail();
            let candidates = self.named(call.method).filter(|s| {
                s.kind == "method"
                    && s.id != from.id
                    && (s.qualified_name == qualified || s.name == qualified)
            });
            let mut local = candidates.clone().filter(|s| s.file_path == from.file_path);
            let mut all = candidates.clone();
            let reason = "receiver call overload resolved from nested argument return type";
            let target = match (local.next(), local.next()) {
                (Some(to), None) => Some((
                    to,
                    0.82,
                    "receiver call resolved to same-file qualified method symbol",
                    "exact",
                )),
                (Some(_), Some(_)) => call
                    .overload(
                        idx,
                        from,
                        &stripped,
                        candidates.clone().filter(|s| s.file_path == from.file_path),
                    )
                    .map(|to| (to, 0.8, reason, "type_inferred")),
                _ => None,
            }
            .or_else(|| match (all.next(), all.next()) {
                (Some(to), None) => Some((
                    to,
                    0.66,
                    "receiver call matched globally unique qualified method symbol",
                    "name_only",
                )),
                (Some(_), Some(_)) => call
                    .overload(idx, from, &stripped, candidates)
                    .map(|to| (to, 0.78, reason, "type_inferred")),
                _ => None,
            });
            if let Some((to, score, reason, resolution)) = target {
                let edge = call.call(from, to, score, reason, resolution);
                if let Some(positions) = &positions {
                    // Only the first argument list was resolved for an overload.
                    positions.record(
                        self,
                        call,
                        &edge,
                        resolution != "type_inferred",
                        is_this_dotted(call),
                    );
                }
                emit(edge);
                call.resolved = true;
            }
        }
        let properties = idx.properties.get(self.source.path.as_str());
        let namespace = if from.language == "C++" && properties.is_some() {
            idx.cpp_namespace(&from.file_path, from.source_start_byte)
        } else {
            ""
        };
        let variable = |name: &str, open: Option<usize>| {
            // A constructor assignment at this Python call site is
            // stronger evidence than an earlier parameter annotation.
            open.and_then(capture)
                .map(|ty| (ty, Source::Local))
                .or_else(|| vars.methods.get(name).map(|(ty, s)| (ty.as_str(), *s)))
                .or_else(|| {
                    let properties = properties?;
                    let compact;
                    let name = if from.language == "C++" && name.contains("::") {
                        compact = name.split_whitespace().collect::<String>();
                        if let Some(global) = compact.strip_prefix("::") {
                            return properties
                                .get(global)
                                .map(|t| (t.as_str(), Source::Property));
                        }
                        &compact
                    } else {
                        name
                    };
                    let mut scope = namespace.trim_end_matches("::");
                    while !scope.is_empty() {
                        if let Some(ty) = properties.get(&format!("{scope}::{name}")) {
                            return Some((ty.as_str(), Source::Property));
                        }
                        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
                    }
                    properties.get(name).map(|t| (t.as_str(), Source::Property))
                })
        };
        for call in &mut calls {
            let name = call.receiver;
            let mut protocol = false;
            let base = matches!(
                (from.language.as_str(), name),
                ("C#", "base") | ("Kotlin", "super")
            );
            let (container, mut confidence, mut reason): (&str, f64, &str) = if base {
                let Some(parent) = idx.parent.get(from.container_id.as_str()) else {
                    continue;
                };
                (
                    parent,
                    0.88,
                    "base call resolved to the declared parent type",
                )
            } else if js_like && is_this_dotted(call) {
                if from.container_id.is_empty() {
                    continue;
                }
                let property = if is_static(from) {
                    idx.js_static_property(&from.container_id, name)
                } else {
                    idx.js_property(&from.container_id, name)
                };
                let Some((declaring, Some(ty))) = property else {
                    continue;
                };
                let owners = self.js_typed_owners(idx, declaring, ty, Some(call.method));
                if owners.len() > 1 {
                    self.emit_js_union_owners(
                        idx,
                        from,
                        call,
                        owners,
                        0.8,
                        "method call resolved via typed property receiver",
                        &send,
                        emit,
                    );
                    continue;
                }
                let Some(owner) = owners.into_iter().next() else {
                    continue;
                };
                (
                    &owner.id,
                    0.8,
                    "method call resolved via typed property receiver",
                )
            } else if matches!(name, "this" | "self") {
                if from.container_id.is_empty() {
                    continue;
                }
                (
                    &from.container_id,
                    0.9,
                    "method call on this/self resolved to the enclosing type",
                )
            } else if js_like
                && self.js_binding_active(from, js_bindings_ref, &callable_range, name)
            {
                use crate::syntax::js_properties::{BindingKind, BindingSource};
                let root = name.split('.').next().unwrap_or(name);
                if let Some(binding) = call
                    .arg_open
                    .and_then(|pos| js_bindings_ref?.at(root, offset + pos))
                {
                    if root != name {
                        // A shadowed namespace root (e.g. `ns.Host.m()` where `ns` is local)
                        // cannot refer to the imported namespace.
                        continue;
                    }
                    match &binding.kind {
                        BindingKind::Value(Some(ty)) => {
                            let owners = self.js_typed_owners(idx, from, ty, Some(call.method));
                            let (score, why) = match binding.source {
                                BindingSource::Parameter => {
                                    (0.83, "method call resolved via typed parameter receiver")
                                }
                                BindingSource::Property => {
                                    (0.8, "method call resolved via typed property receiver")
                                }
                                BindingSource::Local => {
                                    (0.85, "method call resolved via inferred receiver type")
                                }
                                BindingSource::Factory => (
                                    0.77,
                                    "method call resolved via assigned returned receiver type",
                                ),
                            };
                            if owners.len() > 1 {
                                self.emit_js_union_owners(
                                    idx, from, call, owners, score, why, &send, emit,
                                );
                                continue;
                            }
                            let Some(owner) = owners.into_iter().next() else {
                                continue;
                            };
                            (&owner.id, score, why)
                        }
                        BindingKind::ThisReceiver { class_start } => {
                            let Some(class_id) = idx.js_class_id(&from.file_path, *class_start)
                            else {
                                continue;
                            };
                            (
                                class_id,
                                0.85,
                                "method call resolved via inferred receiver type",
                            )
                        }
                        BindingKind::ThisProperty { class_start, prop } => {
                            let Some(class_id) = idx.js_class_id(&from.file_path, *class_start)
                            else {
                                continue;
                            };
                            let property = if is_static(from) {
                                idx.js_static_property(class_id, prop)
                            } else {
                                idx.js_property(class_id, prop)
                            };
                            let Some((declaring, Some(ty))) = property else {
                                continue;
                            };
                            let owners =
                                self.js_typed_owners(idx, declaring, ty, Some(call.method));
                            if owners.len() > 1 {
                                self.emit_js_union_owners(
                                    idx,
                                    from,
                                    call,
                                    owners,
                                    0.8,
                                    "method call resolved via typed property receiver",
                                    &send,
                                    emit,
                                );
                                continue;
                            }
                            let Some(owner) = owners.into_iter().next() else {
                                continue;
                            };
                            (
                                &owner.id,
                                0.8,
                                "method call resolved via typed property receiver",
                            )
                        }
                        BindingKind::Value(None) => continue,
                    }
                } else if self.js_receiver_shadowed(
                    from,
                    &vars,
                    js_bindings_ref,
                    offset,
                    name,
                    call.arg_open,
                ) {
                    continue;
                } else if self.js_imported_alias(name) {
                    continue;
                } else if let Some(ty) = self.nearest(idx, from, name, Some(call.method)) {
                    (
                        &ty.id,
                        0.82,
                        "static method call resolved to the named type",
                    )
                } else {
                    continue;
                }
            } else if let Some((ty, source)) = match call.arg_open {
                Some(pos) if this_dotted.contains(&pos) => property(name),
                // Only a property can be the member a dotted receiver names.
                Some(pos) if dotted.contains(&pos) => variable(name, call.arg_open)
                    .filter(|(_, source)| matches!(source, Source::Property)),
                open => open
                    .and_then(|pos| vars.shadow_at(name, pos))
                    .or_else(|| variable(name, call.arg_open)),
            } {
                let origin = if matches!(source, Source::Property)
                    && matches!(from.language.as_str(), "C#" | "Kotlin")
                {
                    idx.field_declaration(&from.container_id, name)
                        .unwrap_or(from)
                } else {
                    from
                };
                let Some(owner) = self.receiver_owner(idx, origin, ty, Some(call.method)) else {
                    continue;
                };
                protocol = owner.kind == "protocol";
                let (score, why) = match source {
                    Source::Parameter => {
                        (0.83, "method call resolved via typed parameter receiver")
                    }
                    Source::Factory => (
                        0.77,
                        "method call resolved via assigned returned receiver type",
                    ),
                    Source::Property => (0.8, "method call resolved via typed property receiver"),
                    Source::Local => (0.85, "method call resolved via inferred receiver type"),
                };
                (&owner.id, score, why)
            } else if self.js_receiver_shadowed(
                from,
                &vars,
                js_bindings_ref,
                offset,
                name,
                call.arg_open,
            ) {
                // An untyped local or parameter hides any imported or file-level class.
                continue;
            } else if self.js_imported_alias(name) {
                continue;
            } else if let Some(ty) = self.nearest(idx, from, name, Some(call.method)) {
                (
                    &ty.id,
                    0.82,
                    "static method call resolved to the named type",
                )
            } else if !from.container_id.is_empty()
                && from
                    .container_id
                    .rsplit([':', '.'])
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            {
                (
                    &from.container_id,
                    0.62,
                    "method call receiver named after the enclosing type",
                )
            } else {
                continue;
            };
            let mut resolved = if from.language == "PHP" {
                let target = idx.php_lookup(container, call.method);
                if target.is_some_and(|(m, _)| {
                    idx.declared
                        .properties
                        .get(m.container_id.as_str())
                        .is_some_and(|p| p.owner.kind == "trait")
                }) {
                    reason = "method call resolved via PHP trait used by the receiver";
                }
                target
            } else {
                idx.lookup(container, call.method)
            };
            if from.language == "Java" {
                let methods = self
                    .named(call.method)
                    .filter(|s| s.kind == "method" && s.container_id == container);
                if methods.clone().nth(1).is_some() {
                    if let Some(target) = call.overload(idx, from, &stripped, methods) {
                        resolved = Some((target, false));
                        reason = "receiver call overload resolved from nested argument return type";
                        confidence = 0.8;
                    }
                }
            }
            if resolved.is_some() && setters.contains(&(call.receiver, call.method)) {
                let mut owner = container;
                for depth in 0..32 {
                    if let Some(setter) = self.named(call.method).find(|s| {
                        s.kind == "method"
                            && s.container_id == owner
                            && re!(r"\bset\s+").is_match(&s.signature)
                    }) {
                        resolved = Some((setter, depth > 0));
                        break;
                    }
                    let Some(parent) = idx.parent.get(owner) else {
                        break;
                    };
                    owner = parent;
                }
            }
            if protocol && from.language == "Swift" && resolved.is_none_or(|(s, _)| s.bodyless) {
                let mut candidates = self
                    .named(call.method)
                    .filter(|s| s.language == "Swift" && s.kind == "method" && !s.bodyless);
                if let (Some(to), None) = (candidates.next(), candidates.next()) {
                    if to.id != from.id {
                        send(call, call.call(from,to,confidence.min(0.7),"protocol-typed receiver call resolved to the unique implementing method","name_only"), emit);
                        call.resolved = true;
                        continue;
                    }
                }
                // Without a unique implementation, retain the protocol
                // requirement itself when one was declared.
            }
            if resolved.is_none() && from.language == "Ruby" && call.method == "new" {
                resolved = idx.lookup(container, "initialize");
                reason = "Ruby Class.new call resolved to the class initialize constructor";
            }
            if resolved.is_none()
                && self
                    .emit_missing_typed_owner(idx, from, call, container, confidence, &send, emit)
            {
                call.resolved = true;
                continue;
            }
            if resolved.is_none() && matches!(from.language.as_str(), "Java" | "Kotlin") {
                if let Some(default) = idx.interface_default(container, call.method) {
                    resolved = Some((default, true));
                    reason = "method call resolved to an interface default method";
                }
            }
            let Some((method, inherited)) = resolved else {
                continue;
            };
            if self.emit_owner_method(
                idx, from, call, container, method, inherited, confidence, reason, &send, emit,
            ) {
                call.resolved = true;
            }
        }
        if from.language == "TypeScript" && !from.container_id.is_empty() {
            for call in &calls {
                let untyped_js_shadow = js_like
                    && call.arg_open.is_some_and(|pos| {
                        let root = call.receiver.split('.').next().unwrap_or(call.receiver);
                        js_bindings_ref
                            .and_then(|b| b.at(root, offset + pos))
                            .is_some_and(|b| {
                                matches!(
                                    b.kind,
                                    crate::syntax::js_properties::BindingKind::Value(None)
                                )
                            })
                    });
                if call.resolved
                    || is_this_dotted(call)
                    || untyped_js_shadow
                    || self.bindings.contains_key(call.receiver)
                    || (js_bindings_ref.is_none()
                        && call
                            .arg_open
                            .is_some_and(|pos| vars.shadow_at(call.receiver, pos).is_some()))
                    || (variable(call.receiver, call.arg_open).is_none()
                        && self.js_receiver_shadowed(
                            from,
                            &vars,
                            js_bindings_ref,
                            offset,
                            call.receiver,
                            call.arg_open,
                        ))
                {
                    continue;
                }
                let Some((method, _)) = idx.lookup(&from.container_id, call.method) else {
                    continue;
                };
                if method.id == from.id || method.file_path != from.file_path {
                    continue;
                }
                if let Some((ty, _)) = variable(call.receiver, call.arg_open) {
                    if self.type_resolves_elsewhere(idx, from, ty) {
                        continue;
                    }
                }
                if self
                    .file
                    .get(call.method)
                    .into_iter()
                    .flatten()
                    .filter(|s| s.kind == "method" && s.language == from.language)
                    .count()
                    != 1
                {
                    continue;
                }
                send(call, call.call(from,method,0.64,"TypeScript receiver call matched unique same-file method on caller inheritance chain","name_only"), emit);
            }
        }
        // The Go scanner merges generic parenthesized calls with Perl's
        // arrow chains. Only the latter pass strips hash comments.
        let perl = (from.language == "Perl").then(|| dynamic::perl_mask(&stripped));
        if let Some(code) = perl.as_deref() {
            self.perl_calls(code, from, &mut calls, emit);
            for call in calls.iter().filter(|c| !c.resolved) {
                let mut targets = self
                    .named(call.method)
                    .filter(|s| matches!(s.kind.as_str(), "function" | "method"));
                if let (Some(to), None) = (targets.next(), targets.next()) {
                    if to.id != from.id {
                        send(
                            call,
                            call.call(
                                from,
                                to,
                                0.68,
                                "Perl receiver call matched globally unique subroutine name",
                                "name_only",
                            ),
                            emit,
                        )
                    }
                }
            }
        }
        match from.language.as_str() {
            "Ruby" => self.ruby_calls(idx, from, &stripped, emit),
            "Java" => self.java_chains(idx, from, &stripped, emit),
            "Swift" => self.swift_calls(idx, from, &stripped, &vars, &mut calls, emit),
            "PHP" => self.php_calls(idx, from, &stripped, emit),
            "Kotlin" | "C#" => self.member_chains(idx, from, &stripped, &vars, &mut calls, emit),
            _ => {}
        }
        self.chains(idx, from, &stripped, &vars, emit);
        // The production import-name scanner is extension based. A
        // shebang enables Python parsing but does not bind module selectors.
        let imports_enabled = from.language != "Python"
            || matches!(
                extension(&from.file_path).to_ascii_lowercase().as_str(),
                "py" | "pyi"
            );
        for call in calls
            .iter()
            .filter(|call| {
                let js_local_typed =
                    self.js_local_typed(from, &vars, js_bindings_ref, offset, call);
                !(js_like
                    && (is_this_dotted(call)
                        || js_local_typed
                        || self.js_receiver_shadowed(
                            from,
                            &vars,
                            js_bindings_ref,
                            offset,
                            call.receiver,
                            call.arg_open,
                        )))
                    && !commonjs(call.receiver)
            })
            .chain(&object_calls)
            .filter(|_| imports_enabled)
        {
            if self.shadows_module(from, call.receiver, call.method) {
                continue;
            }
            let Some(binding) = self.bindings.get(call.receiver) else {
                continue;
            };
            // An imported object is not a namespace. Only methods on its
            // constructed type are candidates, even for unresolved calls.
            if javascript && self.js_singleton(idx, call.receiver).is_some()
                || python && self.python_object_name(idx, call.receiver)
            {
                continue;
            }
            if let Some(to) = self
                .commonjs_object(idx, call.receiver)
                .and_then(|m| m.get(call.method))
            {
                if to.id != from.id {
                    send(
                        call,
                        call.call(
                            from,
                            to,
                            0.84,
                            "receiver call resolved through imported module path",
                            "import_resolved",
                        ),
                        emit,
                    );
                }
                continue;
            }
            let namespace = self.js_namespace(idx, binding);
            if from.language == "Python"
                && (self.python_forwarded(binding, call.method).is_some()
                    || self.py.as_ref().is_some_and(|py| {
                        !py.imported_selector(Some(from), call.receiver, call.method)
                    }))
            {
                continue;
            }
            if !binding.module && matches!(from.language.as_str(), "TypeScript" | "Python") {
                let types = self.named(call.receiver).filter(|s| is_type(s));
                if types.clone().next().is_some()
                    && matches!(
                        self.type_imports.choose(
                            self.source,
                            Some(from),
                            call.receiver,
                            self.bindings.get(call.receiver.split('.').next().unwrap()),
                            types
                        ),
                        type_imports::Choice::Bound(_)
                    )
                {
                    // The typed receiver pass owns methods of imported classes.
                    continue;
                }
            }
            if from.language == "TypeScript" && binding.external_package() {
                for module in &binding.raw {
                    external(from, module, call.method, &call.detail(), &mut |edge| {
                        send(call, edge, emit)
                    });
                }
                continue;
            }
            let mut found = false;
            let mut single = None;
            let mut count = 0;
            let start = self
                .foreign
                .partition_point(|s| s.name.as_str() < call.method);
            for to in self
                .global
                .get(call.method)
                .into_iter()
                .flatten()
                .chain(idx.other_named.get(call.method).into_iter().flatten())
                .chain(
                    self.foreign[start..]
                        .iter()
                        .take_while(|s| s.name == call.method),
                )
                .copied()
                .filter(|s| {
                    s.kind != "method"
                        || !namespace
                            && !(binding.js_whole_require
                                && idx
                                    .declared
                                    .replaced_methods
                                    .contains(&(s.file_path.as_str(), s.source_start_byte)))
                })
                .filter(|s| {
                    s.id != from.id
                        && !(binding.module && s.kind == "method" && !s.container_id.is_empty())
                        && binding.matches_call(&from.file_path, &s.file_path)
                })
            {
                count += 1;
                single = Some(to);
                if compatible(&from.language, &to.language) {
                    found = true;
                    let mut r = call.call(
                        from,
                        to,
                        0.84,
                        "receiver call resolved through imported module path",
                        "import_resolved",
                    );
                    r.relation_scope = "module".into();
                    send(call, r, emit)
                }
            }
            if !found && count == 1 {
                send(
                    call,
                    call.call(
                        from,
                        single.unwrap(),
                        0.84,
                        "receiver call resolved through imported module path",
                        "import_resolved",
                    ),
                    emit,
                );
            } else if !found {
                for module in &binding.raw {
                    external(from, module, call.method, &call.detail(), &mut |edge| {
                        send(call, edge, emit)
                    })
                }
            }
        }
        if matches!(from.kind.as_str(), "function" | "method") {
            self.accesses(idx, from, &stripped, offset, &vars, emit)
        }
    }

    fn type_resolves_elsewhere(&self, idx: &Index<'_>, from: &Symbol, name: &str) -> bool {
        let mut name = name;
        let prefix = from.signature.split('(').next().unwrap();
        let constraint;
        if let Some((_, params)) = prefix.split_once('<') {
            constraint = params.split(',').find_map(|part| {
                let c = re!(r"^\s*([\w$]+)(?:\s+extends\s+([\w$.]+))?").captures(part)?;
                (&c[1] == name).then(|| c.get(2).map(|m| hierarchy::last_segment(m.as_str())))
            });
            match constraint {
                Some(Some(ty)) => name = ty,
                Some(None) => return false,
                None => {}
            }
        }
        if self.bindings.contains_key(name.split('.').next().unwrap()) {
            return true;
        }
        self.file
            .get(name)
            .into_iter()
            .flatten()
            .filter(|s| is_type(s))
            .any(|s| {
                let mut owner = from.container_id.as_str();
                for _ in 0..32 {
                    if owner == s.id {
                        return false;
                    }
                    let Some(next) = idx.parent.get(owner) else {
                        break;
                    };
                    owner = next;
                }
                true
            })
    }

    fn accesses(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        Index::field_accesses(
            from,
            block,
            &vars.fields,
            |ty| self.nearest(idx, from, ty, None),
            |container, name| idx.fields.get(container).and_then(|m| m.get(name)).copied(),
            emit,
            self.sites.map(|output| (output, offset)),
        );
    }

    fn chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !block.contains(')') {
            return;
        }
        let mut chains = Vec::new();
        let mut suffixes = HashSet::new();
        // A constructor may itself be an argument to a factory. Separate
        // scans preserve both matches and the production emission order.
        static PATTERNS: std::sync::LazyLock<Vec<(usize, bool, bool, regex::Regex)>> =
            std::sync::LazyLock::new(|| {
                let mut patterns = Vec::new();
                for (depth, ctor) in [
                    (0, true),
                    (0, false),
                    (1, true),
                    (2, true),
                    (1, false),
                    (2, false),
                ] {
                    for new in [true, false] {
                        if new && !ctor {
                            continue;
                        }
                        let start = match (ctor, new) {
                            (true, true) => r"\bnew\s+([A-Z][A-Za-z0-9_]*)",
                            (true, false) => r"\b([A-Z][A-Za-z0-9_]*)",
                            _ => r"\b([A-Za-z_$][\w$]*)",
                        };
                        let hop = if depth == 2 && ctor {
                            r"\s*\([^)]*\)\s*\.\s*([A-Za-z_]\w*)"
                        } else {
                            r"\s*\([^)]*\)\s*(?:->|\.)\s*([A-Za-z_]\w*)"
                        };
                        let pattern = regex::Regex::new(&crate::unicode::pattern(&format!(
                            r"{start}{}\s*\(",
                            hop.repeat(depth + 1)
                        )))
                        .unwrap();
                        patterns.push((depth, ctor, new, pattern));
                    }
                }
                patterns
            });
        let mut seen = HashSet::new();
        for &(depth, ctor, new, ref pattern) in PATTERNS.iter() {
            if new && !block.contains("new") {
                continue;
            }
            for c in pattern.captures_iter(block) {
                if from.language == "JavaScript"
                    && !new
                    && selector_prefix(&block[..c.get(1).unwrap().start()])
                {
                    continue;
                }
                let receiver = self.qualified_receiver(block, c.get(1).unwrap());
                if receiver == "new"
                    || receiver.is_empty()
                    || (!ctor && receiver.starts_with(char::is_uppercase))
                {
                    continue;
                }
                // A Kotlin value named like a type, such as a parameter of
                // function type, is invoked here rather than constructed. A
                // qualified constructor such as ui.Fallback() names the type.
                let start = c.get(1).unwrap().start();
                if ctor
                    && from.language == "Kotlin"
                    && !block[..start].trim_end().ends_with('.')
                    && vars.shadow_at(receiver, start).is_some()
                {
                    continue;
                }
                let names: Vec<_> = c.iter().skip(2).flatten().map(|m| m.as_str()).collect();
                // A caseless receiver (`合计()`) matches both the constructor
                // and the factory reading; keep both, whichever resolves.
                if !seen.insert((ctor, receiver, names.clone())) {
                    continue;
                }
                if depth == 2 {
                    suffixes.insert((names[1], names[2]));
                }
                chains.push((depth, ctor, new, receiver, names));
            }
        }
        let method = |name: &str, member: &str| {
            let ty = self.nearest(idx, from, name, Some(member))?;
            idx.methods.get(ty.id.as_str())?.get(member).copied()
        };
        let returns = |file: &str, name: &str| {
            idx.returns
                .get(file)
                .and_then(|m| m.get(name))
                .into_iter()
                .flatten()
                .map(String::as_str)
        };
        for (depth, ctor, new, receiver, names) in chains {
            let last = names[depth];
            if !ctor && depth == 0 && suffixes.contains(&(receiver, last)) {
                continue;
            }
            let mut types: Vec<_> = if ctor {
                vec![receiver]
            } else {
                returns(&from.file_path, receiver).collect()
            };
            if depth > 0 && !ctor {
                types.truncate(1)
            }
            for member in &names[..depth] {
                let mut next = Vec::new();
                let mut seen = HashSet::new();
                for ty in types {
                    if let Some(m) = method(ty, member) {
                        next.extend(returns(&m.file_path, member).filter(|s| seen.insert(*s)));
                    }
                }
                types = next
            }
            let (to, confidence, reason, resolution) = {
                let Some(m) = types
                    .into_iter()
                    .filter_map(|ty| method(ty, last))
                    .find(|m| m.id != from.id)
                else {
                    continue;
                };
                let (confidence, reason) = match (ctor, depth) {
                    (true, 0) => (0.8, "method call resolved via chained constructor type"),
                    (true, 1) => (
                        0.74,
                        "method call resolved via chained constructor-return type",
                    ),
                    (true, _) => (
                        0.71,
                        "method call resolved via deep chained constructor-return type",
                    ),
                    (false, 0) => (0.78, "method call resolved via returned receiver type"),
                    (false, 1) => (
                        0.73,
                        "method call resolved via chained returned receiver type",
                    ),
                    (false, _) => (
                        0.7,
                        "method call resolved via deep chained returned receiver type",
                    ),
                };
                (self.definition(m), confidence, reason, "type_inferred")
            };
            let detail = format!(
                "{}{receiver}().{}",
                if new { "new " } else { "" },
                names.join("().")
            );
            let mut r = resolved_call(from, to, confidence, reason, scope(from, to), resolution);
            evidence(&mut r, from, "call_site", &detail);
            emit(r);
        }
    }
}

impl<'a> Index<'a> {
    pub(in crate::edges) fn field_accesses<'b>(
        from: &Symbol,
        block: &str,
        fields: &variables::Types,
        nearest: impl Fn(&str) -> Option<&'a Symbol>,
        lookup: impl Fn(&str, &str) -> Option<&'b Symbol>,
        emit: &mut dyn FnMut(Relation),
        sites: Option<(&scip::Sites<'_>, usize)>,
    ) {
        let mut seen = HashSet::new();
        let python = (sites.is_some() && from.language == "Python").then(|| python::mask(block));
        for c in re!(r"(&?)\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:->|\.)\s*([A-Za-z_][A-Za-z0-9_]*)")
            .captures_iter(block)
        {
            let receiver = variables::receiver_name(&from.language, &c[2]);
            let name = &c[3];
            let after = block[c.get(3).unwrap().end()..].trim_start_matches([' ', '\t']);
            if after.starts_with('(') {
                continue;
            }
            let (container, confidence) = if matches!(receiver, "self" | "this") {
                (from.container_id.as_str(), 0.9)
            } else if let Some((ty, s)) = fields.get(receiver) {
                let Some(sym) = nearest(ty) else {
                    continue;
                };
                (
                    sym.id.as_str(),
                    if matches!(s, Source::Parameter) {
                        0.83
                    } else {
                        0.85
                    },
                )
            } else {
                continue;
            };
            let Some(field) = lookup(container, name) else {
                continue;
            };
            let kind = if &c[1] == "&" {
                "ACCESSES"
            } else if !after.starts_with("==")
                && [
                    "=", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<=", ">>=", "++", "--",
                ]
                .iter()
                .any(|op| after.starts_with(op))
            {
                "WRITES_FIELD"
            } else {
                "READS_FIELD"
            };
            if field.id == from.id {
                continue;
            }
            let first = seen.insert((kind, &field.id));
            if !first && sites.is_none() {
                continue;
            }
            let mut r = resolved_call(
                from,
                field,
                confidence,
                "field access resolved via inferred receiver type",
                scope(from, field),
                "type_inferred",
            );
            r.kind = kind.into();
            if let Some((output, offset)) = sites {
                let token = c.get(3).unwrap();
                let start = offset + token.start();
                if (from.source_start_byte..from.source_end_byte).contains(&start)
                    && python
                        .as_ref()
                        .is_none_or(|mask| mask.get(token.range()) == Some(name))
                {
                    output.token(&r, name, start);
                }
            }
            if !first {
                continue;
            }
            evidence(&mut r, from, "field_access", &format!("{receiver}.{name}"));
            emit(r);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn python_self_prefix_checks_adjacent_tokens() {
        for prefix in ["self.", "return self \t. ", "(self\n .\n  "] {
            assert!(super::python_self_prefix(prefix), "{prefix:?}");
        }
        for prefix in [
            "", "self", "path.", "myself.", "_self.", "2self.", "self.x.",
        ] {
            assert!(!super::python_self_prefix(prefix), "{prefix:?}");
        }
    }
}

#[cfg(test)]
mod declared_tests;
#[cfg(test)]
mod dispatch_tests;
#[cfg(test)]
mod js_property_tests;
#[cfg(test)]
mod kotlin_tests;
