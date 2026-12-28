//! Full-profile C and C++ call and construction resolution. Preserve declaration
//! order in overload sets, and do not allocate a Vec for every global name.
use super::full_calls::variables::{Shadow, Shadows};
use super::type_imports::{cpp, Choice};
use super::{is_type, resolved_call, resolver, scip, Lookup, Reach};
use crate::model::*;
use crate::syntax::namespaces;
use std::collections::{HashMap, HashSet};

enum Bucket<'a> {
    One(&'a Symbol),
    Many(Vec<&'a Symbol>),
}
impl<'a> Bucket<'a> {
    fn push(&mut self, s: &'a Symbol) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, s]),
            Self::Many(v) => v.push(s),
        }
    }
    fn all(&self) -> &[&'a Symbol] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
}

pub(crate) struct Index<'a> {
    cpp: &'a cpp::Files<'a>,
    members: HashMap<&'a str, &'a [Symbol]>,
    by_name: HashMap<&'a str, Bucket<'a>>,
    // Every class by id, and the qualified names of the namespaces.
    classes: HashMap<&'a str, &'a Symbol>,
    namespaces: HashSet<&'a str>,
    file_types: HashMap<&'a str, Vec<&'a Symbol>>,
    // `Inventory::unjudged_bare_calls`.
    unjudged: bool,
    // Each file's source, for the bases a class declares.
    contents: HashMap<&'a str, &'a [u8]>,
    stand_ins: super::type_imports::StandIns<'a>,
}

// Borrow the resolved bases for this file only. The call index can
// release per-file state between scans without copying the hierarchy.
#[derive(Clone, Copy)]
pub(super) struct Resolver<'a> {
    index: &'a Index<'a>,
    supers: &'a HashMap<&'a str, Vec<&'a str>>,
    outlines: &'a super::reach::Types<'a>,
}

// Whether `name` is a parameter of the template whose declaration starts at
// `at`: `T` of `template <class T> class C : public T`. The symbol leaves
// the parameter list out.
fn template_parameter(content: &[u8], at: usize, name: &str) -> bool {
    let head = content[..at.min(content.len())].trim_ascii_end();
    let mut depth = 0usize;
    for (i, byte) in head.iter().enumerate().rev().take(4096) {
        match byte {
            b'>' => depth += 1,
            b'<' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return head[..i].trim_ascii_end().ends_with(b"template")
                && String::from_utf8_lossy(&head[i..])
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == name);
        }
    }
    false
}

pub(crate) fn compatible(lang: &str, to: &Symbol) -> bool {
    match to.language.as_str() {
        "C" => true,
        "C++" => lang == "C++" || to.cpp.as_ref().is_some_and(|c| c.c_linkage),
        "Objective-C" => !matches!(to.kind.as_str(), "class" | "interface" | "method"),
        _ => false,
    }
}

// Ignore template arguments in owner segments while retaining namespace
// boundaries. An inline namespace can be named explicitly or left out.
fn owner_matches(owner: &str, qualified: &str, name: &str) -> bool {
    let Some((head, tail)) = qualified.rsplit_once("::") else {
        return false;
    };
    if tail.trim() != name {
        return false;
    }
    let mut depth = 0;
    let head = head
        .chars()
        .filter(|&ch| match ch {
            '<' => {
                depth += 1;
                false
            }
            '>' => {
                depth -= 1;
                false
            }
            _ => depth == 0,
        })
        .collect::<String>();
    if depth != 0 {
        return false;
    }
    path_matches(owner, &head)
}

pub(super) fn path_matches(owner: &str, head: &str) -> bool {
    let parts = head.split("::").map(str::trim).collect::<Vec<_>>();
    // Dynamic programming handles repeated inline segments without expanding
    // an exponential number of possible qualified names.
    let mut reachable = vec![false; parts.len() + 1];
    reachable[0] = true;
    for segment in owner.split("::") {
        let optional = segment.starts_with('\0');
        let segment = segment.trim_start_matches('\0');
        for i in (0..parts.len()).rev() {
            reachable[i + 1] = optional && reachable[i + 1] || reachable[i] && parts[i] == segment;
        }
        reachable[0] &= optional;
    }
    reachable[parts.len()]
}

