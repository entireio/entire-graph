//! Pascal names are visible in their own file and in explicitly used units.
//! Never resolve an unknown receiver by globally matching a method name.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Project<'a> {
    full: bool,
    delphi_forms: HashSet<(&'a str, String)>,
    units: HashMap<String, Option<&'a File>>,
    classes: HashMap<String, Vec<&'a File>>,
    field_types: HashMap<&'a str, HashMap<String, Option<&'a Symbol>>>,
    exported_vars: HashMap<&'a str, HashMap<String, Option<&'a Symbol>>>,
    bases: HashMap<&'a str, &'a Symbol>,
    names: HashMap<&'a str, HashMap<String, Option<&'a Symbol>>>,
}

// Resolve field types in the declaring unit. Locals still use the
// caller's lexical type scope.
enum Receiver<'a> {
    Named(String),
    Declared(Option<&'a Symbol>),
}

enum Member<'a> {
    // A field supplies its declared type. A nested type qualifies itself.
    Qualifier(Option<&'a Symbol>),
    Method(&'a Symbol),
    Hidden,
}

fn insert_unique<'a, T>(map: &mut HashMap<String, Option<&'a T>>, name: String, item: &'a T) {
    map.entry(name)
        .and_modify(|value| *value = None)
        .or_insert(Some(item));
}

fn link(from: &Symbol, to: &Symbol, kind: &str, site: Token, reason: &str) -> Relation {
    let local = from.file_path == to.file_path;
    Relation {
        record_type: "relation",
        from_id: from.id.clone(),
        to_id: to.id.clone(),
        kind: kind.into(),
        confidence: 0.92,
        reason: reason.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        relation_scope: if local { "file" } else { "module" }.into(),
        resolution: if local { "exact" } else { "import_resolved" }.into(),
        evidence: vec![Evidence::new(
            "pascal_reference",
            &from.file_path,
            site.line,
            site.line,
            site.text,
        )],
        ..Default::default()
    }
}

// Match filenames case-insensitively within the same inventory directory.
fn form_key(stem: &str) -> (&str, String) {
    let (dir, name) = stem.rsplit_once('/').unwrap_or(("", stem));
    (dir, name.to_lowercase())
}

impl<'a> Project<'a> {
    pub(crate) fn new(inv: &'a Inventory) -> Self {
        let mut p = Self {
            full: inv.full,
            ..Default::default()
        };
        let files = inv
            .files
            .iter()
            .filter(|f| f.language == "Pascal" && !f.skip);
        for f in files.clone() {
            if let Some((stem, ext)) = f.path.rsplit_once('.') {
                if ext.eq_ignore_ascii_case("dfm") {
                    p.delphi_forms.insert(form_key(stem));
                }
            }
            let mut names = HashMap::new();
            for s in &f.symbols {
                let key = s.qualified_name.to_lowercase();
                match s.kind.as_str() {
                    "unit" => insert_unique(&mut p.units, key, f),
                    "class" => {
                        p.classes.entry(key.clone()).or_default().push(f);
                        insert_unique(&mut names, key, s);
                    }
                    "record" | "interface" | "function" | "procedure" | "method" => {
                        insert_unique(&mut names, key, s)
                    }
                    _ => {}
                }
            }
            p.names.insert(&f.path, names);
        }
        for f in files {
            p.index_declarations(f);
        }
        p
    }

    // A nested class sees sibling types before unit-level declarations.
    // Preserve ambiguous matches so neither pass falls back to a global.
    fn base_name(&self, class: &Symbol, name: String) -> String {
        let mut owner = class.qualified_name.as_str();
        while let Some((parent, _)) = owner.rsplit_once('.') {
            let candidate = format!("{}.{name}", parent.to_lowercase());
            if self.names[class.file_path.as_str()].contains_key(&candidate) {
                return candidate;
            }
            owner = parent;
        }
        name
    }

