use super::*;
use crate::syntax::namespaces::{self, PhpBinding, PhpValue, Variable, VariableKind};
mod csharp;
pub(in crate::edges) use csharp::CsharpFacts;
mod declared;
#[cfg(test)]
mod js_property_tests;
mod positions;
#[path = "../../next/lang/rust/rust_dispatch.rs"]
mod rust_dispatch;
pub(super) mod scala;
pub(in crate::edges) use declared::pointer_method as rust_pointer_method;
pub(super) use declared::Declarations;
mod dynamic;
mod extensions;
mod idioms;
pub(super) mod kotlin;
mod swift;
mod zig;
pub(in crate::edges) use dynamic::php_mask;
pub(super) use dynamic::php_properties;
pub(super) use swift::swift_cases;
use variables::{Source, Variables};
pub(in crate::edges) use zig::ZigSites;

const UNIQUE_IMPL: &str =
    "interface-typed receiver call resolved to the unique TypeScript implementation";
const INTERFACE_IMPL: &str = "interface-typed receiver call carried to an implementing method";
/// Ends the reason of a call to a method the receiver's type inherits.
const INHERITED: &str = " (inherited from a base type)";
// Both scans operate on byte-preserving masked text. A dot before a
// receiver selects a property (including optional access), except for spread.
fn selector_prefix(prefix: &str) -> bool {
    let before = prefix.trim_end();
    before.ends_with('#') || before.ends_with('.') && !before.ends_with("...")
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
    // Byte offset of the opening parenthesis.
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
    fn receiver_types<'s>(
        &'s self,
        csharp_access: bool,
        source: &File,
        from: &Symbol,
        name: &str,
    ) -> (
        type_imports::Choice<'a>,
        impl Iterator<Item = &'a Symbol> + Clone + 's,
    ) {
        self.receiver_types_in(csharp_access, source, from, name, false)
    }
    // Like `receiver_types`. A Zig type is chosen by scope only for a call
    // `T.m()` whose path is a `Member` (`zig_scoped`); any other Zig
    // receiver is left to the general rules.
    fn receiver_types_in<'s>(
        &'s self,
        csharp_access: bool,
        source: &File,
        from: &Symbol,
        name: &str,
        zig_scoped: bool,
    ) -> (
        type_imports::Choice<'a>,
        impl Iterator<Item = &'a Symbol> + Clone + 's,
    ) {
        // A C# type can be spelled with its number of type arguments, as in
        // ``Policy`1``; a type that declares another number is not it. An
        // alias hides the number its target has.
        let (name, arity) = match name.split_once('`') {
            Some((name, arity)) if source.language == "C#" => (name, arity.parse().ok()),
            _ => (name, None),
        };
        let lookup = self.type_imports.lookup_name(source, Some(from), name);
        let arity: Option<usize> = arity.filter(|_| lookup == name);
        let candidates = self
            .named(hierarchy::last_segment(lookup))
            .filter(|s| is_type(s))
            .filter(move |s| {
                arity.filter(|_| s.language == "C#").is_none_or(|arity| {
                    self.lexical(&s.file_path).is_none_or(|scopes| {
                        scopes
                            .container(&s.name, s.source_start_byte)
                            .is_none_or(|c| c.arity == arity)
                    })
                })
            });
        // A C# type the caller cannot access takes no part in the lookup.
        let caller = (csharp_access && source.language == "C#")
            .then(|| {
                let scopes = self.lexical(&from.file_path)?;
                self.csharp_caller(source, &scopes, from.source_start_byte)
            })
            .flatten()
            .map(std::rc::Rc::new);
        let candidates = candidates.filter(move |s| {
            caller
                .as_ref()
                .is_none_or(|caller| self.csharp_type_accessible(s, caller))
        });
        if source.language == "Zig" && !zig_scoped {
            return (type_imports::Choice::Unconstrained, candidates);
        }
        if source.language == "Python" && source.path == self.source.path {
            let (root, attribute) = name
                .split_once('.')
                .map_or((name, None), |(m, ty)| (m, Some(ty)));
            if let Some((spec, member)) = self
                .bindings
                .get(root)
                .and_then(|b| b.python_member(root, attribute))
            {
                // Leave direct imports to the existing receiver paths.
                // A re-export may name a class absent from the candidates.
                if let Some((path, original)) =
                    self.modules.python_origin(&source.path, spec, member)
                {
                    let mut classes = self.named(original).filter(|s| {
                        s.kind == "class"
                            && s.file_path == path
                            && !s.local
                            && s.container_id.is_empty()
                    });
                    let choice = match (classes.next(), classes.next()) {
                        (Some(class), None) => type_imports::Choice::Bound(class),
                        _ => type_imports::Choice::Blocked,
                    };
                    return (choice, candidates);
                }
            }
        }
        let choice = self.type_imports.choose_receiver(
            source,
            from,
            name,
            if source.path == self.source.path {
                self.bindings.get(name.split('.').next().unwrap())
            } else {
                None
            },
            candidates.clone(),
        );
        (choice, candidates)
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
            let (choice, _) = self.receiver_types(false, self.source, from, &name);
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
        self.nearest_in(idx, from, name, method, false)
    }
    // Like `nearest`, with `zig_scoped` as in `receiver_types_in`.
    fn nearest_in(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        name: &str,
        method: Option<&str>,
        zig_scoped: bool,
    ) -> Option<&'a Symbol> {
        // A field's spelling belongs to its declaration, which can be in a
        // different file from the call. Never apply the caller's imports
        // or proximity ranking to that type.
        let source = if from.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&from.file_path)?
        };
        // Different source sets can declare the same Kotlin type. Keep a
        // same-file declaration, and rank by method only within the type
        // selected by scope.
        let kotlin_owner = if source.language == "Kotlin" && !name.contains('.') {
            match self.kotlin_scoped_type(source, from, name) {
                Some(None) => return None,
                Some(Some(ty)) if ty.file_path == source.path || method.is_none() => {
                    return Some(ty)
                }
                owner => owner.flatten(),
            }
        } else {
            None
        };
        let (choice, candidates) = self.receiver_types_in(true, source, from, name, zig_scoped);
        let owner = choice.or_else(|| {
            candidates
                .clone()
                .filter(|s| {
                    kotlin_owner.is_none_or(|owner| {
                        s.kind == owner.kind
                            && self.type_imports.type_path(&s.id)
                                == self.type_imports.type_path(&owner.id)
                    })
                })
                .min_by_key(|s| {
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

    // A factory names a function at the write, but its result names a type
    // at the declaration. Never resolve the latter with the caller's imports.
    fn factory_return(&self, factory: &Symbol) -> Option<(&'a File, &'a str)> {
        let file = self.modules.file(&factory.file_path)?;
        let path = namespaces::sites(file)?.return_path(factory.source_start_byte)?;
        Some((file, path))
    }

    // A bare function uses a function import. Only a namespace prefix
    // can expand a type import, and an absolute path bypasses both.
    fn php_factory(
        &self,
        section: &namespaces::Section,
        at: usize,
        name: &str,
    ) -> Option<&'a Symbol> {
        let name = type_imports::php_path(name)?;
        let (first, tail) = name.split_once('\\').unwrap_or((&name, ""));
        let kind = if tail.is_empty() { "function" } else { "type" };
        let mut imports = section.imports.iter().filter(|i| i.binds(at, kind, first));
        let path = if first.is_empty() {
            name
        } else if first.eq_ignore_ascii_case("namespace") && !tail.is_empty() {
            format!("{}\\{tail}", section.name)
        } else if let Some(import) = imports.next() {
            if imports.next().is_some() {
                return None;
            }
            format!("{}{}", import.name, &name[first.len()..])
        } else if tail.is_empty() && !section.name.is_empty() {
            return self.modules.php_bare_function(&section.name, &name);
        } else {
            format!("{}\\{name}", section.name)
        };
        self.modules.php_function(&format!("function {path}"))
    }

    fn php_binding_owner(
        &self,
        section: &namespaces::Section,
        binding: &PhpBinding,
    ) -> Option<(&'a Symbol, Source)> {
        let return_path;
        let (file, at, path, source) = match binding.value.as_ref()? {
            PhpValue::Constructor(class) => {
                (self.source, binding.at, class.as_str(), Source::Local)
            }
            PhpValue::Factory(name) => {
                let factory = self.php_factory(section, binding.at, name)?;
                let unit = self.modules.file(&factory.file_path)?;
                let result = namespaces::sites(unit)?
                    .php_returns
                    .get(&factory.source_start_byte)?;
                if let Some(after) = result.guarded_after {
                    if unit.path != self.source.path || binding.at < after {
                        return None;
                    }
                }
                return_path = type_imports::php_path(&result.path)?;
                (
                    unit,
                    factory.source_start_byte,
                    return_path.as_str(),
                    Source::Factory,
                )
            }
        };
        let type_imports::Choice::Bound(owner) = self.type_imports.php_type(file, at, path) else {
            return None;
        };
        Some((owner, source))
    }

    fn cpp_binding_owner(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        binding: &Variable,
        method: &str,
    ) -> Option<(&'a Symbol, Source)> {
        let path = binding.path.as_deref()?;
        let call = matches!(binding.kind, VariableKind::Call);
        let mut candidates = self
            .named(hierarchy::last_segment(path))
            .filter(|s| is_type(s) || call && s.kind == "function" && s.language == "C++");
        let selected = type_imports::cpp::choose(
            &self.type_imports.cpp,
            self.source,
            Some(from),
            binding.span.start,
            path,
            candidates.clone(),
        )
        .or_else(|| {
            if !call {
                return self.receiver_owner(idx, from, path, Some(method));
            }
            let only = candidates.next()?;
            candidates.next().is_none().then_some(only)
        })?;
        if is_type(selected) {
            let source = if matches!(binding.kind, VariableKind::Parameter) {
                Source::Parameter
            } else {
                Source::Local
            };
            return Some((selected, source));
        }
        let (unit, result) = self.factory_return(selected)?;
        let mut types = self
            .named(hierarchy::last_segment(result))
            .filter(|s| is_type(s));
        let owner = type_imports::cpp::choose(
            &self.type_imports.cpp,
            unit,
            Some(selected),
            selected.source_start_byte,
            result,
            types.clone(),
        )
        .or_else(|| {
            let only = types.next()?;
            types.next().is_none().then_some(only)
        })?;
        Some((owner, Source::Factory))
    }

    pub(in crate::edges) fn receivers(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.language == "Scala" && !is_type(from) {
            // Infix and bare applications do not require a dot.
            idx.scala.emit(self, from, block, offset, emit);
        }
        if is_type(from)
            || (!matches!(from.language.as_str(), "Ruby" | "Kotlin")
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
        let csharp = (from.language == "C#")
            .then(|| self.lexical(&from.file_path))
            .flatten();
        let local_types = csharp.as_deref().and_then(|s| self.csharp_local_types(s));
        if let Some(locals) = local_types {
            self.csharp_locals(
                idx,
                from,
                locals,
                offset..offset + stripped.len(),
                &mut vars,
            );
        }
        if matches!(from.language.as_str(), "Kotlin" | "C#") {
            self.typed_members(idx, from, &stripped, &mut vars, emit);
        }
        let argument_count = |open: usize| csharp.as_ref()?.argument_count(offset + open);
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
                self.source,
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
        // The Rust calls declared types decide, and for a call read by name
        // that reaches a trait's method, its implementations.
        let rust_typed = if from.language == "Rust" {
            self.rust_typed_calls(from, &stripped, offset, emit)
        } else {
            HashSet::new()
        };
        let mut rust_emit;
        let emit = if from.language == "Rust" {
            rust_emit = |r: Relation| {
                self.rust_implementations(&r, emit);
                emit(r);
            };
            &mut rust_emit as &mut dyn FnMut(Relation)
        } else {
            emit
        };
        self.declared_calls(idx, from, &stripped, offset, &mut vars, &rust_typed, emit);
        let swift_typed = if from.language == "Swift" {
            self.swift_typed_calls(idx, from, block, offset, &vars, emit)
        } else {
            HashSet::new()
        };
        // The Zig calls whose receiver's type the syntax tree decides.
        let zig_typed = if from.language == "Zig" {
            self.zig_typed_calls(idx, from, block, offset, emit)
        } else {
            HashSet::new()
        };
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
        // The argument list of each Zig call `T.m()` whose path is a
        // `Member`, the only receivers whose type Zig chooses by scope.
        let mut zig_members = HashSet::new();
        let mut object_calls = Vec::new();
        let mut property_calls = Vec::new();
        // Kotlin sites whose receiver follows a dot, as in ui.Fallback.icon():
        // a qualified name or member, never the local binding it spells.
        let mut dotted = HashSet::new();
        // Of those, sites after `this.`, which name a property of the class.
        let mut this_dotted = HashSet::new();
        // C# bare receivers named like a type nested in a `using static`
        // target, by call site: the type the whole name lookup finds there.
        let mut csharp_static_nested = HashMap::new();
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
        let local_receiver = |open: usize| {
            self.source
                .import_sites
                .as_ref()?
                .ts_receivers
                .get(&(offset + open))
        };
        let local_constructor = |open: usize| {
            self.source
                .import_sites
                .as_ref()?
                .ts_constructors
                .get(&(offset + open))
        };
        let javascript = from.language == "JavaScript";
        let python = from.language == "Python";
        // A top-level PHP scan sees only one interval between imports.
        // Its variables live across those intervals, within this section.
        let php_section = (from.language == "PHP" && from.id.is_empty())
            .then(|| crate::syntax::namespaces::sites(self.source))
            .flatten()
            .and_then(|sites| {
                let at = from.source_start_byte;
                let end = sites.php.partition_point(|s| s.span.start <= at);
                sites.php[..end].last().filter(|s| s.span.contains(&at))
            });
        let php_bindings = |name: &str| {
            let section = php_section?;
            Some((section, section.bindings.get(name)?))
        };
        let cpp_sites = (from.language == "C++")
            .then(|| crate::syntax::namespaces::sites(self.source))
            .flatten();
        // Carry the method already selected for each qualified factory call.
        // The same short name can occur on several owners in this block.
        let mut scala_factories = HashMap::new();
        let mut scala_objects = HashMap::new();
        // Singleton-only names already use qualified dispatch. Only a name
        // in both namespaces needs a separate term lookup.
        let scala_companion = |name: &str| {
            let mut types = self
                .named(name)
                .filter(|ty| ty.language == "Scala" && is_type(ty));
            types
                .clone()
                .any(|ty| self.type_imports.scala.is_object(ty))
                && types.any(|ty| !self.type_imports.scala.is_object(ty))
        };
        let factory_site = |open: usize| match &self.source.call_exclusions {
            crate::syntax::call_sites::Exclusions::ScalaCalls(sites) => {
                sites.qualified_factories.get(&(offset + open)).copied()
            }
            _ => None,
        };
        let scala_local = |name: &str, open: usize| match &self.source.call_exclusions {
            crate::syntax::call_sites::Exclusions::ScalaCalls(sites) => {
                sites.local_receiver(name, offset + open)
            }
            _ => None,
        };
        let cpp_variable = |name: &str, open: usize| {
            let sites = cpp_sites?;
            let pos = offset + open;
            let mut visible = sites
                .variables
                .get(name)?
                .iter()
                .rev()
                .filter(|v| v.span.contains(&pos));
            let inner = visible.next()?;
            // A file can use qualified parameter types from a header
            // without containing a namespace declaration of its own.
            (sites.named
                || !sites.using.is_empty()
                || inner.path.as_ref().is_some_and(|path| path.contains('.'))
                || visible.any(|v| v.path.as_ref().is_some_and(|path| path.contains('.'))))
            .then_some(inner)
        };
        let pattern = if javascript {
            js_receiver_calls()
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
            if !swift_typed.is_empty() && c.get(2).is_some_and(|m| swift_typed.contains(&m.start()))
                || c.get(2).is_some_and(|m| rust_typed.contains(&m.start()))
            {
                continue;
            }
            let raw = c.get(1).unwrap();
            // Only parsed Scala selections may bind this, including when
            // the parent order was undecidable and emitted no relation.
            if from.language == "Scala" && raw.as_str() == "this" {
                continue;
            }
            if javascript || from.language == "TypeScript" {
                let scan = self.js.get(from.file_path.as_str());
                if let Some(ty) = scan.and_then(|s| {
                    s.property_types
                        .at(offset + raw.start(), raw.as_str(), &idx.parent)
                }) {
                    use crate::syntax::js_scopes::PropertyType;
                    let (Some(method), Some(call)) = (c.get(2), c.get(0)) else {
                        continue;
                    };
                    let method = method.as_str();
                    let ty = match ty {
                        Some(PropertyType::Intersection { base, members }) => {
                            if members.iter().any(|key| key == method) {
                                continue;
                            }
                            base.as_str()
                        }
                        Some(PropertyType::Named(name)) => name.as_str(),
                        Some(PropertyType::Factory(name)) => {
                            let Some([ty]) = idx
                                .returns
                                .get(from.file_path.as_str())
                                .and_then(|map| map.get(name.as_str()))
                                .map(Vec::as_slice)
                            else {
                                continue;
                            };
                            ty.as_str()
                        }
                        None => continue,
                    };
                    property_calls.push((
                        Site {
                            receiver: raw.as_str(),
                            method,
                            arg_open: Some(call.end() - 1),
                            resolved: false,
                        },
                        ty,
                    ));
                    continue;
                }
                if raw.as_str() == "this"
                    && scan.is_some_and(|s| s.dynamic_this.contains(&(offset + raw.start())))
                    || this_prefix(raw.start())
                {
                    continue;
                }
            }

            if (javascript
                || matches!(from.language.as_str(), "TypeScript" | "Vue" | "Python")
                    && self.bindings.contains_key(raw.as_str()))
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
            // What `csharp_static_nested` finds for a bare C# receiver.
            let mut nested = None;
            // A Zig call through a namespace path is the direct pass's: it
            // binds only to what the path names.
            let zig = (from.language == "Zig")
                .then(|| c.get(2).and_then(|m| self.zig_call(offset + m.start())))
                .flatten();
            if matches!(
                zig,
                Some(
                    zig_paths::Named::To(_) | zig_paths::Named::Outside | zig_paths::Named::Absent
                )
            ) || c
                .get(2)
                .is_some_and(|m| zig_typed.contains(&(offset + m.start())))
            {
                continue;
            }
            let receiver = if from.language == "C#" {
                let before = stripped[..raw.start()].trim_end();
                if before.ends_with('.') {
                    // After a dot only a type path, as in `Outer.Inner.Ping()`,
                    // is a receiver this pass can type. Its last segment is
                    // a declared type.
                    if self.csharp_types(raw.as_str()).next().is_none() {
                        continue;
                    }
                    let at = offset + raw.start();
                    match self.csharp_type_receiver(idx, from, csharp.as_deref(), at) {
                        Some(path) => path,
                        None => continue,
                    }
                } else if before.ends_with(['?', ']'])
                    || before.ends_with(')')
                        && !csharp
                            .as_ref()
                            .is_some_and(|scopes| scopes.foreach_statement_at(offset + raw.start()))
                {
                    continue;
                } else {
                    // A nested type `using static` imports is hidden by any
                    // value of its name, as an event is in `Foo.Invoke()`.
                    let at = offset + raw.start();
                    if self
                        .type_imports
                        .csharp_static_types(&from.file_path, at)
                        .next()
                        .is_some()
                    {
                        nested =
                            self.csharp_static_nested(from, csharp.as_deref(), raw.as_str(), at);
                    }
                    self.qualified_receiver(&stripped, raw)
                }
            } else {
                self.qualified_receiver(&stripped, raw)
            };
            let method = c.get(2).unwrap().as_str();
            let open = c.get(0).unwrap().end() - 1;
            // In h.p.run(), p is a selector, never a Scala local named p.
            // Leave unrelated qualified object calls to the existing pass.
            if from.language == "Scala"
                && selector_prefix(&stripped[..raw.start()])
                && (scala_local(receiver, open).is_some() || vars.methods.contains_key(receiver))
            {
                continue;
            }
            // A simple object receiver is a term, even when a class has
            // the same path. Resolve each site before grouping calls, since
            // two blocks can import different objects under the same name.
            if from.language == "Scala"
                && !selector_prefix(&stripped[..raw.start()])
                && !vars.methods.contains_key(receiver)
                && scala_local(receiver, open).is_none()
                && scala_companion(receiver)
            {
                match self.type_imports.scala.object_at(
                    self.source,
                    from,
                    receiver,
                    offset + raw.start(),
                ) {
                    type_imports::Choice::Bound(owner) => {
                        scala_objects.insert(open, owner);
                    }
                    type_imports::Choice::Blocked => continue,
                    type_imports::Choice::Unconstrained => {}
                }
            }
            if let Some(found) = nested {
                csharp_static_nested.insert(open, found);
            }
            if matches!(zig, Some(zig_paths::Named::Member)) {
                zig_members.insert(open);
            }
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
            let local = local_receiver(open);
            if let Some(Some(pos)) = local {
                if self
                    .destructured(receiver, *pos)
                    .is_some_and(|b| b.js_whole_require || b.js_namespace)
                {
                    // Two calls spelling api.run() can select different
                    // declarations even inside the same function.
                    object_calls.push(Site {
                        receiver,
                        method,
                        arg_open: Some(open),
                        resolved: false,
                    });
                    continue;
                }
            }
            // A require of an object literal cannot refer to a private class
            // just because the importing alias has that class's name.
            let required = commonjs(receiver);
            if required && self.commonjs_visible(receiver, offset + raw.start()) {
                if first((receiver, method, None), &c) {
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
            if vars.shadows.contains_key(receiver) && kotlin_dotted(raw.start()) {
                dotted.insert(open);
                if this_prefix(raw.start()) {
                    this_dotted.insert(open);
                }
            }
            if !receiver.is_empty()
                && (local.is_some()
                    || local_constructor(open).is_some()
                    || scala_local(receiver, open).is_some()
                    || scala_objects.contains_key(&open)
                    || factory_site(open).is_some()
                    || required
                    || vars.shadows.contains_key(receiver)
                    || php_bindings(receiver).is_some()
                    || cpp_sites.is_some_and(|sites| {
                        sites.variables.get(receiver).is_some_and(|v| v.len() > 1)
                    })
                    // Each such C# site keeps its own lookup: a local of
                    // one call site does not hide the type at another.
                    || csharp_static_nested.contains_key(&open)
                    || argument_count(open).is_some()
                    || first((receiver, method, capture(open)), &c))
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
                if first((receiver, method, None), &c) {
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
                if !swift_typed.is_empty()
                    && c.get(2).is_some_and(|m| swift_typed.contains(&m.start()))
                {
                    continue;
                }
                let receiver = self.qualified_receiver(&stripped, c.get(1).unwrap());
                let method = c.get(2).unwrap().as_str();
                if first((receiver, method, None), &c) {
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
        // Objective-C message sends are bound from the syntax tree by
        // objc_messages, which reads the full selector and receiver.
        if from.language == "Dart" {
            let pattern = re!(r"\b([A-Za-z_][A-Za-z0-9_$]*)\s*\.\s*([A-Za-z_][A-Za-z0-9_$]*)\s*=");
            for c in pattern.captures_iter(&stripped) {
                let whole = c.get(0).unwrap();
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                if stripped[whole.end()..].starts_with(['=', '>'])
                    || stripped[..whole.start()]
                        .trim_end_matches([' ', '\t'])
                        .ends_with('.')
                {
                    continue;
                }
                setters.insert((receiver, method));
                if first((receiver, method, None), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: None,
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
                } else if first((receiver, method, None), &c) {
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
                if first((receiver, method, None), &c) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: None,
                        resolved: false,
                    })
                }
            }
        }
        let send = |call: &Site<'_>, edge: Relation, emit: &mut dyn FnMut(Relation)| {
            if let Some(positions) = &positions {
                positions.record(self, call, &edge, true);
            }
            emit(edge);
        };
        // Qualified calls take precedence over inferred types, including for
        // static methods whose receiver also names a type.
        for call in &mut calls {
            if commonjs(call.receiver)
                || (from.language == "Scala"
                    && vars.methods.contains_key(call.receiver)
                    && scala_companion(call.receiver))
                || call
                    .arg_open
                    .is_some_and(|open| scala_local(call.receiver, open).is_some())
                || php_bindings(call.receiver).is_some()
                || call
                    .arg_open
                    .and_then(|open| cpp_variable(call.receiver, open))
                    .is_some()
                || matches!(from.language.as_str(), "Java" | "C++" | "Kotlin")
                    && call
                        .arg_open
                        .filter(|pos| !dotted.contains(pos))
                        .is_some_and(|pos| vars.shadow_at(call.receiver, pos).is_some())
                || call.arg_open.is_some_and(|pos| this_dotted.contains(&pos))
                    && property(call.receiver).is_some()
            {
                continue;
            }
            let object = call.arg_open.and_then(|at| scala_objects.get(&at));
            if object.is_none() {
                let member = call.arg_open.is_some_and(|pos| zig_members.contains(&pos));
                let (choice, mut types) =
                    self.receiver_types_in(true, self.source, from, call.receiver, member);
                if types.next().is_some() && !matches!(choice, type_imports::Choice::Unconstrained)
                {
                    // The typed pass below must choose the owner before looking up a method.
                    continue;
                }
            }
            let qualified = call.detail();
            let candidates = self.named(call.method).filter(|s| {
                s.kind == "method"
                    && s.id != from.id
                    && object.map_or_else(
                        || s.qualified_name == qualified || s.name == qualified,
                        |owner| s.container_id == owner.id,
                    )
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
                if let Some(at) = call.arg_open.and_then(factory_site) {
                    scala_factories.insert(at, to);
                }
                let edge = call.call(from, to, score, reason, resolution);
                if let Some(positions) = &positions {
                    // Only the first argument list was resolved for an overload.
                    positions.record(self, call, &edge, resolution != "type_inferred");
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
        let swift_scope = (from.language == "Swift").then(|| self.swift_enclosing_method(from));
        let variable = |name: &str, open: Option<usize>| {
            if let Some(scope) = swift_scope {
                return idx.swift_variable(scope, &vars, name, offset + open?);
            }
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
        // Property sites take only the typed path, never the qualified or
        // import fallbacks for a bare receiver of the same spelling.
        for (call, js_property) in calls
            .iter_mut()
            .map(|c| (c, None))
            .chain(property_calls.iter_mut().map(|(c, ty)| (c, Some(*ty))))
        {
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
            } else if let Some(local) = call.arg_open.and_then(|open| scala_local(name, open)) {
                // An untyped inner binding also hides the name from the
                // scope-insensitive constructor inference below.
                let Some((ty, at)) = local else { continue };
                let type_imports::Choice::Bound(owner) =
                    self.type_imports
                        .scala
                        .type_at(self.source, from, ty, Some(at))
                else {
                    continue;
                };
                let (score, why) = Source::Local.receiver_call();
                (&owner.id, score, why)
            } else if let Some(object) = call.arg_open.and_then(|at| scala_objects.get(&at)) {
                // Only inherited members remain after the qualified pass.
                // Never retry on the companion class or guess an overload.
                if call.resolved
                    || idx
                        .methods
                        .get(object.id.as_str())
                        .is_some_and(|ms| ms.contains_key(call.method))
                {
                    continue;
                }
                (
                    &object.id,
                    0.82,
                    "static method call resolved to the named type",
                )
            } else if let Some((section, bindings)) = php_bindings(name) {
                let Some(open) = call.arg_open else { continue };
                let Some(binding) = section.reaching_write(bindings, open) else {
                    continue;
                };
                let Some((owner, source)) = self.php_binding_owner(section, binding) else {
                    continue;
                };
                let (score, why) = source.receiver_call();
                (&owner.id, score, why)
            } else if let Some(binding) = call.arg_open.and_then(|open| cpp_variable(name, open)) {
                let Some((owner, source)) = self.cpp_binding_owner(idx, from, binding, call.method)
                else {
                    continue;
                };
                let (score, why) = source.receiver_call();
                (&owner.id, score, why)
            } else if js_property.is_none() && matches!(name, "this" | "self") {
                if from.container_id.is_empty() {
                    continue;
                }
                (
                    &from.container_id,
                    0.9,
                    "method call on this/self resolved to the enclosing type",
                )
            } else if let Some((ty, source)) =
                js_property
                    .map(|ty| (ty, Source::Property))
                    .or_else(|| match call.arg_open {
                        Some(pos) if this_dotted.contains(&pos) => property(name),
                        // Only a property can be the member a dotted receiver names.
                        Some(pos) if dotted.contains(&pos) => variable(name, call.arg_open)
                            .filter(|(_, source)| matches!(source, Source::Property)),
                        open => open
                            .and_then(|pos| {
                                let own = from.language == "Rust"
                                    && declared::pointer_method(call.method);
                                vars.shadow_call(name, pos, own)
                            })
                            .or_else(|| variable(name, call.arg_open)),
                    })
            {
                let origin = if matches!(source, Source::Property)
                    && matches!(from.language.as_str(), "C#" | "Kotlin")
                {
                    idx.field_declaration(&from.container_id, name)
                        .unwrap_or(from)
                } else {
                    from
                };
                let owner = if let Some((class, pos)) = call.arg_open.and_then(local_constructor) {
                    // Resolve the type where the instance was constructed. A
                    // file import of the same name may refer to another class.
                    let Some(binding) = pos.and_then(|at| self.destructured(class, at)) else {
                        continue;
                    };
                    let export = binding.member.as_deref().unwrap_or(class);
                    match self.type_imports.choose(
                        self.source,
                        Some(from),
                        class,
                        Some(binding),
                        self.named(export).filter(|s| is_type(s)),
                    ) {
                        type_imports::Choice::Bound(owner) => Some(owner),
                        type_imports::Choice::Blocked | type_imports::Choice::Unconstrained => None,
                    }
                } else {
                    self.receiver_owner(idx, origin, ty, Some(call.method))
                };
                let Some(owner) = owner else { continue };
                protocol = owner.kind == "protocol";
                let (score, why) = source.receiver_call();
                (&owner.id, score, why)
            } else if let Some(ty) = self
                .nearest_in(
                    idx,
                    from,
                    name,
                    Some(call.method),
                    call.arg_open.is_some_and(|pos| zig_members.contains(&pos)),
                )
                .filter(|ty| {
                    call.arg_open
                        .and_then(|open| csharp_static_nested.get(&open))
                        .is_none_or(|found| {
                            found.as_deref().is_some_and(|path| {
                                self.type_imports.type_path(&ty.id) == Some(path)
                            })
                        })
                })
            {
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
            } else if from.language == "C#" {
                self.csharp_method(idx, container, call.method)
                    .map(|(method, up)| {
                        let count = call.arg_open.and_then(argument_count);
                        // Even with a known concrete receiver the call binds
                        // to the declared signature before virtual dispatch.
                        let declaration = call
                            .arg_open
                            .filter(|p| !this_dotted.contains(p) && !dotted.contains(p))
                            .and_then(|p| local_types?.declared_receiver(name, offset + p))
                            .and_then(|ty| self.receiver_owner(idx, from, ty, Some(call.method)))
                            .and_then(|owner| self.csharp_method(idx, &owner.id, call.method));
                        let target = match declaration {
                            Some((declared, _)) => self.csharp_implementation(
                                method,
                                self.csharp_overload(declared, count),
                            ),
                            None => self.csharp_overload(method, count),
                        };
                        (target, up)
                    })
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
                if let Some(edge) = self.swift_protocol_call(idx, from, call, confidence, &[], true)
                {
                    send(call, edge, emit);
                    call.resolved = true;
                    continue;
                }
                // Without a unique implementation, retain the protocol
                // requirement itself when one was declared.
            }
            if resolved.is_none() && from.language == "Ruby" && call.method == "new" {
                resolved = idx.lookup(container, "initialize");
                reason = "Ruby Class.new call resolved to the class initialize constructor";
            }
            if resolved.is_none() && from.language == "TypeScript" {
                resolved = idx
                    .implementation(container, call.method)
                    .map(|m| (m, false));
                confidence = confidence.min(0.72);
                reason = UNIQUE_IMPL;
                // TypeScript records no method for an interface member, so a
                // call through it can only land on the implementations.
                if resolved.is_none() && idx.interfaces.contains(container) {
                    let targets = idx.implementations(container, call.method, None);
                    for &to in targets.iter().filter(|to| to.id != from.id) {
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
                    if !targets.is_empty() {
                        call.resolved = true;
                        continue;
                    }
                }
            }
            if resolved.is_none() && matches!(from.language.as_str(), "Java" | "Kotlin") {
                if let Some(default) = idx.interface_default(container, call.method) {
                    resolved = Some((default, true));
                    reason = "method call resolved to an interface default method";
                }
            }
            if resolved.is_none() {
                resolved = self
                    .rust_default_method(from, container, call.method)
                    .map(|m| (m, true));
            }
            let Some((method, inherited)) = resolved else {
                continue;
            };
            if method.id == from.id {
                continue;
            }
            let method = self.definition(method);
            if let Some(at) = call.arg_open.and_then(factory_site) {
                scala_factories.insert(at, method);
            }
            let inherited_reason;
            if inherited {
                confidence = confidence.min(0.82);
                inherited_reason = format!("{reason}{INHERITED}");
                reason = &inherited_reason;
            }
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
                    let other = from.language == "C#" && !self.csharp_implements(to, container);
                    let to = if from.language == "C#" {
                        self.csharp_implementation(to, method)
                    } else {
                        to
                    };
                    if to.id != from.id && !other {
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
                    )
                }
            }
            call.resolved = true
        }
        if from.language == "TypeScript" && !from.container_id.is_empty() {
            for call in &calls {
                if call.resolved
                    || self.bindings.contains_key(call.receiver)
                    || call
                        .arg_open
                        .is_some_and(|pos| vars.shadow_at(call.receiver, pos).is_some())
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
            "Swift" => {
                self.swift_calls(idx, from, &stripped, &vars, &mut calls, &swift_typed, emit)
            }
            "PHP" => self.php_calls(idx, from, &stripped, emit),
            "Kotlin" | "C#" => self.member_chains(idx, from, &stripped, &vars, &mut calls, emit),
            _ => {}
        }
        self.chains(
            idx,
            from,
            &stripped,
            offset,
            &vars,
            &scala_factories,
            &rust_typed,
            emit,
        );
        // The production import-name scanner is extension based. A
        // shebang enables Python parsing but does not bind module selectors.
        let imports_enabled = from.language != "Python"
            || matches!(
                extension(&from.file_path).to_ascii_lowercase().as_str(),
                "py" | "pyi"
            );
        for call in calls
            .iter()
            .filter(|call| !commonjs(call.receiver))
            .chain(&object_calls)
            .filter(|_| imports_enabled)
        {
            if self.shadows_module(from, call.receiver, call.method) {
                continue;
            }
            let binding = match call.arg_open.and_then(local_receiver) {
                Some(Some(pos)) => self
                    .destructured(call.receiver, *pos)
                    .filter(|b| b.js_whole_require || b.js_namespace),
                Some(None) => None,
                None => self.bindings.get(call.receiver),
            };
            let Some(binding) = binding else {
                continue;
            };
            // An imported object is not a namespace. Only methods on its
            // constructed type are candidates, even for unresolved calls.
            if javascript && self.js_singleton(idx, call.receiver).is_some()
                || python && self.python_object_name(idx, call.receiver)
            {
                continue;
            }
            if let Some(to) =
                Self::bound_commonjs_object(idx, binding).and_then(|m| m.get(call.method))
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
            let unique = single.filter(|to| count == 1 && importable(&from.language, &to.language));
            if let (false, Some(to)) = (found, unique) {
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
            } else if !found {
                for module in &binding.raw {
                    let class;
                    let (module, method) = if python
                        && self.modules.resolve(&from.file_path, module).is_some()
                    {
                        if binding.module {
                            let Some(target) =
                                self.modules
                                    .python_external(&from.file_path, module, call.method)
                            else {
                                continue;
                            };
                            target
                        } else {
                            let Some((spec, member)) = binding.python_member(call.receiver, None)
                            else {
                                continue;
                            };
                            let Some((upstream, original)) =
                                self.modules.python_external(&from.file_path, spec, member)
                            else {
                                continue;
                            };
                            class = format!("{upstream}.{original}");
                            (class.as_str(), call.method)
                        }
                    } else {
                        (module.as_str(), call.method)
                    };
                    external(from, module, method, &call.detail(), &mut |edge| {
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

    fn scala_factory_owner(&self, factory: &Symbol) -> Option<&'a str> {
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
            type_imports::Choice::Bound(owner) => Some(owner.id.as_str()),
            _ => None,
        }
    }

    fn chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &Variables,
        scala_factories: &HashMap<usize, &Symbol>,
        decided: &HashSet<usize>,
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
        // A Rust macro's or attribute's tokens start after a `!` or `#`:
        // a chain before the first one is outside every token tree, and
        // the unread guard below is not consulted for it.
        let first_tree = if from.language == "Rust" {
            block.find(['!', '#'])
        } else {
            None
        };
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
                // The syntax tree resolves a Rust call on a literal or an
                // associated call's result whose type it decides, Known or
                // Outside; a call it cannot decide, and the later hops of a
                // longer chain, stay here. Tokens a macro does not evaluate
                // hold no call. One that declared types decide is emitted.
                if from.language == "Rust"
                    && (c
                        .get(depth + 2)
                        .is_some_and(|m| decided.contains(&m.start()))
                        || depth == 0
                            && c.get(2)
                                .is_some_and(|m| self.rust_chain_at(idx, offset + m.start()))
                        || [c.get(0), c.get(depth + 2)].into_iter().flatten().any(|m| {
                            first_tree.is_some_and(|t| t < m.start())
                                && self.rust_unread_at(offset + m.start())
                        }))
                {
                    continue;
                }
                let token = c.get(1).unwrap();
                let start = token.start();
                let (receiver, at) = match &self.source.call_exclusions {
                    crate::syntax::call_sites::Exclusions::ScalaCalls(sites) if ctor => {
                        sites.qualified_constructor(offset + token.end())
                    }
                    _ => None,
                }
                .unwrap_or_else(|| (self.qualified_receiver(block, token), offset + start));
                if receiver == "new"
                    || receiver.is_empty()
                    || (!ctor && receiver.starts_with(char::is_uppercase))
                {
                    continue;
                }
                // A Kotlin value named like a type, such as a parameter of
                // function type, is invoked here rather than constructed. A
                // qualified constructor such as ui.Fallback() names the type.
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
                let scala_type = match &self.source.call_exclusions {
                    // A selector is not a bare factory. A missing declaration
                    // or result cannot borrow a same-named return in this file.
                    crate::syntax::call_sites::Exclusions::ScalaCalls(_)
                        if !ctor && selector_prefix(&block[..start]) =>
                    {
                        let factory = scala_factories
                            .get(&at)
                            .copied()
                            .or_else(|| idx.scala.selected_at(from, at));
                        let Some(owner) = factory.and_then(|s| self.scala_factory_owner(s)) else {
                            continue;
                        };
                        Some(owner)
                    }
                    crate::syntax::call_sites::Exclusions::ScalaCalls(sites) if depth == 0 => {
                        let declared = if ctor {
                            Some((receiver, at))
                        } else {
                            sites.factory_result(receiver, at)
                        };
                        if let Some((ty, at)) = declared {
                            let type_imports::Choice::Bound(owner) = self
                                .type_imports
                                .scala
                                .type_at(self.source, from, ty, Some(at))
                            else {
                                continue;
                            };
                            Some(owner.id.as_str())
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if !seen.insert((ctor, receiver, names.clone(), scala_type)) {
                    continue;
                }
                if depth == 2 {
                    suffixes.insert((names[1], names[2]));
                }
                chains.push((depth, ctor, new, receiver, names, scala_type));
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
        for (depth, ctor, new, receiver, names, mut scala_type) in chains {
            let last = names[depth];
            if !ctor && depth == 0 && suffixes.contains(&(receiver, last)) {
                continue;
            }
            let mut types: Vec<_> = if scala_type.is_some() {
                Vec::new()
            } else if ctor {
                vec![receiver]
            } else {
                returns(&from.file_path, receiver).collect()
            };
            if depth > 0 && !ctor {
                types.truncate(1)
            }
            for member in &names[..depth] {
                if let Some(owner) = scala_type.take() {
                    if let Some(m) = idx.methods.get(owner).and_then(|ms| ms.get(*member)) {
                        types.extend(returns(&m.file_path, member));
                    }
                    continue;
                }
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
                let selected = if let Some(owner) = scala_type {
                    idx.methods
                        .get(owner)
                        .and_then(|methods| methods.get(last))
                        .copied()
                        .filter(|m| m.id != from.id)
                } else {
                    types
                        .into_iter()
                        .filter_map(|ty| method(ty, last))
                        .find(|m| m.id != from.id)
                };
                let Some(m) = selected else {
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
mod kotlin_tests;

#[cfg(test)]
mod csharp_local_tests;