pub(super) fn definition<'a>(decl: &Symbol, candidates: &[&'a Symbol]) -> Option<&'a Symbol> {
    if !decl.bodyless || decl.language != "C++" {
        return None;
    }
    let owners = &decl.cpp.as_ref()?.owners;
    let mut matches = candidates.iter().copied().filter(|s| {
        !s.bodyless
            && s.language == "C++"
            && s.cpp.as_ref().is_some_and(|m| {
                !m.definition_name.is_empty()
                    && owners
                        .iter()
                        .any(|o| owner_matches(o, &m.definition_name, &decl.name))
            })
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory, cpp: &'a cpp::Files<'a>) -> Self {
        let mut by_name = HashMap::<_, Bucket<'a>>::new();
        let mut members = HashMap::new();
        let mut classes = HashMap::new();
        let mut namespaces = HashSet::new();
        let mut file_types = HashMap::new();
        let mut contents = HashMap::new();
        for f in &inv.files {
            if !matches!(f.language.as_str(), "C" | "C++" | "Objective-C") {
                continue;
            }
            contents.insert(f.path.as_str(), &f.content[..]);
            for s in &f.symbols {
                // One borrowed slice per aggregate avoids a second global
                // index of every Linux field. Only a typed access looks up
                // an actual field in this file, in last-declaration order.
                if s.kind == "field" && !s.container_id.is_empty() {
                    members
                        .entry(s.container_id.as_str())
                        .or_insert(f.symbols.as_slice());
                }
                if is_type(s) {
                    classes.insert(s.id.as_str(), s);
                    file_types
                        .entry(f.path.as_str())
                        .or_insert_with(Vec::new)
                        .push(s);
                } else if s.kind == "namespace" {
                    namespaces.insert(s.qualified_name.as_str());
                }
                if matches!(s.kind.as_str(), "function" | "method") || is_type(s) {
                    by_name
                        .entry(s.name.as_str())
                        .and_modify(|b| b.push(s))
                        .or_insert(Bucket::One(s));
                }
            }
        }
        Self {
            by_name,
            members,
            cpp,
            classes,
            namespaces,
            file_types,
            unjudged: inv.unjudged_bare_calls,
            contents,
            stand_ins: super::type_imports::StandIns::new(&inv.files),
        }
    }

    /// A class by its id, in any indexed file.
    fn class(&self, id: &str) -> Option<&'a Symbol> {
        self.classes.get(id).copied()
    }

    /// Whether `qualifier` (`a::b`) names a namespace of the repository.
    fn namespace(&self, qualifier: &str) -> bool {
        self.namespaces
            .contains(qualifier.replace("::", ".").as_str())
    }

    pub(super) fn resolver<'s>(
        &'s self,
        calls: &'s super::full_calls::Index<'_>,
        outlines: &'s super::reach::Types<'s>,
    ) -> Resolver<'s> {
        Resolver {
            index: self,
            supers: &calls.supers,
            outlines,
        }
    }

    // An out-of-line definition is a function symbol. Recover its class
    // from the matching declaration, never from a short class name.
    fn class_owner<'s>(&'s self, from: &'s Symbol) -> Option<&'s str> {
        if from.kind == "method" {
            return Some(&from.container_id);
        }
        if from.cpp.as_ref()?.definition_name.is_empty() {
            return None;
        }
        let mut owners = self
            .by_name
            .get(from.name.as_str())?
            .all()
            .iter()
            .filter(|s| s.kind == "method" && definition(s, &[from]).is_some())
            .map(|s| s.container_id.as_str());
        let owner = owners.next()?;
        owners.all(|other| other == owner).then_some(owner)
    }
}