    // Resolve fields, properties, bases and exported variables in their
    // declaring section. Implementation-only uses may add homonyms.
    fn index_declarations(&mut self, f: &'a File) {
        if !f
            .symbols
            .iter()
            .any(|s| matches!(s.kind.as_str(), "unit" | "class" | "record" | "interface"))
        {
            return;
        }
        let text = String::from_utf8_lossy(&f.content);
        let ts: Vec<_> = tokens(&text).collect();
        let boundary = implementation_start(&ts);
        let mut imports = self.imports(&ts[..boundary]);
        let public_count = imports.len();
        imports.extend(self.imports(&ts[boundary..]));
        for class in f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "class" | "record" | "interface"))
        {
            let start = ts.partition_point(|t| t.offset < class.source_start_byte);
            let end = ts.partition_point(|t| t.offset < class.source_end_byte);
            if start >= end {
                continue;
            }
            let interface = (start < boundary).then_some(public_count);
            let block = &ts[start..end];
            if self.full && class.kind == "class" {
                if let Some(mut first) = base_start(block) {
                    let name =
                        self.base_name(class, declared_name(block, &mut first).to_lowercase());
                    if let Some(base) = self
                        .visible(&f.path, &imports, &name, interface)
                        .filter(|s| s.kind == "class")
                    {
                        self.bases.insert(&class.id, base);
                    }
                }
            }
            let mut fields = HashMap::new();
            for (name, ty) in member_bindings(block) {
                let nested = format!("{}.{ty}", class.qualified_name.to_lowercase());
                let ty = if self.names[f.path.as_str()].contains_key(&nested) {
                    nested
                } else {
                    self.base_name(class, ty)
                };
                let target = self.visible(&f.path, &imports, &ty, interface);
                fields.insert(
                    name,
                    target.filter(|s| matches!(s.kind.as_str(), "class" | "record" | "interface")),
                );
            }
            self.field_types.insert(&class.id, fields);
        }
        if !f.symbols.iter().any(|s| s.kind == "unit") {
            return;
        }
        let Some(interface) = ts[..boundary].iter().position(|t| t.is("interface")) else {
            return;
        };
        let public = &ts[interface + 1..boundary];
        let mut exports = HashMap::new();
        for (name, ty) in declaration_bindings(public, true) {
            let target = self
                .visible(&f.path, &imports, &ty, Some(public_count))
                .filter(|s| matches!(s.kind.as_str(), "class" | "interface" | "record"));
            exports.insert(name, target);
        }
        if !exports.is_empty() {
            self.exported_vars.insert(&f.path, exports);
        }
    }

    // Consume the optional qualified unit and the variable, leaving the
    // remaining fields for the normal receiver walk. Ambiguity blocks fallback.
    fn imported_receiver<'s>(
        &self,
        imports: &[(String, &'a File)],
        path: &'s str,
    ) -> Option<(&'s str, Option<&'a Symbol>)> {
        let mut found = None;
        let mut origin = None;
        for (unit, file) in imports {
            let Some(exports) = self.exported_vars.get(file.path.as_str()) else {
                continue;
            };
            let key = path
                .strip_prefix(unit)
                .and_then(|s| s.strip_prefix('.'))
                .unwrap_or(path);
            let (name, rest) = key.split_once('.').unwrap_or((key, ""));
            if let Some(ty) = exports.get(name) {
                if origin.is_some_and(|p| p != file.path.as_str()) {
                    return Some(("", None));
                }
                origin = Some(file.path.as_str());
                found = Some((rest, *ty));
            }
        }
        found
    }

    fn imports(&self, ts: &[Token]) -> Vec<(String, &'a File)> {
        uses(ts)
            .into_iter()
            .filter_map(|(_, name)| {
                let key = name.to_lowercase();
                let unit = self.units.get(&key).copied().flatten()?;
                Some((key, unit))
            })
            .collect()
    }

    // A field, an ambiguous override or a cycle blocks fallback to an
    // unrelated member. Only a genuine miss permits the next WITH scope.
    fn member(&self, caller: &str, mut class: &'a Symbol, name: &str) -> Option<Member<'a>> {
        let mut seen = HashSet::new();
        loop {
            if let Some(ty) = self
                .field_types
                .get(class.id.as_str())
                .and_then(|fields| fields.get(name))
            {
                return Some(Member::Qualifier(*ty));
            }
            let key = format!("{}.{name}", class.qualified_name.to_lowercase());
            if let Some(hit) = self.names.get(class.file_path.as_str())?.get(&key) {
                return Some(match hit {
                    Some(s) if s.file_path == caller || !s.local => match s.kind.as_str() {
                        "method" => Member::Method(s),
                        "class" | "record" | "interface" => Member::Qualifier(Some(s)),
                        _ => Member::Hidden,
                    },
                    _ => Member::Hidden,
                });
            }
            let base = self.bases.get(class.id.as_str())?;
            if !seen.insert(class.id.as_str()) {
                return Some(Member::Hidden);
            }
            class = base;
        }
    }

    fn method(&self, caller: &str, class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        match self.member(caller, class, name)? {
            Member::Method(s) => Some(s),
            _ => None,
        }
    }

    fn with_member(
        &self,
        caller: &str,
        scopes: &[(usize, Option<&'a Symbol>)],
        name: &str,
    ) -> Option<Member<'a>> {
        for (depth, (_, receiver)) in scopes.iter().rev().enumerate() {
            if depth >= 64 {
                return Some(Member::Hidden);
            }
            let Some(class) = receiver else {
                return Some(Member::Hidden);
            };
            if let Some(member) = self.member(caller, class, name) {
                return Some(member);
            }
        }
        None
    }

    fn visible(
        &self,
        path: &str,
        imports: &[(String, &'a File)],
        name: &str,
        interface_imports: Option<usize>,
    ) -> Option<&'a Symbol> {
        match self.names.get(path)?.get(name) {
            Some(Some(s)) if interface_imports.is_some() && s.local => {}
            Some(s) => return *s,
            None => {}
        }
        let imports = interface_imports.map_or(imports, |count| &imports[..count]);
        let mut found = None;
        for (unit, file) in imports {
            let key = name
                .strip_prefix(unit)
                .and_then(|k| k.strip_prefix('.'))
                .unwrap_or(name);
            if let Some(candidate) = self.names.get(file.path.as_str())?.get(key) {
                let candidate = (*candidate)?;
                if candidate.local {
                    continue;
                }
                if found.is_some_and(|s: &Symbol| s.id != candidate.id) {
                    return None;
                }
                found = Some(candidate);
            }
        }
        found
    }

    fn lookup(&self, path: &str, name: &str) -> Option<&'a Symbol> {
        self.names.get(path)?.get(name).copied().flatten()
    }

    fn form(&self, form: &Symbol, ts: &[Token], emit: &mut dyn FnMut(Relation)) {
        let class = ts[3].text.to_lowercase();
        let Some(files) = self.classes.get(&class) else {
            return;
        };
        let file = match files.as_slice() {
            [file] => file,
            _ => {
                let stem = |s: &str| {
                    s.rsplit_once('.')
                        .map_or(String::new(), |(base, _)| base.to_lowercase())
                };
                let mut matching = files
                    .iter()
                    .filter(|f| stem(&f.path) == stem(&form.file_path));
                let Some(file) = matching.next() else { return };
                if matching.next().is_some() {
                    return;
                }
                file
            }
        };
        let Some(target) = self.lookup(&file.path, &class) else {
            return;
        };
        if self.full {
            emit(link(form, target, "USES_TYPE", ts[3], "Pascal form class"));
        }
        for w in ts.windows(3) {
            if w[0].text.to_ascii_lowercase().starts_with("on") && w[1].is("=") && w[2].ident() {
                if let Some(to) = self.method(&file.path, target, &w[2].text.to_lowercase()) {
                    emit(link(form, to, "CALLS", w[0], "Pascal form event handler"));
                }
            }
        }
    }

    pub(crate) fn scan(&self, f: &File, emit: &mut dyn FnMut(Relation)) {
        // Rebuild lexical context from the immutable source even when the
        // provider restored the file's symbols from an overlay.
        let text = String::from_utf8_lossy(&f.content);
        // Delphi and TP interpret a bare function name on the RHS as
        // recursion. Keep the Free Pascal default for unmarked shared files.
        let mut delphi_hint = f.path.rsplit_once('.').is_some_and(|(stem, ext)| {
            ext.eq_ignore_ascii_case("dpr")
                || ext.eq_ignore_ascii_case("dpk")
                || (ext.eq_ignore_ascii_case("pas") && self.delphi_forms.contains(&form_key(stem)))
        });
        let mut explicit = None;
        let ts: Vec<_> = tokens_with_mode(&text, |hint| match hint {
            ModeHint::GuardedDelphi => delphi_hint = true,
            ModeHint::Active(mode) => match mode.to_ascii_lowercase().as_str() {
                "delphi" | "delphiunicode" | "tp" => explicit = Some(true),
                "fpc" | "objfpc" => explicit = Some(false),
                _ => {}
            },
        })
        .collect();
        let bare_calls = explicit.unwrap_or(delphi_hint);
        if let Some(form) = f
            .symbols
            .first()
            .filter(|s| s.kind == "form" && ts.len() >= 4)
        {
            return self.form(form, &ts, emit);
        }
        let boundary = implementation_start(&ts);
        let mut imports = vec![];
        let mut public_count = 0;
        for (site, name) in uses(&ts) {
            let key = name.to_lowercase();
            let unit = self.units.get(&key).copied().flatten();
            let mut r = Relation {
                record_type: "relation",
                kind: "IMPORTS".into(),
                from_id: f.id.clone(),
                reason: "Pascal uses clause".into(),
                provenance: "EXTRACTED".into(),
                evidence: vec![Evidence::new(
                    "import", &f.path, site.line, site.line, &name,
                )],
                ..Default::default()
            };
            if let Some(unit) = unit {
                r.to_id = unit.id.clone();
                r.confidence = 1.;
                r.relation_scope = "module".into();
                r.resolution = "import_resolved".into();
                r.target_kind = "file".into();
                imports.push((key, unit));
                if ts.get(boundary).is_none_or(|t| site.offset < t.offset) {
                    public_count = imports.len();
                }
            } else {
                r.to_id = format!("external:import:{name}");
                r.confidence = 0.8;
                r.relation_scope = "external".into();
                r.resolution = "name_only".into();
                r.target_kind = "external".into();
            }
            emit(r);
        }
        let find = |name: &str| self.visible(&f.path, &imports, name, None);
        // A class field belongs only to that class. Parameter and local
        // declarations shadow fields and file globals in their own routine.
        let mut local_types = HashSet::new();
        let mut globals = HashMap::new();
        let mut bodies = vec![];
        let mut root = None;
        // Nested routine bodies precede their parent's begin. Keep the span
        // of direct child declarations so each invocation is visited once.
        let mut children = HashMap::<&str, Vec<(usize, usize)>>::new();
        let mut last = 0;
        for s in &f.symbols {
            let start = ts.partition_point(|t| t.offset < s.source_start_byte);
            let end = ts.partition_point(|t| t.offset < s.source_end_byte);
            if start >= end || end > ts.len() {
                continue;
            }
            let block = &ts[start..end];
            if !s.container_id.is_empty() {
                children
                    .entry(&s.container_id)
                    .or_default()
                    .push((start, end));
            }
            match s.kind.as_str() {
                "unit" | "program" | "library" | "package" => {
                    root = Some(s);
                    continue;
                }
                "class" | "interface" | "record" => {
                    local_types.insert(s.qualified_name.to_lowercase());
                    if let Some(mut j) = base_start(block).filter(|_| self.full) {
                        let interface = (start < boundary).then_some(public_count);
                        while j < block.len() && block[j].ident() {
                            let site = block[j];
                            let name =
                                self.base_name(s, declared_name(block, &mut j).to_lowercase());
                            if let Some(to) = self
                                .visible(&f.path, &imports, &name, interface)
                                .filter(|to| matches!(to.kind.as_str(), "class" | "interface"))
                            {
                                if s.kind == "class" && to.kind == "interface" {
                                    emit(link(s, to, "IMPLEMENTS", site, "Pascal class interface"));
                                } else {
                                    for kind in ["EXTENDS", "INHERITS"] {
                                        emit(link(s, to, kind, site, "Pascal base type"));
                                    }
                                }
                            }
                            if !block.get(j).is_some_and(|t| t.is(",")) {
                                break;
                            }
                            j += 1;
                        }
                    }
                }
                "method" | "function" | "procedure" if !s.bodyless => bodies.push((s, start, end)),
                _ => {}
            }
            if start > last {
                globals.extend(bindings(&ts[last..start]));
            }
            last = last.max(end);
        }
        if let Some(root) = root {
            bodies.push((root, last, ts.len()));
        }
        // Bodies are in source order. Keep outer bindings visible until
        // their enclosing routine ends, with the innermost scope first.
        enum Local<'v, 's> {
            Variable(&'v str),
            Declaration(Option<&'s Symbol>),
        }
        struct Scope {
            end: usize,
            name: String,
            vars: HashMap<String, String>,
            result: Option<String>,
        }
        let mut overloads = HashMap::<String, Vec<&Symbol>>::new();
        if crate::next::use_family("Pascal") {
            for s in &f.symbols {
                if matches!(s.kind.as_str(), "function" | "procedure")
                    && !s.qualified_name.contains('.')
                {
                    let key = s.qualified_name.to_lowercase();
                    if matches!(self.names[f.path.as_str()].get(&key), Some(None)) {
                        overloads.entry(key).or_default().push(s);
                    }
                }
            }
        }
        let mut scopes = Vec::<Scope>::new();
        for (from, start, end) in bodies {
            while scopes.last().is_some_and(|scope| scope.end <= start) {
                scopes.pop();
            }
            // Only this routine's parameters are in scope. An abbreviated
            // implementation gets them from the reconciled prototype.
            let mut locals = if from.signature.contains('(') {
                parameter_bindings(&ts[start..end])
                    .or_else(|| parameter_bindings(&tokens(&from.signature).collect::<Vec<_>>()))
                    .unwrap_or_default()
            } else {
                HashMap::new()
            };
            let mut body_start = start;
            for &(first, last) in children.get(from.id.as_str()).into_iter().flatten() {
                // Local variable declarations can also occur between a
                // local type and the first nested routine.
                if first > body_start && last < end {
                    locals.extend(bindings(&ts[body_start..first]));
                    body_start = last;
                }
            }
            let block = &ts[body_start..end];
            let Some(begin) = block
                .iter()
                .position(|t| t.is("begin") || t.is("initialization"))
            else {
                continue;
            };
            locals.extend(bindings(&block[..begin]));
            scopes.push(Scope {
                end,
                name: from.qualified_name.to_lowercase(),
                vars: locals,
                result: ts[start]
                    .is("function")
                    .then(|| function_result_type(&from.signature)),
            });
            // Look at each routine's variables and nested declarations together.
            // Even an ambiguous overload hides bindings in outer scopes.
            let local = |name: &str, invoked: bool| {
                scopes.iter().rev().find_map(|scope| {
                    if let Some(ty) = scope.vars.get(name) {
                        return Some(Local::Variable(ty));
                    }
                    if let Some(s) =
                        self.names[f.path.as_str()].get(&format!("{}.{name}", scope.name))
                    {
                        return Some(Local::Declaration(*s));
                    }
                    // Nested procedures capture the result. For a bare read
                    // of the function name, the dialect decides if it is a call.
                    let ty = scope.result.as_deref()?;
                    let own_name = scope.name.rsplit('.').next() == Some(name);
                    if (own_name && !invoked) || (!own_name && name == "result") {
                        return Some(Local::Variable(ty));
                    }
                    None
                })
            };
            let mut owner = scopes.last().map_or("", |scope| scope.name.as_str());
            while !owner.is_empty() && !local_types.contains(owner) {
                owner = owner.rsplit_once('.').map_or("", |p| p.0);
            }
            // Resolve a short nested type relative to the current class
            // before trying unit-level types with the same spelling.
            let class = |ty: &str| {
                let mut parent = owner;
                while !parent.is_empty() && !ty.contains('.') {
                    let qualified = format!("{parent}.{ty}");
                    if local_types.contains(&qualified) {
                        return find(&qualified);
                    }
                    parent = parent.rsplit_once('.').map_or("", |p| p.0);
                }
                find(ty).filter(|s| matches!(s.kind.as_str(), "class" | "interface" | "record"))
            };
            let member = |ty: &str, name: &str| {
                if let Some(target) = class(ty) {
                    self.method(&f.path, target, name)
                } else {
                    find(&format!("{ty}.{name}"))
                }
            };
            let enclosing = self.lookup(&f.path, owner);
            let base = enclosing.and_then(|class| self.bases.get(class.id.as_str()));
            let qualifier = |hit| {
                Receiver::Declared(match hit {
                    Member::Qualifier(ty) => ty,
                    _ => None,
                })
            };
            let receiver_class = |receiver: Receiver<'a>| match receiver {
                Receiver::Named(name) => class(&name),
                Receiver::Declared(ty) => ty,
            };
            let receiver = |path: &str, scopes: &[(usize, Option<&'a Symbol>)]| {
                let mut parts = path.split_terminator('.');
                let name = parts.next()?;
                let mut ty = if name == "self" {
                    Receiver::Declared(enclosing)
                } else if let Some(hit) = self.with_member(&f.path, scopes, name) {
                    qualifier(hit)
                } else if let Some(binding) = local(name, false) {
                    match binding {
                        Local::Variable(ty) => Receiver::Named(ty.to_owned()),
                        Local::Declaration(s) => Receiver::Declared(s.filter(|s| {
                            matches!(s.kind.as_str(), "class" | "interface" | "record")
                        })),
                    }
                } else {
                    enclosing
                        .and_then(|s| self.member(&f.path, s, name))
                        .map(qualifier)
                        .or_else(|| globals.get(name).cloned().map(Receiver::Named))
                        .or_else(|| {
                            let ty = class(name);
                            if ty.is_some_and(|s| s.file_path == f.path)
                                || self.names[f.path.as_str()].contains_key(name)
                            {
                                return Some(Receiver::Declared(ty));
                            }
                            if let Some((rest, var)) = self.imported_receiver(&imports, path) {
                                parts = rest.split_terminator('.');
                                return Some(Receiver::Declared(if ty.is_none() {
                                    var
                                } else {
                                    None
                                }));
                            }
                            ty.map(|s| Receiver::Declared(Some(s)))
                        })?
                };
                // Once bound, every remaining segment must belong to the
                // previous type. Never restart a missing path in caller scope.
                for part in parts {
                    let Some(hit) = receiver_class(ty).and_then(|s| self.member(&f.path, s, part))
                    else {
                        return Some(Receiver::Declared(None));
                    };
                    ty = qualifier(hit);
                }
                Some(ty)
            };
            let resolve = |ty: &Receiver<'a>, name: &str| match ty {
                Receiver::Named(ty) => member(ty, name),
                Receiver::Declared(ty) => ty.and_then(|class| self.method(&f.path, class, name)),
            };
            let mut withs = Vec::new();
            let mut limits = None;
            let mut pending_with = None;
            let mut i = begin + 1;
            while i < block.len() {
                while withs.last().is_some_and(|(end, _)| *end <= i) {
                    withs.pop();
                }
                let site = block[i];
                if site.is("with") {
                    // Resolve the receiver expressions in the enclosing scope.
                    // Their own bindings become visible only after DO.
                    pending_with = with_receivers(block, i + 1);
                    i += 1;
                    continue;
                }
                if site.is("do") {
                    if let Some((body, receivers)) = pending_with.take() {
                        i = body;
                        let limit = limits.get_or_insert_with(|| statement_ends(block))[i];
                        for expr in receivers {
                            let mut j = 0;
                            let raw = dotted(expr, &mut j).to_lowercase();
                            let ty = if let Some(cast) = expr.iter().rposition(|t| t.is("as")) {
                                let mut first = cast + 1;
                                let ty = declared_name(expr, &mut first).to_lowercase();
                                (first == expr.len() && !ty.is_empty())
                                    .then_some(Receiver::Named(ty))
                            } else if j < expr.len() {
                                // A typecast can look like a function invocation.
                                // All other computed receivers shadow conservatively.
                                (expr[j].is("(")
                                    && balanced(expr, j, "(", ")") == Some(expr.len() - 1)
                                    && find(&raw).is_some_and(|s| {
                                        matches!(s.kind.as_str(), "class" | "record" | "interface")
                                    }))
                                .then_some(Receiver::Named(raw))
                            } else {
                                receiver(&raw, &withs)
                            };
                            let target = ty.and_then(receiver_class);
                            // A nested receiver of the same type contributes
                            // exactly the same members as the active scope.
                            // Do not spend the lookup budget on duplicates.
                            if !withs.last().is_some_and(|(end, previous)| {
                                *end >= limit && previous.map(|s| &s.id) == target.map(|s| &s.id)
                            }) {
                                withs.push((limit, target));
                            }
                        }
                        continue;
                    }
                }
                let address = block[i - 1].is("@");
                let keyword = |token: Token<'_>| {
                    [
                        "begin", "end", "repeat", "until", "if", "then", "else", "try", "finally",
                        "except", "case", "do",
                    ]
                    .iter()
                    .any(|word| token.is(word))
                };
                if !site.ident() || keyword(site) {
                    i += 1;
                    continue;
                }
                // Pascal allows parameterless invocation without parentheses.
                // Taking an address or assigning to the name is not a call.
                let inherited = site.is("inherited");
                if inherited {
                    i += 1;
                }
                // The last statement before end, else or another delimiter
                // needs no semicolon. Leave that keyword for the next iteration.
                let name = if inherited && !block.get(i).is_some_and(|t| t.ident() && !keyword(*t))
                {
                    from.name.to_lowercase()
                } else {
                    dotted(block, &mut i).to_lowercase()
                };
                let next = block.get(i).copied().unwrap_or_default();
                let invoked = next.is("(") || bare_calls;
                if address
                    || next.is(":=")
                    || next.is(":")
                    || (pending_with.is_some()
                        && !next.is("(")
                        && matches!(local(&name, invoked), Some(Local::Variable(_))))
                {
                    continue;
                }
                let to = if inherited {
                    // An unresolved ancestor must never fall through to the
                    // overriding method and create a false recursive call.
                    base.and_then(|base| self.method(&f.path, base, &name))
                } else if let Some((object, method)) = name.rsplit_once('.') {
                    if let Some(ty) = receiver(object, &withs) {
                        resolve(&ty, method)
                    } else {
                        member(object, method)
                    }
                } else if let Some(hit) = self.with_member(&f.path, &withs, &name) {
                    match hit {
                        Member::Method(s) => Some(s),
                        _ => None,
                    }
                } else if let Some(binding) = local(&name, invoked) {
                    match binding {
                        Local::Variable(_) => None,
                        Local::Declaration(s) => s,
                    }
                } else {
                    // All active routines were checked above. Continue
                    // with the enclosing class and its containing types.
                    let mut current = scopes[0].name.as_str();
                    loop {
                        let Some((parent, _)) = current.rsplit_once('.') else {
                            // Nested routines and methods take precedence over
                            // outer bindings. A field or property read must
                            // not fall through to a same-named unit function.
                            if let Some(hit) =
                                enclosing.and_then(|s| self.member(&f.path, s, &name))
                            {
                                break match hit {
                                    Member::Method(method) => Some(method),
                                    _ => None,
                                };
                            }
                            if globals.contains_key(&name) {
                                break None;
                            }
                            if next.is("(") && withs.is_empty() && scopes.len() == 1 {
                                if let Some(choices) = overloads.get(&name).filter(|c| c.len() > 1)
                                {
                                    break exact_routine(choices, &block[i..], &scopes[0].vars);
                                }
                            }
                            break find(&name);
                        };
                        current = parent;
                        if let Some(child) =
                            self.names[f.path.as_str()].get(&format!("{current}.{name}"))
                        {
                            break *child;
                        }
                    }
                };
                if let Some(to) =
                    to.filter(|s| matches!(s.kind.as_str(), "method" | "procedure" | "function"))
                {
                    emit(link(from, to, "CALLS", site, "Pascal routine invocation"));
                }
            }
        }
    }
}

// Split only top-level WITH receivers, retaining unknown expressions so
// indexed or computed receivers cannot fall through to the enclosing class.
fn with_receivers<'t, 's>(
    ts: &'t [Token<'s>],
    mut start: usize,
) -> Option<(usize, Vec<&'t [Token<'s>]>)> {
    let mut receivers = Vec::new();
    let mut depth = 0;
    for (i, t) in ts.iter().enumerate().skip(start) {
        if t.is(";") || t.is("end") || t.is("with") {
            return None;
        }
        if t.is("(") || t.is("[") {
            depth += 1;
        }
        if t.is(")") || t.is("]") {
            depth -= 1;
        }
        if depth == 0 && (t.is(",") || t.is("do")) {
            receivers.push(&ts[start..i]);
            if t.is("do") {
                return Some((i + 1, receivers));
            }
            start = i + 1;
        }
    }
    None
}

