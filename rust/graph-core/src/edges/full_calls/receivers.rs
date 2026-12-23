use super::*;
mod declared;
pub(super) use declared::Declarations;
mod dynamic;
mod extensions;
mod idioms;
mod swift;
pub(super) use dynamic::php_properties;
pub(super) use swift::swift_annotations;
use variables::{Source, Variables};

const UNIQUE_IMPL: &str =
    "interface-typed receiver call resolved to the unique TypeScript implementation";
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
    fn implementation(&self, owner: &str, name: &str) -> Option<&'a Symbol> {
        let mut stack = vec![(owner, 0)];
        let mut seen = HashSet::new();
        let mut result: Option<&Symbol> = None;
        while let Some((o, depth)) = stack.pop() {
            if depth > 16 || !seen.insert(o) {
                continue;
            }
            for &child in self.children.get(o).into_iter().flatten() {
                if let Some((m, _)) = self.lookup(child, name) {
                    if result.is_some_and(|s| s.id != m.id) {
                        return None;
                    }
                    result = Some(m);
                }
                stack.push((child, depth + 1));
            }
        }
        result
    }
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
    fn named<'s>(&'s self, name: &str) -> impl Iterator<Item = &'a Symbol> + Clone + 's {
        self.global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| compatible(&self.source.language, &s.language))
    }
    fn nearest(&self, idx: &Index<'_>, name: &str, method: Option<&str>) -> Option<&'a Symbol> {
        self.named(name).filter(|s| is_type(s)).min_by_key(|s| {
            (
                method.is_some_and(|method| idx.lookup(&s.id, method).is_none()),
                rank(&s.file_path, &self.source.path),
            )
        })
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
                let Some(owner)=self.nearest(idx,ty,None)else{continue};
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
        self.declared_calls(idx, from, &stripped, offset, &mut vars, emit);
        let mut seen = HashSet::new();
        let mut calls = Vec::new();
        let javascript = from.language == "JavaScript";
        let python = from.language == "Python";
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
            let raw = c.get(1).unwrap();
            if javascript || from.language == "TypeScript" {
                // The TS property scanner also sees the suffix in
                // this.field.method(). Consult the owner of the same this.
                let this = if raw.as_str() == "this" {
                    Some(raw.start())
                } else {
                    stripped[..raw.start()]
                        .trim_end()
                        .strip_suffix('.')
                        .and_then(|prefix| {
                            prefix
                                .strip_suffix('?')
                                .unwrap_or(prefix)
                                .trim_end()
                                .strip_suffix("this")
                        })
                        .map(str::len)
                };
                if this.is_some_and(|pos| {
                    self.js.get(from.file_path.as_str()).is_some_and(|scan| {
                        scan.dynamic_this.contains(&(from.source_start_byte + pos))
                    })
                }) {
                    continue;
                }
            }
            // TypeScript also resolves this.field.method() through typed properties.
            // Keep those local receivers while excluding import-name suffixes.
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
                    let segment = raw.as_str();
                    if from.language != "Java" || self.nearest(idx, segment, None).is_none() {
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
            let receiver = variables::receiver_name(&from.language, raw.as_str());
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
                        emit(site.call(
                            from,
                            to,
                            0.84,
                            "receiver call resolved through imported module path",
                            "import_resolved",
                        ));
                    }
                    continue;
                }
                if !vars.methods.contains_key(receiver) {
                    continue;
                }
            }
            if !receiver.is_empty()
                && (vars.shadows.contains_key(receiver) || seen.insert((receiver, method)))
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
                if seen.insert((receiver, method)) {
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
                let receiver = c.get(1).unwrap().as_str();
                let method = c.get(2).unwrap().as_str();
                if seen.insert((receiver, method)) {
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
                if (!dart && vars.shadows.contains_key(receiver)) || seen.insert((receiver, method))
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
                if seen.insert((receiver, method)) {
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
                if seen.insert((receiver, method)) {
                    calls.push(Site {
                        receiver,
                        method,
                        arg_open: None,
                        resolved: false,
                    })
                }
            }
        }
        // Qualified calls take precedence over inferred types, including for
        // static methods whose receiver also names a type.
        for call in &mut calls {
            if matches!(from.language.as_str(), "Java" | "C++")
                && call
                    .arg_open
                    .is_some_and(|pos| vars.shadow_at(call.receiver, pos).is_some())
            {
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
                emit(call.call(from, to, score, reason, resolution));
                call.resolved = true;
            }
        }
        let properties = idx.properties.get(self.source.path.as_str());
        let namespace = if from.language == "C++" && properties.is_some() {
            idx.cpp_namespace(&from.file_path, from.source_start_byte)
        } else {
            ""
        };
        let variable = |name: &str| {
            vars.methods
                .get(name)
                .map(|(ty, s)| (ty.as_str(), *s))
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
            } else if matches!(name, "this" | "self") {
                if from.container_id.is_empty() {
                    continue;
                }
                (
                    &from.container_id,
                    0.9,
                    "method call on this/self resolved to the enclosing type",
                )
            } else if let Some((ty, source)) = call
                .arg_open
                .and_then(|pos| vars.shadow_at(name, pos))
                .or_else(|| variable(name))
            {
                let Some(owner) = self.nearest(idx, ty, Some(call.method)) else {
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
            } else if let Some(ty) = self.nearest(idx, name, Some(call.method)) {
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
            let mut resolved = idx.lookup(container, call.method);
            if resolved.is_none() && from.language == "PHP" {
                resolved = self
                    .trait_method(idx, container, call.method)
                    .map(|m| (m, false));
                reason = "method call resolved via PHP trait used by the receiver";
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
            if resolved.is_none() && protocol && from.language == "Swift" {
                let mut candidates = self.named(call.method).filter(|s| s.kind == "method");
                if let (Some(to), None) = (candidates.next(), candidates.next()) {
                    if to.id != from.id {
                        emit(call.call(from,to,confidence.min(0.7),"protocol-typed receiver call resolved to the unique implementing method","name_only"));
                        call.resolved = true;
                    }
                }
                continue;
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
            }
            let Some((method, inherited)) = resolved else {
                continue;
            };
            if method.id == from.id {
                continue;
            }
            let method = self.definition(method);
            let inherited_reason;
            if inherited {
                confidence = confidence.min(0.82);
                inherited_reason = format!("{reason} (inherited from a base type)");
                reason = &inherited_reason;
            }
            emit(call.call(from, method, confidence, reason, "type_inferred"));
            if from.language == "TypeScript" && method.signature.trim().starts_with("abstract ") {
                if let Some(imp) = idx
                    .implementation(container, call.method)
                    .filter(|s| s.id != method.id)
                {
                    emit(call.call(
                        from,
                        imp,
                        confidence.min(0.72),
                        UNIQUE_IMPL,
                        "type_inferred",
                    ))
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
                if let Some((ty, _)) = variable(call.receiver) {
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
                emit(call.call(from,method,0.64,"TypeScript receiver call matched unique same-file method on caller inheritance chain","name_only"));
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
                        emit(call.call(
                            from,
                            to,
                            0.68,
                            "Perl receiver call matched globally unique subroutine name",
                            "name_only",
                        ))
                    }
                }
            }
        }
        match from.language.as_str() {
            "Ruby" => self.ruby_calls(idx, from, &stripped, emit),
            "Java" => self.java_chains(idx, from, &stripped, emit),
            "Swift" => self.swift_calls(idx, from, &stripped, &vars, &mut calls, emit),
            "PHP" => self.php_calls(idx, from, &stripped, emit),
            "Rust" if stripped.contains("::") => self.rust_paths(from, &stripped, emit),
            "Kotlin" | "C#" => self.member_chains(idx, from, &stripped, &vars, &mut calls, emit),
            _ => {}
        }
        self.chains(idx, from, &stripped, emit);
        // The production import-name scanner is extension based. A
        // shebang enables Python parsing but does not bind module selectors.
        let imports_enabled =
            from.language != "Python" || extension(&from.file_path).eq_ignore_ascii_case("py");
        for call in calls.iter().filter(|_| imports_enabled) {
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
            let namespace = self.js_namespace(idx, binding);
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
                .filter(|s| !namespace || s.kind != "method")
                .filter(|s| s.id != from.id && binding.matches(&from.file_path, &s.file_path))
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
                    emit(r)
                }
            }
            if !found && count == 1 {
                emit(call.call(
                    from,
                    single.unwrap(),
                    0.84,
                    "receiver call resolved through imported module path",
                    "import_resolved",
                ));
            } else if !found {
                for module in &binding.raw {
                    external(from, module, call.method, &call.detail(), emit)
                }
            }
        }
        if matches!(from.kind.as_str(), "function" | "method") {
            self.accesses(idx, from, &stripped, &vars, emit)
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
        if self.bindings.contains_key(name) {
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
        vars: &Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        Index::field_accesses(
            from,
            block,
            &vars.fields,
            |ty| self.nearest(idx, ty, None),
            |container, name| idx.fields.get(container).and_then(|m| m.get(name)).copied(),
            emit,
        );
    }

    fn chains(&self, idx: &Index<'_>, from: &Symbol, block: &str, emit: &mut dyn FnMut(Relation)) {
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
                        let pattern =
                            regex::Regex::new(&format!(r"{start}{}\s*\(", hop.repeat(depth + 1)))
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
                let receiver = variables::receiver_name(&from.language, c.get(1).unwrap().as_str());
                if receiver == "new"
                    || receiver.is_empty()
                    || (!ctor && receiver.as_bytes()[0].is_ascii_uppercase())
                {
                    continue;
                }
                let names: Vec<_> = c.iter().skip(2).flatten().map(|m| m.as_str()).collect();
                if !seen.insert((receiver, names.clone())) {
                    continue;
                }
                if depth == 2 {
                    suffixes.insert((names[1], names[2]));
                }
                chains.push((depth, ctor, new, receiver, names));
            }
        }
        let method = |name: &str, member: &str| {
            let ty = self.named(name).find(|s| is_type(s))?;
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
    ) {
        let mut seen = HashSet::new();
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
            if field.id == from.id || !seen.insert((kind, &field.id)) {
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