impl<'a> Resolver<'a> {
    // Stop on the first declaring class on each inheritance path. Two
    // different declaring bases hide the namespace name but are ambiguous.
    fn member(
        &self,
        from: &Symbol,
        candidates: impl Iterator<Item = &'a Symbol> + Clone,
    ) -> Option<Choice<'a>> {
        let owner = self.index.class_owner(from)?;
        let methods = candidates.clone().filter(|s| s.kind == "method");
        methods.clone().next()?;
        let declared = |id: &str| {
            let method = methods.clone().find(|s| s.container_id == id)?;
            // A constructor does not hide its class name.
            (!candidates.clone().any(|s| is_type(s) && s.id == id)).then_some(method)
        };
        if let Some(local) = declared(owner) {
            return Some(Choice::Bound(local));
        }
        let mut pending = self.supers.get(owner)?.clone();
        let mut seen = HashSet::new();
        let mut found = None;
        while let Some(base) = pending.pop() {
            if !seen.insert(base) {
                continue;
            }
            if let Some(method) = declared(base) {
                if found.is_some() {
                    return Some(Choice::Blocked);
                }
                found = Some(Choice::Bound(method));
            } else if let Some(parents) = self.supers.get(base) {
                pending.extend(parents);
            }
        }
        found
    }

    fn resolve(
        &self,
        from: &Symbol,
        name: &str,
        allow_methods: bool,
        calls: &[&namespaces::Call],
        emit: &mut dyn FnMut(Relation, Option<usize>),
    ) {
        let Some(bucket) = self.index.by_name.get(name) else {
            return;
        };
        let all = bucket.all();
        let candidates = all.iter().copied().filter(|to| {
            from.id != to.id
                && (allow_methods || from.language == "C++" || to.kind != "method")
                && (!to.local
                    || from.file_path == to.file_path
                        && from.start_line <= to.start_line
                        && to.start_line <= from.end_line)
                && compatible(&from.language, to)
        });
        let mut send = |to: &Symbol,
                        confidence,
                        reason: &str,
                        scope: &str,
                        resolution: &str,
                        at: Option<usize>| {
            let mapped = definition(to, all);
            let target = mapped.unwrap_or(to);
            let mut r = resolved_call(from, target, confidence, reason, scope, resolution);
            if mapped.is_some() {
                if resolution == "name_only" {
                    r.reason.push_str("; C++ candidate mapped through member declaration to out-of-line definition");
                } else {
                    r.reason =
                        "C++ call resolved through member declaration to out-of-line definition"
                            .into();
                }
                if from.file_path != target.file_path {
                    r.relation_scope = "module".into();
                }
            }
            if is_type(target) {
                r.kind = "CONSTRUCTS".into();
            }
            emit(r, at);
        };
        // A cached declaration can outlive a failed site reparse. Retain
        // ordinary call resolution and the recorded timeout in that case.
        if let Some((file, sites)) = self
            .index
            .cpp
            .get(&from.file_path)
            .and_then(|file| Some((file, namespaces::sites(file)?)))
        {
            let free = candidates.clone().filter(|s| s.kind != "method");
            let qualified_free = free.clone().any(|s| s.qualified_name.contains('.'));
            // Class lookup takes precedence over a namespace candidate. In a
            // plain translation unit keep the same-file lookup below, including
            // its ambiguity evidence and out-of-line declaration mapping.
            let namespace_lookup = qualified_free || self.index.cpp.has_namespace_lookup(file);
            let mut constrained = false;
            for call in calls {
                if name == from.name && !call.path.contains('.') {
                    continue;
                }
                // A direct static call on a global class, including its
                // out-of-line definition, keeps the existing resolution.
                if sites.using.is_empty()
                    && self.index.cpp.imports(file).is_empty()
                    && call.path.matches('.').count() == 1
                    && candidates
                        .clone()
                        .any(|s| s.kind == "method" && s.qualified_name == call.path)
                    && candidates.clone().all(|s| {
                        s.kind == "method" && s.qualified_name == call.path
                            || s.cpp
                                .as_ref()
                                .is_some_and(|m| m.definition_name.replace("::", ".") == call.path)
                    })
                {
                    continue;
                }
                let qualified = call.path.contains('.');
                let member = if namespace_lookup
                    && !qualified
                    && !call.construction
                    && !sites.using.iter().any(|u| {
                        matches!(u.kind, namespaces::UsingKind::Declaration)
                            && u.block_start.is_some()
                            && u.span.contains(&call.at)
                            && u.path.rsplit('.').next() == Some(name)
                    }) {
                    self.member(from, candidates.clone())
                } else {
                    None
                };
                if member.is_none() && !qualified && free.clone().next().is_none() {
                    continue;
                }
                // One representative per overload set lets lookup decide
                // the owner first. Only that owner's overloads are emitted.
                let mut groups = HashSet::new();
                let options = candidates.clone().filter(move |s| {
                    (!call.construction || is_type(s))
                        && (qualified || s.kind != "method")
                        && (!matches!(s.kind.as_str(), "function" | "method")
                            || groups.insert((
                                &s.file_path,
                                &s.qualified_name,
                                &s.kind,
                                s.bodyless,
                            )))
                });
                let choice = member.or_else(|| {
                    cpp::ordinary_lookup(
                        self.index.cpp,
                        file,
                        Some(from),
                        call.at,
                        &call.path,
                        options,
                    )
                });
                match choice {
                    None => {
                        // ADL proves one visible declaration. Do not expand it
                        // into an overload set that can include later members.
                        if let Some(to) = cpp::argument_dependent_lookup(
                            self.index.cpp,
                            file,
                            from,
                            call,
                            self.index.class_owner(from),
                            self.supers,
                            |key| self.index.by_name.get(key).map(Bucket::all),
                        ) {
                            send(
                                to,
                                0.86,
                                "C++ call resolved through argument-dependent lookup",
                                "module",
                                "type_inferred",
                                Some(call.at),
                            );
                        }
                        constrained = true;
                    }
                    Some(Choice::Bound(to)) => {
                        if matches!(to.kind.as_str(), "method" | "function") {
                            let group = candidates.clone().filter(|s| {
                                if !qualified && to.kind == "method" {
                                    return s.kind == "method" && s.container_id == to.container_id;
                                }
                                s.bodyless == to.bodyless
                                    && s.kind == to.kind
                                    && s.qualified_name == to.qualified_name
                                    && s.file_path == to.file_path
                            });
                            if group.clone().nth(1).is_some() {
                                for member in group {
                                    send(
                                        member,
                                        0.62,
                                        if !qualified && to.kind == "method" {
                                            "C++ call matched an overload set in the selected class"
                                        } else {
                                            "C++ call matched an overload set in the selected namespace"
                                        },
                                        "module",
                                        "name_only",
                                        Some(call.at),
                                    );
                                }
                                constrained = true;
                                continue;
                            }
                        }
                        // A unique declared constructor remains a CALLS
                        // target alongside the CONSTRUCTS edge to its type.
                        if is_type(to) {
                            let mut constructors = candidates
                                .clone()
                                .filter(|s| s.kind == "method" && s.container_id == to.id);
                            if let (Some(ctor), None) = (constructors.next(), constructors.next()) {
                                send(
                                    ctor,
                                    0.86,
                                    "C++ constructor resolved through namespace",
                                    "module",
                                    "import_resolved",
                                    Some(call.at),
                                );
                            }
                        }
                        if !qualified && to.kind == "method" {
                            send(
                                to,
                                0.9,
                                "C++ call resolved through the enclosing class or its bases",
                                if to.file_path == from.file_path {
                                    "file"
                                } else {
                                    "module"
                                },
                                "type_inferred",
                                Some(call.at),
                            );
                        } else {
                            send(
                                to,
                                0.86,
                                "C++ call resolved through namespace",
                                "module",
                                "import_resolved",
                                Some(call.at),
                            );
                        }
                        constrained = true;
                    }
                    Some(Choice::Blocked) => constrained = true,
                    Some(Choice::Unconstrained) => {}
                }
            }
            // A prototype has no parsed invocation. Never invent a call
            // to a namespace member from the declaration's spelling.
            if name == from.name || constrained || from.bodyless && sites.named || qualified_free {
                return;
            }
        }
        // A bare C++ call binds to a method only of a class the caller can
        // reach; a member defined out of line has the class of its
        // declaration. A qualified call names its class in its path; C has
        // no methods to reach and is not judged, nor are the names of the
        // flow pass (`allow_methods`).
        let reach = std::cell::OnceCell::new();
        let reaches = |s: &Symbol| {
            // Only a bare call is judged: a call with a path at any of its
            // sites names its class.
            if allow_methods
                || self.index.unjudged
                || calls.iter().any(|call| call.path.contains('.'))
            {
                return true;
            }
            // A friend defined in a class is no member of it: only its
            // arguments bring it into a bare call's reach.
            let before = self.index.contents.get(s.file_path.as_str());
            let before = before.and_then(|c| c.get(..s.source_start_byte));
            if before.is_some_and(|b| b.trim_ascii_end().ends_with(b"friend")) {
                return true;
            }
            let reach = reach.get_or_init(|| {
                let Some(place) = self.outlines.place(from) else {
                    return Reach::unjudged();
                };
                // The class of a member defined out of line, where the
                // repository declares it.
                let owner = self.index.class_owner(from);
                let qualifier = from
                    .cpp
                    .as_ref()
                    .and_then(|m| m.definition_name.rsplit_once("::"));
                if owner.is_none() && qualifier.is_some_and(|(q, _)| !self.index.namespace(q)) {
                    return Reach::unjudged();
                }
                Reach::new(
                    &from.language,
                    Some(from),
                    owner.unwrap_or(""),
                    vec![],
                    Some(self.supers),
                    &Lookup {
                        find: &|id| self.index.class(id),
                        enclosing: &place.types,
                        extended: &[],
                        companions: &|_| vec![],
                        types: &|_| vec![],
                        path: &|_| None,
                        parts: &|_| &[],
                        expanded: &Default::default(),
                        conformances: &|_| &[],
                        declared: &|s| self.outlines.bases(s, &|_, _| false),
                        named: &|_, name| {
                            let all = self.index.by_name.get(name).map(Bucket::all);
                            let types = all.into_iter().flatten().copied();
                            types
                                .filter(|s| is_type(s) && s.language != "Objective-C")
                                .collect()
                        },
                        alias: &|s, name| {
                            self.index.stand_ins.contains(&s.language, name)
                                || self
                                    .index
                                    .contents
                                    .get(s.file_path.as_str())
                                    .is_some_and(|c| {
                                        // The template of the class or of one around it.
                                        let all = self.index.file_types.get(s.file_path.as_str());
                                        all.into_iter().flatten().any(|t| {
                                            t.source_start_byte <= s.source_start_byte
                                                && s.source_end_byte <= t.source_end_byte
                                                && template_parameter(c, t.source_start_byte, name)
                                        })
                                    })
                        },
                    },
                )
            });
            match s.cpp.as_ref().filter(|m| !m.definition_name.is_empty()) {
                // A member defined out of line has the class of its one
                // declaration; a function of a known namespace is no member.
                Some(m) if s.kind != "method" => match self.index.class_owner(s) {
                    Some(owner) => reach.reaches_class(owner),
                    None => m
                        .definition_name
                        .rsplit_once("::")
                        .is_some_and(|(qualifier, _)| self.index.namespace(qualifier)),
                },
                _ => reach.reaches(s, None),
            }
        };
        let mut best: Option<&Symbol> = None;
        let mut n = 0;
        for to in candidates.clone().filter(|s| s.file_path == from.file_path) {
            n += 1;
            if best.is_none_or(|b| {
                b.start_line.abs_diff(from.start_line) > to.start_line.abs_diff(from.start_line)
            }) {
                best = Some(to);
            }
        }
        if let Some(to) = best {
            // An unreachable namesake still counts; it only gets no edge.
            if !reaches(to) {
                return;
            }
            if n == 1 {
                send(
                    to,
                    0.92,
                    "direct call expression resolved to same-file symbol",
                    "file",
                    "exact",
                    None,
                );
            } else {
                send(to,0.62,&format!("ambiguous same-file call: nearest candidate among {n} same-name declarations"),"file","name_only",None);
            }
            return;
        }
        let mut remaining = candidates.clone();
        let Some(first) = remaining.next() else {
            return;
        };
        let mut multiple = false;
        for to in remaining {
            if to.file_path != first.file_path || to.language != first.language {
                return;
            }
            multiple = true;
        }
        // A method the caller cannot reach gets no edge, though as a
        // namesake it still makes the name ambiguous.
        if !multiple {
            if !reaches(first) {
                return;
            }
            send(
                first,
                0.68,
                "direct call expression matched globally unique symbol name",
                "workspace",
                "name_only",
                None,
            );
        } else {
            for to in candidates.filter(|s| reaches(s)) {
                send(
                    to,
                    0.62,
                    "direct call expression matched C/C++ overload set in one file",
                    "workspace",
                    "name_only",
                    None,
                );
            }
        }
    }

    pub(crate) fn targets(
        &self,
        from: &Symbol,
        name: &str,
        base: usize,
        offsets: &[usize],
    ) -> Vec<Relation> {
        let mut out = vec![];
        let mut calls = Vec::new();
        if let Some(sites) = self
            .index
            .cpp
            .get(from.file_path.as_str())
            .and_then(|file| namespaces::sites(file))
        {
            for at in offsets.iter().map(|pos| base + pos) {
                calls.extend(
                    sites
                        .calls_in(at..at + 1)
                        .iter()
                        .filter(|call| call.name() == name),
                );
            }
        }
        self.resolve(from, name, true, &calls, &mut |r, _| out.push(r));
        out
    }

    pub(crate) fn scan(
        &self,
        file: &File,
        from: Option<&Symbol>,
        block: &str,
        children: &HashSet<(&str, &str)>,
        emit: &mut dyn FnMut(Relation),
        offset: usize,
        sites: Option<&scip::Sites<'_>>,
    ) {
        let top = from.is_none();
        let file_symbol;
        let from = match from {
            Some(s) => s,
            None => {
                file_symbol = Symbol {
                    id: file.id.clone(),
                    file_path: file.path.as_str().into(),
                    language: file.language.as_str().into(),
                    ..Default::default()
                };
                &file_symbol
            }
        };
        let fields = from.language == "C"
            && matches!(from.kind.as_str(), "function" | "method")
            && !self.index.members.is_empty()
            && (block.contains('.') || block.contains("->"))
            && (!from.container_id.is_empty()
                || block.as_bytes().iter().any(u8::is_ascii_uppercase)
                || block.contains("new"));
        let stripped = fields.then(|| resolver::masked(block));
        // The direct scanner already excludes dot-qualified calls. Give
        // C++ pointer selectors the same treatment so the unqualified
        // fallback cannot emit a second, unrelated method for p->run().
        let cpp =
            (from.language == "C++" && block.contains("->")).then(|| block.replace("->", " ."));
        // The grammar also sees `new T` and `new T{}`, and qualified calls
        // that share the caller's short name. Retain the position of each
        // invocation for lookup, reference ranges and flow evidence.
        let mut parsed = HashMap::<&str, Vec<_>>::new();
        if file.language == "C++" {
            if let Some(facts) = namespaces::sites(file) {
                for call in facts.calls_in(offset..offset + block.len()) {
                    // The file scan masks declaration spans in place. A
                    // masked invocation has already been handled by its owner.
                    if block.as_bytes()[call.at - offset].is_ascii_whitespace() {
                        continue;
                    }
                    parsed.entry(call.name()).or_default().push(call);
                }
            }
        }
        let calls = |name: &str| parsed.get(name).map_or(&[][..], Vec::as_slice);
        let direct = |emit: &mut dyn FnMut(Relation)| {
            let mut tokens = sites.map(|_| scip::Tokens::default());
            let mut names = resolver::scan_names_with_sites(
                stripped.as_deref().or(cpp.as_deref()).unwrap_or(block),
                false,
                false,
                fields,
                None,
                tokens.as_mut(),
            );
            for (&name, invocations) in &parsed {
                // Supplement the ordinary scanner only for namespace
                // lookup. Other bare calls keep their existing exclusions.
                if invocations.iter().any(|call| call.path.contains('.'))
                    || self.index.by_name.get(name).is_some_and(|bucket| {
                        bucket
                            .all()
                            .iter()
                            .any(|s| s.kind != "method" && s.qualified_name.contains('.'))
                    })
                {
                    names.insert(name, false);
                }
            }
            for name in names.into_keys() {
                // A nested #define is a child even though it is not callable.
                // Neither its declaration nor its uses name a workspace function.
                if name == from.name && !calls(name).iter().any(|c| c.path.contains('.'))
                    || !top && children.contains(&(from.id.as_str(), name))
                {
                    if name == from.name && !top {
                        let same_file: Vec<_> = self
                            .index
                            .by_name
                            .get(name)
                            .map_or(&[][..], |bucket| bucket.all())
                            .iter()
                            .copied()
                            .filter(|s| s.file_path == file.path)
                            .collect();
                        let scanned = stripped.as_deref().or(cpp.as_deref()).unwrap_or(block);
                        let shadowed = children.contains(&(from.id.as_str(), name));
                        if let Some(r) = super::recursion(
                            from,
                            &same_file,
                            shadowed,
                            &file.content,
                            &file.symbols,
                            scanned,
                            offset,
                        ) {
                            emit(r);
                        }
                    }
                    continue;
                }
                self.resolve(from, name, false, calls(name), &mut |mut r, at| {
                    if top {
                        r.confidence = r.confidence.min(0.8);
                        r.reason = "top-level call expression resolved to symbol".into();
                        r.evidence.push(Evidence::new(
                            "top_level_call_site",
                            &file.path,
                            0,
                            0,
                            name,
                        ));
                    } else {
                        r.evidence.push(Evidence::symbol("call_site", from, name));
                    }
                    if let (Some(sites), Some(tokens)) = (sites, &tokens) {
                        if let Some(at) = at {
                            sites.record_offsets(&r, name, 0, [at]);
                        } else {
                            sites.record(&r, name, offset, tokens);
                        }
                    }
                    emit(r);
                });
            }
        };
        if !top && matches!(from.kind.as_str(), "function" | "method") {
            super::full_calls::scan_with_async(
                from,
                block,
                offset,
                sites,
                direct,
                |name, _| {
                    let mut out = Vec::new();
                    self.resolve(from, name, false, calls(name), &mut |r, _| out.push(r));
                    out
                },
                emit,
            );
        } else {
            direct(emit);
        }
        if let Some(stripped) = stripped {
            let (types, _) = super::full_calls::variables::field_types(from, &stripped);
            if !types.is_empty() || !from.container_id.is_empty() {
                super::full_calls::Index::field_accesses(
                    from,
                    &stripped,
                    &types,
                    |ty| {
                        self.index
                            .by_name
                            .get(ty)?
                            .all()
                            .iter()
                            .copied()
                            .filter(|s| is_type(s) && compatible("C", s))
                            .min_by_key(|s| super::full_calls::rank(&s.file_path, &from.file_path))
                    },
                    |id, name| {
                        self.index
                            .members
                            .get(id)?
                            .iter()
                            .rev()
                            .find(|f| f.kind == "field" && f.container_id == id && f.name == name)
                    },
                    emit,
                    sites.map(|output| (output, offset)),
                );
            }
        }
    }
}