// Compute every possible WITH body limit in one reverse pass. A statement
// shares the boundary of its suffix unless it opens a block or owns an ELSE.
// Each END/UNTIL is pushed once and consumed at most once, even on broken input.
fn statement_ends(ts: &[Token]) -> Vec<usize> {
    let mut limits = vec![ts.len(); ts.len() + 1];
    let mut closes = Vec::new();
    for i in (0..ts.len()).rev() {
        let t = ts[i];
        let next = limits[i + 1];
        limits[i] = if t.is("end") || t.is("until") {
            closes.push(i);
            i
        } else if t.is(";") || t.is("else") || t.is("except") || t.is("finally") {
            i
        } else if t.is("begin") || t.is("case") || t.is("try") || t.is("asm") {
            // Discard unmatched UNTILs inside this block.
            while closes.last().is_some_and(|&j| ts[j].is("until")) {
                closes.pop();
            }
            closes.pop().map_or(ts.len(), |j| limits[j + 1])
        } else if t.is("repeat") {
            // Include the condition, but do not consume an enclosing END
            // when an unterminated repeat is missing its UNTIL.
            match closes.last().copied() {
                Some(j) if ts[j].is("until") => {
                    closes.pop();
                    limits[j + 1]
                }
                boundary => boundary.unwrap_or(ts.len()),
            }
        } else if t.is("if") && ts.get(next).is_some_and(|v| v.is("else")) {
            limits[next + 1]
        } else {
            next
        };
    }
    limits
}

