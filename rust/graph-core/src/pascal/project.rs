//! Pascal names are visible in their own file and in explicitly used units.
//! Never resolve an unknown receiver by globally matching a method name.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Project<'a> {
    full: bool,
    units: HashMap<String, Option<&'a File>>,
    classes: HashMap<String, Vec<&'a File>>,
    base_fields: HashMap<&'a str, HashMap<String, Option<&'a Symbol>>>,
    bases: HashMap<&'a str, &'a Symbol>,
    names: HashMap<&'a str, HashMap<String, Option<&'a Symbol>>>,
}

// Preserve the defining unit for inherited fields. The caller may have
// its own unrelated type with exactly the same name.
enum Receiver<'a> {
    Named(String),
    Inherited(Option<&'a Symbol>),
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
        if p.full {
            for f in files.clone() {
                p.index_bases(f);
            }
            let parents: HashSet<_> = p.bases.values().map(|s| s.id.as_str()).collect();
            for f in files {
                p.index_base_fields(f, &parents);
            }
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

    // Resolve the parent in the class's own unit. A caller can import a
    // subclass without importing every unit that defines its ancestors.
    fn index_bases(&mut self, f: &'a File) {
        let mut imports = None;
        for class in f
            .symbols
            .iter()
            .filter(|s| s.kind == "class" && s.signature.contains('('))
        {
            let header: Vec<_> = tokens(&class.signature).collect();
            let Some(open) = base_start(&header) else {
                continue;
            };
            let name = self.base_name(
                class,
                declared_name(&header, &mut (open + 2)).to_lowercase(),
            );
            let parent = if let Some(local) = self.names[f.path.as_str()].get(&name) {
                *local
            } else {
                let imports = imports.get_or_insert_with(|| self.unit_imports(f));
                self.visible(&f.path, imports, &name)
            };
            if let Some(base) = parent.filter(|s| s.kind == "class") {
                self.bases.insert(&class.id, base);
            }
        }
    }

    fn index_base_fields(&mut self, f: &'a File, parents: &HashSet<&str>) {
        let mut imports = None;
        for class in f.symbols.iter().filter(|s| parents.contains(s.id.as_str())) {
            let Some(bytes) = f
                .content
                .get(class.source_start_byte..class.source_end_byte)
            else {
                continue;
            };
            let text = String::from_utf8_lossy(bytes);
            let ts: Vec<_> = tokens(&text).collect();
            let mut fields = HashMap::new();
            for (name, ty) in member_bindings(&ts) {
                let ty = self.base_name(class, ty);
                let ty = if let Some(local) = self.names[f.path.as_str()].get(&ty) {
                    *local
                } else {
                    self.visible(
                        &f.path,
                        imports.get_or_insert_with(|| self.unit_imports(f)),
                        &ty,
                    )
                };
                fields.insert(
                    name,
                    ty.filter(|s| matches!(s.kind.as_str(), "class" | "record" | "interface")),
                );
            }
            self.base_fields.insert(&class.id, fields);
        }
    }

    fn unit_imports(&self, f: &'a File) -> Vec<(String, &'a File)> {
        let text = String::from_utf8_lossy(&f.content);
        let ts: Vec<_> = tokens(&text).collect();
        uses(&ts)
            .into_iter()
            .filter_map(|(_, name)| {
                let key = name.to_lowercase();
                let unit = self.units.get(&key).copied().flatten()?;
                Some((key, unit))
            })
            .collect()
    }

    fn inherited_field(&self, mut base: Option<&'a Symbol>, name: &str) -> Option<Receiver<'a>> {
        let mut seen = HashSet::new();
        while let Some(class) = base {
            if !seen.insert(class.id.as_str()) {
                break;
            }
            if let Some(ty) = self.base_fields.get(class.id.as_str())?.get(name) {
                // An unknown field type still hides names in earlier ancestors.
                return Some(Receiver::Inherited(*ty));
            }
            if self.names[class.file_path.as_str()]
                .contains_key(&format!("{}.{name}", class.qualified_name.to_lowercase()))
            {
                break;
            }
            base = self.bases.get(class.id.as_str()).copied();
        }
        None
    }

    fn method(&self, caller: &str, mut class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        let mut seen = HashSet::new();
        loop {
            let key = format!("{}.{name}", class.qualified_name.to_lowercase());
            if let Some(hit) = self.names.get(class.file_path.as_str())?.get(&key) {
                // An ambiguous override still hides the ancestor's method.
                return hit.filter(|s| s.kind == "method" && (s.file_path == caller || !s.local));
            }
            let base = self.bases.get(class.id.as_str())?;
            if !seen.insert(class.id.as_str()) {
                return None;
            }
            class = base;
        }
    }

    fn visible(
        &self,
        path: &str,
        imports: &[(String, &'a File)],
        name: &str,
    ) -> Option<&'a Symbol> {
        if let Some(s) = self.names.get(path)?.get(name) {
            return *s;
        }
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
                if let Some(to) =
                    self.lookup(&file.path, &format!("{class}.{}", w[2].text.to_lowercase()))
                {
                    if to.kind == "method" {
                        emit(link(form, to, "CALLS", w[0], "Pascal form event handler"));
                    }
                }
            }
        }
    }

    pub(crate) fn scan(&self, f: &File, emit: &mut dyn FnMut(Relation)) {
        // Rebuild lexical context from the immutable source even when the
        // provider restored the file's symbols from an overlay.
        let text = String::from_utf8_lossy(&f.content);
        let ts: Vec<_> = tokens(&text).collect();
        if let Some(form) = f
            .symbols
            .first()
            .filter(|s| s.kind == "form" && ts.len() >= 4)
        {
            return self.form(form, &ts, emit);
        }
        let mut imports = vec![];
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
            } else {
                r.to_id = format!("external:import:{name}");
                r.confidence = 0.8;
                r.relation_scope = "external".into();
                r.resolution = "name_only".into();
                r.target_kind = "external".into();
            }
            emit(r);
        }
        let find = |name: &str| self.visible(&f.path, &imports, name);
        let member = |ty: &str, method: &str| {
            if let Some(class) = find(ty).filter(|s| s.kind == "class") {
                self.method(&f.path, class, method)
            } else {
                find(&format!("{ty}.{method}"))
            }
        };
        // A class field belongs only to that class. Parameter and local
        // declarations shadow fields and file globals in their own routine.
        let mut fields = HashMap::new();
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
                    fields.insert(s.qualified_name.to_lowercase(), member_bindings(block));
                    if let Some(open) = base_start(block).filter(|_| self.full) {
                        let mut j = open + 2;
                        while j < block.len() && block[j].ident() {
                            let site = block[j];
                            let name =
                                self.base_name(s, declared_name(block, &mut j).to_lowercase());
                            if let Some(to) = find(&name)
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
        let mut scopes = Vec::<(usize, HashMap<String, String>)>::new();
        for (from, start, end) in bodies {
            while scopes.last().is_some_and(|(limit, _)| *limit <= start) {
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
            scopes.push((end, locals));
            let local = |name: &str| scopes.iter().rev().find_map(|(_, vars)| vars.get(name));
            let scope = from.qualified_name.to_lowercase();
            let mut owner = scope.as_str();
            while !owner.is_empty() && !fields.contains_key(owner) {
                owner = owner.rsplit_once('.').map_or("", |p| p.0);
            }
            // Resolve a short nested type relative to the current class
            // before trying unit-level types with the same spelling.
            let member = |ty: &str, name: &str| {
                let mut parent = owner;
                while !parent.is_empty() && !ty.contains('.') {
                    let qualified = format!("{parent}.{ty}");
                    if fields.contains_key(&qualified) {
                        return member(&qualified, name);
                    }
                    parent = parent.rsplit_once('.').map_or("", |p| p.0);
                }
                member(ty, name)
            };
            let base = self
                .lookup(&f.path, owner)
                .and_then(|class| self.bases.get(class.id.as_str()));
            let field = |name: &str| {
                fields
                    .get(owner)?
                    .get(name)
                    .cloned()
                    .map(Receiver::Named)
                    .or_else(|| self.inherited_field(base.copied(), name))
            };
            let receiver = |name: &str| {
                if let Some(name) = name.strip_prefix("self.") {
                    return field(name);
                }
                local(name)
                    .cloned()
                    .map(Receiver::Named)
                    .or_else(|| field(name))
                    .or_else(|| globals.get(name).cloned().map(Receiver::Named))
            };
            let resolve = |ty: &Receiver<'a>, name: &str| match ty {
                Receiver::Named(ty) => member(ty, name),
                Receiver::Inherited(ty) => ty.and_then(|class| self.method(&f.path, class, name)),
            };
            let mut withs = Vec::<(usize, Option<Receiver>)>::new();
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
                            } else if raw == "self" {
                                Some(Receiver::Named(owner.to_owned()))
                            } else {
                                receiver(&raw)
                            };
                            withs.push((limit, ty));
                        }
                        continue;
                    }
                }
                let address = block[i - 1].is("@");
                if !site.ident()
                    || [
                        "begin", "end", "repeat", "until", "if", "then", "else", "try", "finally",
                        "except", "case", "do",
                    ]
                    .iter()
                    .any(|word| site.is(word))
                {
                    i += 1;
                    continue;
                }
                // Pascal allows parameterless invocation without parentheses.
                // Taking an address or assigning to the name is not a call.
                let inherited = site.is("inherited");
                if inherited {
                    i += 1;
                }
                let mut name = dotted(block, &mut i).to_lowercase();
                if inherited && name.is_empty() {
                    name = from.name.to_lowercase();
                }
                let next = block.get(i).copied().unwrap_or_default();
                if address
                    || next.is(":=")
                    || next.is(":")
                    || (pending_with.is_some() && !next.is("(") && local(&name).is_some())
                {
                    continue;
                }
                let to = if inherited {
                    // An unresolved ancestor must never fall through to the
                    // overriding method and create a false recursive call.
                    base.and_then(|base| self.method(&f.path, base, &name))
                } else if let Some((object, method)) = name.rsplit_once('.') {
                    if object == "self" {
                        member(owner, method)
                    } else if let Some(ty) = receiver(object) {
                        resolve(&ty, method)
                    } else if object.starts_with("self.") {
                        None
                    } else {
                        member(object, method)
                    }
                } else if let Some(target) =
                    withs.iter().rev().enumerate().find_map(|(depth, (_, ty))| {
                        // Bound lookup as well as statement discovery. Beyond the
                        // parser's nesting budget, leave a miss unresolved.
                        if depth >= 64 {
                            return Some(None);
                        }
                        // A known receiver without this member permits lookup in
                        // the next scope. An unknown receiver or field blocks it.
                        let Some(ty) = ty else { return Some(None) };
                        if let Some(target) = resolve(ty, &name) {
                            return Some(Some(target));
                        }
                        let Receiver::Named(ty) = ty else {
                            return Some(None);
                        };
                        if self.names[f.path.as_str()].contains_key(&format!("{ty}.{name}"))
                            || !fields.get(ty).is_some_and(|vars| !vars.contains_key(&name))
                        {
                            return Some(None);
                        }
                        None
                    })
                {
                    target
                } else if local(&name).is_some() {
                    None
                } else {
                    let mut current = scope.as_str();
                    loop {
                        if let Some(child) =
                            self.names[f.path.as_str()].get(&format!("{current}.{name}"))
                        {
                            break *child;
                        }
                        let Some((parent, _)) = current.rsplit_once('.') else {
                            // Nested routines and methods take precedence over
                            // outer bindings. A field or property read must
                            // not fall through to a same-named unit function.
                            if field(&name).is_some() {
                                break None;
                            }
                            if let Some(method) =
                                base.and_then(|base| self.method(&f.path, base, &name))
                            {
                                break Some(method);
                            }
                            if globals.contains_key(&name) {
                                break None;
                            }
                            break find(&name);
                        };
                        current = parent;
                    }
                };
                if let Some(to) =
                    to.filter(|s| matches!(s.kind.as_str(), "method" | "procedure" | "function"))
                {
                    // A bare function name can read its result. Procedures
                    // have no result and can recurse without parentheses.
                    if to.id != from.id
                        || next.is("(")
                        || !ts[start].is("function")
                        || name.contains('.')
                    {
                        emit(link(from, to, "CALLS", site, "Pascal routine invocation"));
                    }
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
    let at = ts.iter().position(|t| t.is("="))? + 1;
    let kind = ts.get(at)?;
    ((kind.is("class") || kind.is("interface")) && ts.get(at + 1)?.is("(")).then_some(at)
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
    let mut vars = HashMap::new();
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
        } else if t.is("type") || t.is("var") || t.is("threadvar") || t.is("label") {
            constants = false;
        } else if constants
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
        if i > 0 && t.is(":") && ts[i + 1].ident() {
            let ty = dotted(ts, &mut (i + 1)).to_lowercase();
            let mut j = i - 1;
            while ts[j].ident() {
                vars.insert(ts[j].text.to_lowercase(), ty.clone());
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