// C++ default construction, direct initializers and pointer declarations put
// the useful type on the left. The generic assignment scanner sees only the
// right-hand side. Work on already-masked text so comments cannot add types.
// Java fields use the same lexical block boundaries. Java var and
// C++ auto shadow a field even when the initializer has no known type.
pub(super) fn scoped_locals(
    block: &str,
    methods: &mut super::full_calls::variables::Types,
    language: &str,
    scope_all: bool,
) -> Shadows {
    use super::full_calls::variables::Source;
    let mut shadows = Shadows::new();
    let mut scopes = Vec::<Vec<(&str, usize)>>::new();
    let mut cursor = 0;
    let mut declared = HashMap::new();
    let decl = re!(r"(?mx)
        (?: ^ | [;{}] ) \s*
        (?:(?:final|const|constexpr|consteval|static|volatile|mutable|thread_local|inline|extern|register|struct|class|typename|unsigned|signed) \s+)*
        (?:[A-Za-z_]\w* \s* :: \s*)*
        (auto | var | decltype\s*\(\s*auto\s*\) | (?:[A-Za-z_]\w*\s*\.\s*)*[A-Z][A-Za-z_0-9]*)
        (?:\s* <[^<>;{}()]*>)? (?:\s+ (?:const|volatile))?
        (?:\s* [*&]+ \s* | \s+) ([A-Za-z_][A-Za-z_0-9]*) \s*
        (?: ; | \( | \{ | =[^=] )
        | (?P<header> (?: \b(?:for|if|while|switch) | \] ) \s*
          \( (?: [^(){}] | \([^(){}]*\) )* \) \s* (?: mutable \s*)? \{ )
    ");
    let constructor = if language == "Java" {
        re!(r"^\s*=\s*new\s+((?:\w+\s*\.\s*)*[A-Z]\w*)\s*(?:<[^<>;{}()]*>\s*)?\(")
    } else {
        re!(r"^\s*=\s*(?:new\s+)?(?:\w+::)*([A-Z]\w*)\s*[(\{]")
    };
    let header_binding = re!(r"(?x)
        (?: [(,] ) \s* (?:(?:final|const|volatile)\s+)* (?:\w+\s*::\s*)*
        (auto|var|(?:\w+\s*\.\s*)*[A-Z]\w*) (?:\s* <[^<>;{}()]*>)? (?:\s+ (?:const|volatile))?
        (?:\s* [*&]+ \s* | \s+) ([A-Za-z_]\w*) \s*
    ");
    let deduced_type =
        |ty: &str| ty == "auto" || language == "Java" && ty == "var" || ty.starts_with("decltype");
    // Restart at the delimiter so consecutive declarations keep their
    // original offsets in the same masked text used by the call scanner.
    let mut start = 0;
    let mut advance = |end: usize, scopes: &mut Vec<Vec<(&str, usize)>>, shadows: &mut Shadows| {
        for (i, b) in block.as_bytes()[cursor..end].iter().enumerate() {
            match b {
                b'{' => scopes.push(Vec::new()),
                b'}' => {
                    for (name, index) in scopes.pop().unwrap_or_default() {
                        shadows.get_mut(name).unwrap()[index].range.end = cursor + i;
                    }
                }
                _ => {}
            }
        }
        cursor = end;
    };
    while let Some(c) = decl.captures_at(block, start) {
        start = c.get(0).unwrap().end() - 1;
        // Parameters and loop/condition variables belong to the
        // following compound statement rather than the surrounding block.
        if let Some(header) = c.name("header") {
            advance(header.end(), &mut scopes, &mut shadows);
            let lambda = header.as_str().starts_with(']');
            for param in header_binding.captures_iter(header.as_str()) {
                let after = &header.as_str()[param.get(0).unwrap().end()..];
                if !(after.starts_with(':')
                    || after.starts_with('=') && !after.starts_with("==")
                    || lambda && after.starts_with([',', ')']))
                {
                    continue;
                }
                let name = param.get(2).unwrap();
                let ty = &param[1];
                if (language != "Java" && ty.contains('.'))
                    || (!scope_all && !methods.contains_key(name.as_str()))
                {
                    continue;
                }
                let entries = shadows.entry(name.as_str().to_owned()).or_default();
                scopes
                    .last_mut()
                    .unwrap()
                    .push((name.as_str(), entries.len()));
                entries.push(Shadow {
                    range: header.start() + name.start()..block.len(),
                    ty: if deduced_type(ty) {
                        String::new()
                    } else {
                        ty.split_whitespace().collect()
                    },
                    source: Source::Local,
                    rust: None,
                });
            }
            continue;
        }
        let ty = c.get(1).unwrap().as_str();
        let name = c.get(2).unwrap().as_str();
        let keyword = |word: &str| matches!(word, "NULL" | "TRUE" | "FALSE" | "return");
        if keyword(ty) || keyword(name) || (language != "Java" && ty.contains('.')) {
            continue;
        }
        let parameter = matches!(methods.get(name), Some((_, Source::Parameter)));
        if ty == "var" && language != "Java" {
            continue;
        }
        let deduced = deduced_type(ty);
        if scope_all || parameter {
            let id = c.get(2).unwrap();
            let pos = id.start();
            // A declaration wins over the extern even when deduction is
            // unavailable. Only a direct constructor provides a known type.
            let ty = if deduced {
                constructor
                    .captures(&block[id.end()..])
                    .and_then(|c| c.get(1))
                    .map_or("", |m| m.as_str())
            } else {
                ty
            };
            if !parameter {
                // Remove any whole-body constructor guess for this local.
                methods.remove(name);
            }
            advance(pos, &mut scopes, &mut shadows);
            let entries = shadows.entry(name.to_owned()).or_default();
            if let Some(scope) = scopes.last_mut() {
                scope.push((name, entries.len()));
            }
            entries.push(Shadow {
                range: pos..block.len(),
                ty: ty.split_whitespace().collect(),
                source: Source::Local,
                rust: None,
            });
            continue;
        }
        if deduced {
            continue;
        }
        let value = declared.entry(name).or_insert(Some(ty));
        if *value != Some(ty) {
            *value = None;
        }
    }
    if !shadows.is_empty() {
        advance(block.len(), &mut scopes, &mut shadows);
    }
    for (name, ty) in declared {
        if let Some(ty) = ty {
            methods.insert(name.into(), (ty.into(), Source::Local));
        }
    }
    shadows
}
#[cfg(test)]
mod tests {
    use super::super::full_calls::variables::{Source, Types};
    use super::*;
    #[test]
    fn objective_c_calls_into_cpp_require_c_linkage() {
        let file = |language: &str, path: &str, text: &str| File {
            path: path.into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        let mut inv=Inventory {
            key:"local/unit".into(), full:true,
            files:vec![
                file("C++","engine.hpp", "extern \"C\" { inline int width(void) { return 1; } }\ninline int hidden(void) { return 2; }\n"),
                file("Objective-C","use.m", "int render(void) { return width(); }\nint skip(void) { return hidden(); }\n"),
            ],..Default::default()
        };
        crate::populate(&mut inv);
        let mut calls = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push((r.from_id, r.to_id));
            }
        });
        assert_eq!(
            calls,
            [(
                "local/unit:Objective-C:use.m:function:render".to_string(),
                "local/unit:C++:engine.hpp:function:width".to_string()
            )]
        );
    }

    #[test]
    fn nested_macros_shadow_global_functions_and_types_only_in_their_container() {
        for (language, ext) in [("C", "c"), ("C++", "cpp")] {
            let file = |stem: &str, content: &str| File {
                language: language.into(),
                path: format!("{stem}.{ext}"),
                content: content.as_bytes().to_vec(),
                ..Default::default()
            };
            let mut inv = Inventory {
                full: true,
                key: "local/unit".into(),
                files: vec![
                    file("defs", "int INDEX(int i) { return i; }\nstruct Widget { int x; };\n"),
                    file("use", "int inside(int n) {\n#define INDEX(i) ((i) & 7)\n#define Widget(i) (i)\nreturn INDEX(Widget(n));\n#undef Widget\n#undef INDEX\n}\nint outside(int n) { return INDEX(n); }\n"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            let mut targets = Vec::new();
            super::super::resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    assert!(
                        !r.from_id.ends_with(":inside"),
                        "{language} emitted {} to {}",
                        r.kind,
                        r.to_id
                    );
                    if r.from_id.ends_with(":outside") {
                        targets.push(r.to_id);
                    }
                }
            });
            assert_eq!(
                targets,
                [format!("local/unit:{language}:defs.{ext}:function:INDEX")]
            );
        }
    }
    #[test]
    fn typed_c_receivers_keep_read_write_and_address_evidence() {
        let mut inv=Inventory{key:"local/unit".into(),full:true,files:vec![File{language:"C".into(),path:"types.c".into(),content:b"typedef struct { int a; int b; } User;\nint f(User x) { x.a += 1; return x.b; }\nint *p(User x) { return &x.b; }\n".to_vec(),..Default::default()}],..Default::default()};
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "WRITES_FIELD" | "READS_FIELD" | "ACCESSES") {
                edges.push((r.kind, r.confidence, r.evidence[0].detail.clone()));
            }
        });
        assert_eq!(
            edges,
            vec![
                ("WRITES_FIELD".into(), 0.83, "x.a".into()),
                ("READS_FIELD".into(), 0.83, "x.b".into()),
                ("ACCESSES".into(), 0.83, "x.b".into())
            ]
        );
    }
    #[test]
    fn declared_locals_respect_parameters_and_conflicts() {
        let mut methods = Types::new();
        methods.insert("ledger".into(), ("Ledger".into(), Source::Parameter));
        methods.insert("ptr".into(), ("acct".into(), Source::Local));
        scoped_locals("if (x) { Account ledger; } Ledger a; Ledger b(seed); const Ledger c{arg}; acct::Ledger* ptr = new acct::Ledger(); Ledger tmp; Account tmp;", &mut methods, "C++", false);
        for name in ["ledger", "a", "b", "c", "ptr"] {
            assert_eq!(methods[name].0, "Ledger");
        }
        assert!(!methods.contains_key("tmp"));
        assert!(matches!(methods["ledger"].1, Source::Parameter));
    }
}