fn base_start(ts: &[Token]) -> Option<usize> {
    let mut at = ts.iter().position(|t| t.is("="))? + 1;
    if ts.get(at)?.is("packed") {
        at += 1;
    }
    let kind = ts.get(at)?;
    if !kind.is("class") && !kind.is("interface") {
        return None;
    }
    let open = type_prefix_end(ts, at) + 1;
    ts.get(open)?.is("(").then_some(open + 1)
}

fn implementation_start(ts: &[Token]) -> usize {
    ts.iter()
        .position(|t| t.is("implementation"))
        .unwrap_or(ts.len())
}

fn uses<'s>(ts: &[Token<'s>]) -> Vec<(Token<'s>, String)> {
    let mut names = Vec::new();
    for (i, t) in ts.iter().enumerate().filter(|(_, t)| t.is("uses")) {
        let mut j = i + 1;
        while j < ts.len() && ts[j].ident() {
            let name = dotted(ts, &mut j);
            names.push((*t, name));
            if ts.get(j).is_some_and(|t| t.is("in")) {
                j += 2;
            }
            if !ts.get(j).is_some_and(|t| t.is(",")) {
                break;
            }
            j += 1;
        }
    }
    names
}

// Use the reconciled signature for abbreviated implementations. An unknown
// return type still binds a result variable and blocks outer names.
fn function_result_type(signature: &str) -> String {
    let ts: Vec<_> = tokens(signature).collect();
    let mut i = 1;
    declared_name(&ts, &mut i);
    if ts.get(i).is_some_and(|t| t.is("(")) {
        let Some(end) = balanced(&ts, i, "(", ")") else {
            return String::new();
        };
        i = end + 1;
    }
    if ts.get(i).is_some_and(|t| t.is(":")) {
        declared_name(&ts, &mut (i + 1)).to_lowercase()
    } else {
        String::new()
    }
}

fn parameter_bindings(ts: &[Token]) -> Option<HashMap<String, String>> {
    let open = ts
        .iter()
        .take_while(|t| !t.is(";"))
        .position(|t| t.is("("))?;
    let close = balanced(ts, open, "(", ")")?;
    Some(bindings(&ts[open + 1..close]))
}

fn member_bindings(block: &[Token]) -> HashMap<String, String> {
    // Generic constraints before '=' are not members.
    let start = block.iter().position(|t| t.is("=")).map_or(0, |i| i + 1);
    bindings(&block[start..])
}

fn bindings(ts: &[Token]) -> HashMap<String, String> {
    declaration_bindings(ts, false)
}

fn declaration_bindings(ts: &[Token], exports: bool) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    let mut in_var_section = false;
    let mut constants = false;
    let mut i = 0;
    while i + 1 < ts.len() {
        let t = ts[i];
        if nested_type(ts, i) {
            i = block_end(ts, i).map_or(ts.len(), |end| end + 1);
            continue;
        }
        // Untyped constants still hide outer routine names. A const
        // parameter uses the normal colon-based binding below.
        if t.is("const") || t.is("resourcestring") {
            constants = true;
            in_var_section = false;
        } else if t.is("type") || t.is("var") || t.is("threadvar") || t.is("label") {
            constants = false;
            in_var_section = t.is("var") || t.is("threadvar");
        } else if !exports
            && constants
            && t.ident()
            && ts[i + 1].is("=")
            && i > 0
            && (ts[i - 1].is("const") || ts[i - 1].is("resourcestring") || ts[i - 1].is(";"))
        {
            vars.insert(t.text.to_lowercase(), String::new());
        }
        // Method headers, procedural types and indexer parameters declare
        // names in their own scope, never in the surrounding declaration list.
        if t.is("procedure") || t.is("function") || t.is("constructor") || t.is("destructor") {
            i = header_end(ts, i).map_or(ts.len(), |end| end + 1);
            continue;
        }
        if t.is("[") {
            i = balanced(ts, i, "[", "]").map_or(ts.len(), |end| end + 1);
            continue;
        }
        // Only unit VAR and THREADVAR sections introduce exported variables.
        // In particular generic constraints and typed constants are not variables.
        if (!exports || in_var_section) && i > 0 && t.is(":") && ts[i + 1].ident() {
            let ty = dotted(ts, &mut (i + 1)).to_lowercase();
            let mut j = i - 1;
            while ts[j].ident() {
                let name = ts[j].text.to_lowercase();
                if exports {
                    // A duplicate exported declaration has no unique target.
                    vars.entry(name)
                        .and_modify(String::clear)
                        .or_insert_with(|| ty.clone());
                } else {
                    vars.insert(name, ty.clone());
                }
                if j < 2 || !ts[j - 1].is(",") {
                    break;
                }
                j -= 2;
            }
        }
        i += 1;
    }
    vars
}

// Same-unit routine names are otherwise opaque when overloaded. Keep the
// candidates local to this scan, indexed by declared parameter types in order.
// Defaults, generic signatures and procedural parameters can change the set
// of applicable overloads, so decline the entire group if any is present.
fn formal_types(signature: &str) -> Option<Vec<String>> {
    let ts: Vec<_> = tokens(signature).collect();
    let [routine, name, open, ..] = ts.as_slice() else {
        return None;
    };
    if !(routine.is("function") || routine.is("procedure")) || !name.ident() || !open.is("(") {
        return None;
    }
    let end = balanced(&ts, 2, "(", ")")?;
    let mut params = Vec::new();
    for group in ts[3..end].split(|t| t.is(";")) {
        let group = match group {
            [mode, rest @ ..] if mode.is("const") || mode.is("var") || mode.is("out") => rest,
            _ => group,
        };
        let colon = group.iter().position(|t| t.is(":"))?;
        let ty = match &group[colon + 1..] {
            [name] if name.ident() => name.text.to_lowercase(),
            // Open array overloads must not match a scalar or a pointer.
            [array, of, name] if array.is("array") && of.is("of") && name.ident() => {
                format!("array of {}", name.text.to_lowercase())
            }
            _ => return None,
        };
        for name in group[..colon].split(|t| t.is(",")) {
            if !matches!(name, [name] if name.ident()) {
                return None;
            }
            params.push(ty.clone());
        }
    }
    Some(params)
}

fn exact_routine<'a>(
    choices: &[&'a Symbol],
    call: &[Token],
    vars: &HashMap<String, String>,
) -> Option<&'a Symbol> {
    if !call.first()?.is("(") {
        return None;
    }
    let end = balanced(call, 0, "(", ")")?;
    let mut actual = Vec::new();
    for arg in call[1..end].split(|t| t.is(",")) {
        let [name] = arg else { return None };
        let ty = vars.get(&name.text.to_lowercase())?;
        if ty.is_empty() || ty == "array" {
            return None;
        }
        actual.push(ty.as_str());
    }
    let mut hit = None;
    for choice in choices {
        if formal_types(&choice.signature)? == actual && hit.replace(*choice).is_some() {
            return None;
        }
    }
    hit
}

#[test]
fn pascal_overloads_require_one_exact_typed_argument_list() {
    let make = |signature: &str| Symbol {
        signature: signature.to_owned().into(),
        ..Default::default()
    };
    let single = make("function Mean(const Data: PSingle; N: Integer): Float;");
    let double = make("function Mean(const Data: PDouble; N: Integer): Float;");
    let array = make("function Mean(const Data: array of Double): Float;");
    let defaulted = make("function Mean(Data: PDouble; N: Integer; Scale: Integer = 1): Float;");
    let locals = HashMap::from([
        ("data".into(), "pdouble".into()),
        ("n".into(), "integer".into()),
    ]);
    let invoke = |src: &str, candidates: &[&Symbol]| {
        exact_routine(candidates, &tokens(src).collect::<Vec<_>>(), &locals)
            .map(|s| s.signature.to_string())
    };
    let options = [&single, &double, &array];
    assert_eq!(
        invoke("(daTA, N)", &options).as_deref(),
        Some(double.signature.as_str())
    );
    for src in ["(data)", "(n, data)", "(data, len)", "(data, n + 1)"] {
        assert!(invoke(src, &options).is_none());
    }
    assert!(invoke("(data,n)", &[&double, &double]).is_none());
    assert!(invoke("(data,n)", &[&double, &defaulted]).is_none());
}
