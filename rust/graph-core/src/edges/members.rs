//! Type and value edges that no callable signature carries. The type of a
//! field relates the type that holds it; an annotation, attribute or
//! decorator relates the declaration it marks; a class literal, a PHP type
//! operator or a C# type argument relates the code that names it; and a read
//! of a constant relates the reader to the constant. Every target resolves
//! the way a signature type does, so a name that is unresolved or ambiguous
//! produces no edge.
use super::signature::{self, likely_type, Generics};
use super::*;

pub(super) fn resolve<'a>(
    inv: &'a Inventory,
    modules: &modules::Modules<'a>,
    all: &ByName<'a>,
    emit: &mut dyn FnMut(Relation),
) -> Vec<Diagnostic> {
    let (constants, mut failures) = constants(inv);
    // Files by path, and each file's base lists read once from its parse
    // tree and shared by every pass; None inside for a parse that ran out
    // of time, reported once.
    let by_path: HashMap<&str, &File> = inv.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let base_lists: std::cell::RefCell<HashMap<&str, Option<Vec<BaseList>>>> = Default::default();
    // Every declared member by (container ID, name), for lookups that stop
    // at the nearest type declaring a name.
    let mut declared: HashMap<(&str, &str), Vec<&Symbol>> = HashMap::new();
    for f in &inv.files {
        for s in f.symbols.iter().filter(|s| !s.container_id.is_empty()) {
            declared
                .entry((s.container_id.as_str(), s.name.as_str()))
                .or_default()
                .push(s);
        }
    }
    // Java annotation types are no target of calls or signatures, so only
    // annotation lookups see them.
    let mut annotated = None;
    for f in &inv.files {
        for s in f.symbols.iter().filter(|s| s.kind == "annotation") {
            annotated
                .get_or_insert_with(|| all.clone())
                .entry(s.name.as_str())
                .or_insert_with(Vec::new)
                .push(s);
        }
    }
    let annotations = annotated.as_ref().unwrap_or(all);
    let mut files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| supported(&f.language))
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    for f in files {
        let mut pass = Pass::new(f, modules, all, annotations, &constants);
        pass.files = Some(&by_path);
        pass.base_lists = Some(&base_lists);
        pass.declared = Some(&declared);
        failures.extend(pass.run(inv.scope_timeout.as_ref(), emit));
    }
    failures
}

fn supported(language: &str) -> bool {
    matches!(
        language,
        "C#" | "C++"
            | "Dart"
            | "Go"
            | "Groovy"
            | "Java"
            | "JavaScript"
            | "Kotlin"
            | "PHP"
            | "Python"
            | "Rust"
            | "Scala"
            | "Swift"
            | "TypeScript"
            | "Vue"
    )
}

// Constants by name: top-level `const` declarations in Go, JavaScript and
// TypeScript, `static final` Java fields, `const` and `static readonly` C#
// fields, and PHP class constants. The parse tree decides, so each
// declaration's own modifiers count; the line's text only picks the files
// worth parsing. A file whose parse runs out of time declares none.
fn constants(inv: &Inventory) -> (ByName<'_>, Vec<Diagnostic>) {
    let mut result = ByName::new();
    let mut failures = Vec::new();
    for f in &inv.files {
        let candidates: Vec<_> = f.symbols.iter().filter(|s| candidate(f, s)).collect();
        if candidates.is_empty() {
            continue;
        }
        let Some(declared) = crate::syntax::field_types::constants(f, inv.scope_timeout.as_ref())
        else {
            failures.push(scope_timeout(
                &f.path,
                inv.scope_timeout.as_ref(),
                "constant reads",
            ));
            continue;
        };
        let mut by_name: HashMap<&[u8], Vec<usize>> = HashMap::new();
        for r in &declared {
            if let Some(name) = f.content.get(r.clone()) {
                by_name.entry(name).or_default().push(r.start);
            }
        }
        for s in candidates {
            let range = s.source_start_byte..s.source_end_byte.max(s.source_start_byte + 1);
            if by_name
                .get(s.name.as_bytes())
                .is_some_and(|starts| starts.iter().any(|at| range.contains(at)))
            {
                result.entry(s.name.as_str()).or_default().push(s);
            }
        }
    }
    (result, failures)
}

// A symbol that may be a constant: the parse tree has the last word.
fn candidate(f: &File, s: &Symbol) -> bool {
    if !matches!(s.kind.as_str(), "variable" | "field" | "constant") || s.language != f.language {
        return false;
    }
    let top = s.container_id.is_empty();
    let Some(prefix) = declaration_prefix(f, s) else {
        return false;
    };
    let has = |word: &str| {
        prefix
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| w == word)
    };
    match f.language.as_str() {
        "Go" => top,
        "JavaScript" | "TypeScript" | "Vue" => top && has("const"),
        "Java" => s.kind == "field" && has("static") && has("final"),
        "C#" => s.kind == "field" && (has("const") || has("static") && has("readonly")),
        "PHP" => !top && has("const"),
        _ => false,
    }
}

// The declaration text from the start of the line that holds the symbol up
// to its name, which carries the modifiers of a field or a binding.
fn declaration_prefix<'f>(f: &'f File, s: &Symbol) -> Option<&'f str> {
    let content = f.content.get(..s.source_end_byte)?;
    let start = s.source_start_byte.min(content.len());
    let line = content[..start]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let name = s.name.as_bytes();
    let at = content[start..]
        .windows(name.len().max(1))
        .position(|w| w == name)?;
    std::str::from_utf8(&content[line..start + at]).ok()
}

// A relation-phase parse of `path` that ran out of time, naming the edges
// it skips for the file.
fn scope_timeout(path: &str, budget: Option<&(u64, String)>, skipped: &str) -> Diagnostic {
    let duration = budget.map_or("5s", |(_, label)| label.as_str());
    let mut d = crate::syntax::diagnostic(
        path,
        "E_PARSE_TIMEOUT",
        format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
    );
    d.effect_on_semantic_completeness =
        format!("relation-phase scope parse failed; {skipped} skipped for this file");
    d
}

// A type's name, the base types it names and, in Java, its field names.
type BaseList = crate::syntax::field_types::Outline;

// What a type declares under a name, its own or inherited.
#[derive(Clone, Copy)]
enum Member<'a> {
    // A constant: the read is of it.
    Constant(&'a Symbol),
    // Another member that a bare name finds first: the read is not of an
    // enclosing type's constant.
    Other,
    Nothing,
}

struct Pass<'p, 'a> {
    f: &'a File,
    modules: &'p modules::Modules<'a>,
    all: &'p ByName<'a>,
    annotations: &'p ByName<'a>,
    constants: &'p ByName<'a>,
    text: std::borrow::Cow<'a, str>,
    masked: String,
    lines: Vec<usize>,
    bindings: Option<imports::Bindings<'a>>,
    generics: Generics<'a>,
    by_id: HashMap<&'a str, &'a Symbol>,
    // The uses a local binding hides, read from the parse tree on first need;
    // None inside when that parse ran out of time, which hides every use.
    hidden: Option<Option<crate::syntax::local_bindings::Scope>>,
    // Field and property declarations read from the parse tree, and the C#
    // lexical scopes; None inside when that parse ran out of time.
    fields: Option<Option<Vec<crate::syntax::field_types::Declaration>>>,
    // The declarations above by each name they declare, as (name start,
    // index), built once.
    field_index: HashMap<&'a str, Vec<(usize, usize)>>,
    // Field and property symbols by (container ID, name), built once.
    members: Option<HashMap<(&'a str, &'a str), &'a Symbol>>,
    // Files by path and their shared base lists, for the bases of types in
    // any file, and the walks already made, by (type ID, name).
    files: Option<&'p HashMap<&'a str, &'a File>>,
    base_lists: Option<&'p std::cell::RefCell<HashMap<&'a str, Option<Vec<BaseList>>>>>,
    declared: Option<&'p HashMap<(&'a str, &'a str), Vec<&'a Symbol>>>,
    walked: HashMap<(&'a str, String), Member<'a>>,
    scopes: Option<Option<crate::syntax::lexical::Scopes>>,
    budget: Option<&'a (u64, String)>,
    failures: Vec<Diagnostic>,
}

impl<'p, 'a> Pass<'p, 'a> {
    fn new(
        f: &'a File,
        modules: &'p modules::Modules<'a>,
        all: &'p ByName<'a>,
        annotations: &'p ByName<'a>,
        constants: &'p ByName<'a>,
    ) -> Self {
        let text = edge_source(f);
        let masked = mask(&f.language, &f.path, &text);
        let mut lines = vec![0];
        lines.extend(
            text.bytes()
                .enumerate()
                .filter(|p| p.1 == b'\n')
                .map(|p| p.0 + 1),
        );
        Self {
            f,
            modules,
            all,
            annotations,
            constants,
            text,
            masked,
            lines,
            bindings: None,
            generics: Generics::Unknown,
            by_id: f.symbols.iter().map(|s| (s.id.as_str(), s)).collect(),
            hidden: None,
            fields: None,
            field_index: HashMap::new(),
            members: None,
            files: None,
            base_lists: None,
            declared: None,
            walked: HashMap::new(),
            scopes: None,
            budget: None,
            failures: Vec::new(),
        }
    }

    fn line(&self, at: usize) -> usize {
        self.lines.partition_point(|&start| start <= at)
    }

    fn bindings(&mut self) -> &imports::Bindings<'a> {
        if self.bindings.is_none() {
            let mut bindings = imports::scan(self.f, &self.text, self.modules, &mut |_| {});
            if self.f.language == "Python" {
                bindings.retain(|_, binding| binding.python_top_level);
            }
            self.bindings = Some(bindings);
        }
        self.bindings.as_ref().unwrap()
    }

    // Whether a local binding hides the identifier at byte `at`: a parameter,
    // a local declaration at any pattern depth, a function or class
    // declaration, or a catch parameter in a scope around it. One parse and
    // two linear walks per file answer every use. A parse that runs out of
    // time hides every use, so the file gets no constant read or decorator
    // edge rather than false ones, and is reported.
    fn hides(&mut self, at: usize) -> bool {
        if self.hidden.is_none() {
            // Every name: decorators can be any function, and the walk
            // records only what a local binding hides.
            let micros = self.budget.map(|(micros, _)| *micros);
            let hidden = crate::syntax::local_bindings::scope(self.f, &|_| true, micros);
            if hidden.is_none() {
                self.timed_out("constant reads and decorator edges");
            }
            self.hidden = Some(hidden);
        }
        match &self.hidden {
            Some(Some(scope)) => scope.hidden.contains(&at),
            _ => true,
        }
    }

    // Whether the identifier at `at` stands in expression position, where
    // a constant can be read: not an attribute name, a property key, a
    // label, a type position or a member name. A language without these
    // rules reads every candidate; a parse out of time none.
    fn reads_at(&mut self, at: usize) -> bool {
        if self.hides(at) {
            return false;
        }
        match &self.hidden {
            Some(Some(scope)) => scope.reads.as_ref().is_none_or(|r| r.contains(&at)),
            _ => false,
        }
    }

    // Reports a relation-phase parse that ran out of time, naming the
    // edges it skips for the file.
    fn timed_out(&mut self, skipped: &str) {
        let d = scope_timeout(&self.f.path, self.budget, skipped);
        self.failures.push(d);
    }

    // The type names a field or property declares, read from the parse tree
    // in Go, JavaScript, TypeScript, Vue, Java and C#. Empty when the parse
    // ran out of time or no declaration of that name lies in the symbol.
    fn declared_types(&mut self, s: &Symbol) -> Vec<&'a str> {
        self.declared_type_spans(s)
            .into_iter()
            .map(|(_, t)| t)
            .collect()
    }

    // As `declared_types`, with the offset of each type name.
    fn declared_type_spans(&mut self, s: &Symbol) -> Vec<(usize, &'a str)> {
        let f: &'a File = self.f;
        let text = |r: &std::ops::Range<usize>| std::str::from_utf8(f.content.get(r.clone())?).ok();
        if self.fields.is_none() {
            let fields = crate::syntax::field_types::declarations(f, self.budget);
            match &fields {
                Some(declarations) => {
                    for (i, d) in declarations.iter().enumerate() {
                        for n in &d.names {
                            if let Some(name) = text(n) {
                                self.field_index.entry(name).or_default().push((n.start, i));
                            }
                        }
                    }
                }
                None => self.timed_out("field type edges"),
            }
            self.fields = Some(fields);
        }
        let range = s.source_start_byte..s.source_end_byte.max(s.source_start_byte + 1);
        let (Some(Some(fields)), Some(found)) =
            (&self.fields, self.field_index.get(s.name.as_str()))
        else {
            return Vec::new();
        };
        found
            .iter()
            .find(|(at, _)| range.contains(at))
            .map(|&(_, i)| {
                fields[i]
                    .types
                    .iter()
                    .filter_map(|r| Some((r.start, text(r)?)))
                    .collect()
            })
            .unwrap_or_default()
    }

    // Whether a lexical binding around byte `at` declares `name`, read from
    // the C# scope chain or the scope table of the other languages, or a
    // type around `from` in this file has a field or property of that name.
    // A receiver such a binding names is a value, never a type.
    fn binds(&mut self, from: &Symbol, name: &str, at: usize) -> bool {
        let mut id = if is_type(from) {
            from.id.as_str()
        } else {
            from.container_id.as_str()
        };
        let f: &'a File = self.f;
        let members = self.members.get_or_insert_with(|| {
            f.symbols
                .iter()
                .filter(|m| matches!(m.kind.as_str(), "field" | "property"))
                .map(|m| ((m.container_id.as_str(), m.name.as_str()), m))
                .collect()
        });
        let mut found = None;
        while let Some(owner) = self.by_id.get(id).copied() {
            if let Some(&m) = members
                .get(&(owner.id.as_str(), name))
                .filter(|_| is_type(owner))
            {
                found = Some(m);
                break;
            }
            id = owner.container_id.as_str();
        }
        if let Some(m) = found {
            // A field of the owner's own type, C#'s `Status Status`, still
            // names the type: the read is the type's constant.
            let same = self
                .declared_types(m)
                .iter()
                .any(|t| t.rsplit(['.', ':']).next().map(str::trim) == Some(name));
            if !same {
                return true;
            }
        }
        if self.f.language != "C#" {
            return self.hides(at);
        }
        if self.scopes.is_none() {
            let scopes = crate::syntax::lexical::scopes(self.f, &self.text, self.budget).ok();
            if scopes.is_none() {
                self.timed_out("constant reads through a receiver");
            }
            self.scopes = Some(scopes);
        }
        match &self.scopes {
            Some(Some(scopes)) => scopes.declares(name, at),
            // Without the scopes the receiver may be a value: no edge.
            _ => true,
        }
    }

    fn run(
        mut self,
        budget: Option<&'a (u64, String)>,
        emit: &mut dyn FnMut(Relation),
    ) -> Vec<Diagnostic> {
        self.budget = budget;
        let f = self.f;
        for s in &f.symbols {
            if s.language != f.language {
                continue;
            }
            if matches!(s.kind.as_str(), "field" | "property") {
                if let Some(holder) = self.by_id.get(s.container_id.as_str()).copied() {
                    if is_type(holder) {
                        self.field(holder, s, emit);
                    }
                }
            }
            if is_type(s) {
                self.members(s, emit);
                self.header(s, emit);
            }
            if is_type(s)
                || matches!(
                    s.kind.as_str(),
                    "function" | "method" | "constructor" | "field" | "property" | "annotation"
                )
            {
                self.annotations(s, emit);
            }
        }
        self.bodies(emit);
        self.failures
    }

    // Resolve `spelling` named at byte `at` by `from` and emit `kind`.
    #[allow(clippy::too_many_arguments)]
    fn link(
        &mut self,
        from: &'a Symbol,
        spelling: &str,
        at: usize,
        kind: &'static str,
        reason: &str,
        accept: Accept,
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        let Some((to, res)) = self.target(from, spelling, at, accept) else {
            return false;
        };
        if to.id == from.id {
            return false;
        }
        let kind = if kind == "USES_TYPE" && matches!(to.kind.as_str(), "function" | "method") {
            "CALLS"
        } else {
            kind
        };
        emit(self.relation(from, to, res, kind, reason, at, spelling));
        true
    }

    fn target(
        &mut self,
        from: &Symbol,
        spelling: &str,
        at: usize,
        accept: Accept,
    ) -> Option<(&'a Symbol, &'static str)> {
        let php = self.f.language == "PHP";
        let spelling = spelling.trim();
        let leaf = spelling
            .rsplit(['.', ':', '\\'])
            .next()
            .unwrap_or(spelling)
            .trim();
        if leaf.is_empty() || !likely_type(leaf) && accept != Accept::Decorators {
            return None;
        }
        if leaf == spelling && signature::parameter_at(self.f, at, leaf, &mut self.generics) {
            return None;
        }
        let all = if accept == Accept::Annotations {
            self.annotations
        } else {
            self.all
        };
        let ok: fn(&Symbol) -> bool = match accept {
            Accept::Types => is_type,
            Accept::Decorators => decorator,
            Accept::Annotations => annotation,
        };
        if leaf == spelling {
            if let Some(found) = self.through_import(from, leaf, all, ok) {
                return found;
            }
        }
        let qualified: Option<Vec<&str>> = if php && spelling.contains('\\') {
            Some(vec![spelling])
        } else if let Some((root, _)) = spelling.split_once(['.', ':']) {
            // A path through an import binding names that module's member.
            // Any other path is left alone: a fully qualified name may
            // denote a type outside the repository with the same leaf.
            let root = root.trim();
            // A qualified Java or C# name resolves by its package,
            // namespace or enclosing type, or not at all.
            if matches!(self.f.language.as_str(), "Java" | "C#") {
                let (f, modules) = (self.f, self.modules);
                let bindings = self.bindings();
                let whole = [spelling.trim()];
                return signature::select(
                    from,
                    f,
                    modules,
                    leaf,
                    all,
                    bindings,
                    None,
                    Some(&whole),
                    false,
                    ok,
                );
            }
            let path = self.f.path.clone();
            let js_file = js(&self.f.language);
            let python = self.f.language == "Python";
            let binding = self.bindings().get(root)?;
            // A Python module import, `deco.instrument`, names a member of
            // the module it resolves to.
            if python && binding.module {
                let resolved = binding.resolved.clone();
                return unique(all.get(leaf)?.iter().copied().filter(|to| {
                    ok(to)
                        && signature::compatible(from, to)
                        && to.id != from.id
                        && resolved.contains(to.file_path.as_str())
                }))
                .map(|to| (to, "import_resolved"));
            }
            // A JavaScript or TypeScript namespace import, `dec.Log`, names
            // the member of that module itself.
            if js_file && (binding.module || binding.js_namespace) {
                if binding.external_package() {
                    return None;
                }
                return unique(all.get(leaf)?.iter().copied().filter(|to| {
                    ok(to)
                        && signature::compatible(from, to)
                        && to.id != from.id
                        && to.file_path != path
                        && binding.matches_call(&path, &to.file_path)
                }))
                .map(|to| (to, "import_resolved"));
            }
            Some(vec![root])
        } else {
            None
        };
        let (f, modules) = (self.f, self.modules);
        let bindings = self.bindings();
        signature::select(
            from,
            f,
            modules,
            leaf,
            all,
            bindings,
            None,
            qualified.as_deref(),
            false,
            ok,
        )
    }

    // A bare name the file binds through an import names the imported
    // declaration: an alias its original member, a default import its
    // module's member, a name from outside the repository nothing. Some
    // when the import decides, None when the ordinary lookup applies.
    // C# `using X = ...` and PHP `use ... as ...` are resolved by the
    // type-import index inside that lookup, and Go qualifies every
    // imported name.
    fn through_import(
        &mut self,
        from: &Symbol,
        name: &str,
        all: &'p ByName<'a>,
        ok: fn(&Symbol) -> bool,
    ) -> Option<Option<(&'a Symbol, &'static str)>> {
        let lang = self.f.language.clone();
        let path = self.f.path.clone();
        let pick = |member: &str, within: &dyn Fn(&Symbol) -> bool| {
            unique(all.get(member)?.iter().copied().filter(|to| {
                ok(to) && signature::compatible(from, to) && to.id != from.id && within(to)
            }))
            .map(|to| (to, "import_resolved"))
        };
        match lang.as_str() {
            "JavaScript" | "TypeScript" | "Vue" => {
                let binding = self.bindings().get(name)?;
                if binding.module {
                    return None;
                }
                if binding.external_package() {
                    return Some(None);
                }
                let member = binding.member.clone().unwrap_or_else(|| name.to_owned());
                Some(pick(&member, &|to| {
                    binding.matches_call(&path, &to.file_path)
                }))
            }
            "Python" => {
                let binding = self.bindings().get(name)?;
                if binding.module {
                    return None;
                }
                if let Some((_, member)) = binding.python_aliases.first() {
                    let member = member.clone();
                    return Some(pick(&member, &|to| {
                        binding.resolved.contains(to.file_path.as_str())
                    }));
                }
                // A name imported from outside the repository is no
                // repository function of that name.
                binding.resolved.is_empty().then_some(None)
            }
            "Rust" => {
                let binding = self.bindings().get(name)?;
                let member = binding.member.clone().filter(|m| m != name)?;
                Some(pick(&member, &|to| {
                    binding.matches_call(&path, &to.file_path)
                }))
            }
            "Kotlin" => {
                let type_imports = &self.modules.type_imports;
                let member = type_imports.kotlin_imported_name(self.f, name)?;
                if member == name {
                    return None;
                }
                let candidates = all.get(member)?.iter().copied().filter(|to| ok(to));
                Some(
                    type_imports
                        .kotlin_type(self.f, from, name, candidates)
                        .flatten()
                        .map(|to| (to, "import_resolved")),
                )
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn relation(
        &self,
        from: &Symbol,
        to: &Symbol,
        res: &str,
        kind: &str,
        reason: &str,
        at: usize,
        spelling: &str,
    ) -> Relation {
        let confidence = if matches!(res, "exact" | "import_resolved") {
            0.85
        } else {
            0.75
        };
        let scope = if res == "exact" { "file" } else { "module" };
        let mut r = resolved_call(from, to, confidence, reason, scope, res);
        r.kind = kind.into();
        let line = self.line(at);
        r.evidence.push(Evidence::new(
            "identifier",
            &self.f.path,
            line,
            line,
            spelling.trim(),
        ));
        r
    }

    // A field's declared type relates the type that holds the field.
    fn field(&mut self, holder: &'a Symbol, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let at = name_offset(self.f, s);
        let names = match s.language.as_str() {
            // The declared type read from the parse tree. A Go qualifier
            // always names an imported package, so `other.Customer` resolves
            // through that import, never to a local Customer.
            "Go" => {
                let mut names = Vec::new();
                for t in self.declared_types(s) {
                    names.extend(type_paths(t));
                }
                names
            }
            // A JavaScript or TypeScript path through an import,
            // `ns.Customer`, names that module's member; any other path its
            // leaf.
            "JavaScript" | "TypeScript" | "Vue" => {
                let mut names = Vec::new();
                for t in self.declared_types(s) {
                    for path in type_paths(t) {
                        let root = path.split(['.', ':', '\\']).next().unwrap().trim();
                        let leaf = path.rsplit(['.', ':', '\\']).next().unwrap().trim();
                        let name = if root != leaf && self.bindings().contains_key(root) {
                            path
                        } else {
                            leaf
                        };
                        names.push(name);
                    }
                }
                names
            }
            // A qualified Java or C# type keeps its qualifier: it resolves
            // through an import of its root or not at all, never by its leaf
            // to a same-named type elsewhere.
            "Java" | "C#" => {
                let mut names = Vec::new();
                for t in self.declared_types(s) {
                    names.extend(type_paths(t));
                }
                names
            }
            // Other languages read the type from the signature.
            _ => match s.signature.trim().split_once(char::is_whitespace) {
                Some((_, ty)) => type_names(ty),
                None => return,
            },
        };
        let mut seen = HashSet::new();
        let names: Vec<_> = names.into_iter().filter(|n| seen.insert(*n)).collect();
        for name in names {
            self.hold(holder, s, name, at, emit);
        }
    }

    // Relates `holder` to the type `spelling` names in a member of it,
    // resolved from `scope`, which is never the holder itself: the holder
    // stays a candidate, so a field of its own type, `static Mixer
    // Instance`, finds it and relates nothing rather than another Mixer.
    fn hold(
        &mut self,
        holder: &'a Symbol,
        scope: &Symbol,
        spelling: &str,
        at: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some((to, res)) = self.target(scope, spelling, at, Accept::Types) else {
            return;
        };
        if to.id != holder.id {
            let reason = "field type of the holding type";
            emit(self.relation(holder, to, res, "USES_TYPE", reason, at, spelling));
        }
    }

    // Members that are not symbols: PHP typed and promoted properties,
    // Python class-body annotations, Dart and Scala fields, Scala class
    // parameters, and the payloads of Rust tuple structs, Rust enum variants
    // and Swift enum cases.
    fn members(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let (start, end) = (
            s.source_start_byte,
            s.source_end_byte.min(self.masked.len()),
        );
        if start >= end
            || !self.masked.is_char_boundary(start)
            || !self.masked.is_char_boundary(end)
        {
            return;
        }
        let mut found: Vec<(usize, usize)> = Vec::new();
        let masked = &self.masked[start..end];
        match self.f.language.as_str() {
            "PHP" => {
                let depth = depths(masked);
                for c in re!(r"(?:\b(?:public|private|protected|var|readonly|static)\s+)+(\??\\?[A-Za-z_][\w\\]*(?:\s*[|&]\s*\??\\?[A-Za-z_][\w\\]*)*)\s+(?:&\s*)?(?:\.\.\.\s*)?\$[A-Za-z_]").captures_iter(masked) {
                    let m = c.get(1).unwrap();
                    if depth[m.start()] == 1 {
                        found.push((start + m.start(), start + m.end()));
                    }
                }
            }
            "Python" => {
                let Some(header) = masked.find(':') else {
                    return;
                };
                let mut indent = None;
                let mut offset = 0;
                for line in masked[header + 1..].split_inclusive('\n') {
                    let at = start + header + 1 + offset;
                    offset += line.len();
                    let body = line.trim_start();
                    if body.trim().is_empty() {
                        continue;
                    }
                    let width = line.len() - body.len();
                    let Some(level) = indent else {
                        indent = Some(width);
                        if width == 0 {
                            break;
                        }
                        self.python_member(line, at, &mut found);
                        continue;
                    };
                    if width == level {
                        self.python_member(line, at, &mut found);
                    }
                }
            }
            // Dart fields are read from the parse tree, like Rust payloads.
            "Dart" => {
                let scope = Symbol {
                    id: String::new(),
                    ..s.clone()
                };
                let mut seen = HashSet::new();
                for (at, t) in self.declared_type_spans(s) {
                    for name in type_names(t) {
                        if seen.insert(name) {
                            self.hold(s, &scope, name, at, emit);
                        }
                    }
                }
                return;
            }
            "Scala" => {
                let depth = depths(masked);
                for c in re!(r"(?m)^[ \t]*(?:(?:private|protected|override|lazy|final|implicit)(?:\[\w+\])?\s+)*(?:val|var)\s+[A-Za-z_]\w*\s*:\s*([^=\n]+)").captures_iter(masked) {
                    let m = c.get(1).unwrap();
                    if depth[m.start()] == 1 {
                        found.push((start + m.start(), start + m.end()));
                    }
                }
                // Class parameters: every case class parameter is a field,
                // otherwise only a `val` or `var` one.
                let case = re!(r"\bcase\s+class\b").is_match(&s.signature);
                if let Some(open) = after_name(masked, &s.name).and_then(|i| {
                    let rest = &masked[i..];
                    let skip = if rest.trim_start().starts_with('[') {
                        rest.find('[').and_then(|o| balanced(rest, o, b'[', b']'))? + 1
                    } else {
                        0
                    };
                    let p = rest[skip..].find(|c: char| !c.is_whitespace())?;
                    (rest[skip + p..].starts_with('(')).then_some(i + skip + p)
                }) {
                    if let Some(close) = balanced(masked, open, b'(', b')') {
                        for (from, to) in split_top(masked, open + 1, close) {
                            let param = &masked[from..to];
                            if let Some(c) = re!(r"^\s*(?:(?:private|protected|override|implicit)\s+)*(val|var)?\s*[A-Za-z_]\w*\s*:\s*(.+?)\s*(?:=.*)?$").captures(param) {
                                if case || c.get(1).is_some() {
                                    let m = c.get(2).unwrap();
                                    found.push((start + from + m.start(), start + from + m.end()));
                                }
                            }
                        }
                    }
                }
            }
            // Tuple struct elements and enum variant payloads come from the
            // parse tree, so comments and attribute strings in them name no
            // type.
            "Rust" => {
                if matches!(s.kind.as_str(), "struct" | "enum") {
                    let scope = Symbol {
                        id: String::new(),
                        ..s.clone()
                    };
                    let mut seen = HashSet::new();
                    for (at, t) in self.declared_type_spans(s) {
                        for name in type_names(t) {
                            if seen.insert(name) {
                                self.hold(s, &scope, name, at, emit);
                            }
                        }
                    }
                }
                return;
            }
            "Swift" if s.kind == "enum" => {
                let Some(open) = masked.find('{') else {
                    return;
                };
                let Some(close) = balanced(masked, open, b'{', b'}') else {
                    return;
                };
                let depth = depths(masked);
                for m in re!(r"\bcase\b").find_iter(&masked[open..close]) {
                    let at = open + m.start();
                    if depth[at] != 1 {
                        continue;
                    }
                    let line_end = masked[at..close].find('\n').map_or(close, |o| at + o);
                    let mut i = at;
                    while let Some(o) = masked[i..line_end].find('(') {
                        let p = i + o;
                        let Some(e) = balanced(masked, p, b'(', b')') else {
                            break;
                        };
                        found.push((start + p + 1, start + e));
                        i = e.min(line_end);
                    }
                }
            }
            _ => return,
        }
        self.payloads(s, found, emit);
    }

    // Relate `s` to the types in each span of member declarations.
    fn payloads(
        &mut self,
        s: &'a Symbol,
        found: Vec<(usize, usize)>,
        emit: &mut dyn FnMut(Relation),
    ) {
        for (from, to) in found {
            // A span can end beside masked text, which is not always on a
            // character boundary of the source.
            let Some(text) = self.text.get(from..to).map(str::to_owned) else {
                continue;
            };
            // Drop labels: `size: Dim`, `name: String`.
            let text =
                re!(r"\b[A-Za-z_]\w*\s*:(?::)?").replace_all(&text, |c: &regex::Captures| {
                    if c[0].ends_with("::") {
                        c[0].to_owned()
                    } else {
                        " ".repeat(c[0].len())
                    }
                });
            let text = text.trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
            // A member that is no symbol resolves from a copy of the holder
            // without its identity, which keeps the holder a candidate.
            let scope = Symbol {
                id: String::new(),
                ..s.clone()
            };
            for name in type_names(text) {
                self.hold(s, &scope, name, from, emit);
            }
        }
    }

    fn python_member(&self, line: &str, at: usize, found: &mut Vec<(usize, usize)>) {
        let Some(c) = re!(r"^[ \t]*([A-Za-z_]\w*)[ \t]*:").captures(line) else {
            return;
        };
        if matches!(
            &c[1],
            "else"
                | "try"
                | "finally"
                | "except"
                | "lambda"
                | "match"
                | "case"
                | "if"
                | "elif"
                | "while"
                | "for"
                | "with"
                | "def"
                | "class"
        ) {
            return;
        }
        // The annotation runs to a default value or the end of the line. A
        // string annotation is masked, so read it from the source, and stop
        // at a comment, which is masked too.
        let from = c.get(0).unwrap().end();
        let end = line[from..]
            .find(['=', '\r', '\n'])
            .map_or(line.len(), |i| from + i);
        let original = &self.text.as_bytes()[at + from..at + end];
        let cut = (0..original.len())
            .find(|&i| original[i] == b'#' && line.as_bytes()[from + i] == b' ')
            .unwrap_or(original.len());
        let Some(annotation) = self.text.get(at + from..at + from + cut) else {
            return;
        };
        let trimmed = annotation.trim_end();
        let lead = trimmed.len() - trimmed.trim_start().len();
        if !trimmed.trim().is_empty() {
            found.push((at + from + lead, at + from + trimmed.len()));
        }
    }

    // Type arguments in a type's header, after its name and its own type
    // parameters: `class Tests : IClassFixture<App>`.
    fn header(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let (open, close) = match self.f.language.as_str() {
            "C#" | "C++" | "Dart" | "Groovy" | "Java" | "Kotlin" | "Swift" | "TypeScript" => {
                (b'<', b'>')
            }
            "Scala" => (b'[', b']'),
            _ => return,
        };
        let sig = s.signature.as_str();
        let Some(mut i) = after_name(sig, &s.name) else {
            return;
        };
        let at = name_offset(self.f, s);
        let rest = sig[i..].trim_start();
        if rest.as_bytes().first() == Some(&open) {
            i = sig.len() - rest.len();
            match balanced(sig, i, open, close) {
                Some(end) => i = end + 1,
                None => return,
            }
        }
        while let Some(o) = sig[i..].find(open as char) {
            let begin = i + o;
            let Some(end) = balanced(sig, begin, open, close) else {
                return;
            };
            let args = &sig[begin + 1..end];
            for name in type_names(args) {
                if !signature::type_parameter(self.f, s, args, name, true, &mut self.generics) {
                    self.link(
                        s,
                        name,
                        at,
                        "USES_TYPE",
                        "type argument in the declaration header",
                        Accept::Types,
                        emit,
                    );
                }
            }
            i = end + 1;
        }
    }

    // Annotations, attributes and decorators written before a declaration.
    fn annotations(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.as_str();
        let accept = match lang {
            "Python" | "TypeScript" | "JavaScript" => Accept::Decorators,
            "Groovy" | "Java" | "Kotlin" | "Scala" => Accept::Annotations,
            "C#" | "Dart" | "PHP" => Accept::Types,
            _ => return,
        };
        let Some((from, to)) = self.decoration(s) else {
            return;
        };
        let region = self.masked[from..to].to_owned();
        let mut names: Vec<(usize, String)> = Vec::new();
        match lang {
            "C#" => {
                for c in re!(r"\[\s*(?:[A-Za-z]+\s*:\s*)?([^\[\]]*)\]").captures_iter(&region) {
                    let m = c.get(1).unwrap();
                    for (a, _) in split_top(&region, m.start(), m.end()) {
                        if let Some(n) =
                            re!(r"^\s*((?:global::)?[A-Za-z_][\w.]*)").captures(&region[a..])
                        {
                            let n = n.get(1).unwrap();
                            names.push((
                                from + a + n.start(),
                                n.as_str().trim_start_matches("global::").into(),
                            ));
                        }
                    }
                }
            }
            "PHP" => {
                for c in re!(r"#\[([^\[\]]*)\]").captures_iter(&region) {
                    let m = c.get(1).unwrap();
                    for (a, _) in split_top(&region, m.start(), m.end()) {
                        if let Some(n) = re!(r"^\s*(\\?[A-Za-z_][\w\\]*)").captures(&region[a..]) {
                            let n = n.get(1).unwrap();
                            names.push((from + a + n.start(), n.as_str().into()));
                        }
                    }
                }
            }
            _ => {
                for c in re!(r"@(?:[a-z]+:)?([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)")
                    .captures_iter(&region)
                {
                    let n = c.get(1).unwrap();
                    if lang == "Java" && n.as_str() == "interface" {
                        continue;
                    }
                    // A Python decorator factory is called by the module,
                    // which keeps that call; only a bare decorator is applied
                    // by name to the declaration.
                    if lang == "Python" && region[n.end()..].trim_start().starts_with('(') {
                        continue;
                    }
                    let spelling: String = n.as_str().split_whitespace().collect();
                    names.push((from + n.start(), spelling));
                }
            }
        }
        let reason = if accept == Accept::Decorators {
            "decorator applied to the declaration"
        } else {
            "annotation or attribute applied to the declaration"
        };
        // A decorator is a value: a parameter or local of a callable around
        // the declaration with the decorator's name hides the import.
        for (at, spelling) in names {
            // A decorator is a value: a local binding of its name in any
            // scope around the declaration hides the import.
            if accept == Accept::Decorators && self.hides(at) {
                continue;
            }
            if lang == "C#" {
                let long = format!("{spelling}Attribute");
                if self.link(s, &long, at, "USES_TYPE", reason, accept, emit) {
                    continue;
                }
            }
            self.link(s, &spelling, at, "USES_TYPE", reason, accept, emit);
        }
    }

    // The span of masked source that decorates `s`: whole lines of
    // annotations directly above it, and its own text before its name.
    fn decoration(&self, s: &Symbol) -> Option<(usize, usize)> {
        let start = s.source_start_byte;
        if start > self.masked.len() || !self.masked.is_char_boundary(start) {
            return None;
        }
        let end = start
            + after_name(
                self.masked
                    .get(start..s.source_end_byte.min(self.masked.len()))?,
                &s.name,
            )?
            - s.name.len();
        let whole: &regex::Regex = match self.f.language.as_str() {
            "C#" => re!(r"^\s*(?:\[[^\[\]]*\]\s*)+$"),
            "PHP" => re!(r"^\s*(?:#\[[^\[\]]*\]\s*)+$"),
            _ => re!(r"^\s*(?:@[\w.:]+(?:\s*\([^()]*\))?\s*)+$"),
        };
        // The symbol's own line before its start can hold modifiers such as
        // `export`, and annotations, but only after any declaration the
        // line ends or opens first: in `@Mark class C { void run() {} }`
        // the annotation belongs to C, not to run.
        let line = self.masked[..start].rfind('\n').map_or(0, |i| i + 1);
        // Braces inside an annotation's arguments, `@SuppressWarnings({"a"})`,
        // do not end a declaration.
        // A parameter list still open before the declaration, as for a
        // Kotlin `class User(@Id val id: Int, val repo: Repo)` property,
        // starts the declaration after its `(` or its last `,`.
        let mut open: Vec<(usize, Option<usize>)> = Vec::new();
        let mut cut = None;
        for (i, b) in self.masked[line..start].bytes().enumerate() {
            match b {
                b'(' => open.push((i, None)),
                b')' => {
                    open.pop();
                }
                b',' => {
                    if let Some(top) = open.last_mut() {
                        top.1 = Some(i);
                    }
                }
                b'{' | b'}' | b';' if open.is_empty() => cut = Some(i),
                _ => {}
            }
        }
        if let Some(&(paren, comma)) = open.last() {
            cut = Some(comma.unwrap_or(paren));
        }
        let mut from = cut.map_or(line, |i| line + i + 1);
        // Whole annotation lines above count only when nothing precedes the
        // declaration on its own line.
        let walk = from == line;
        while walk && from > 0 {
            let above = self.masked[..from - 1].rfind('\n').map_or(0, |i| i + 1);
            let line = &self.masked[above..from - 1];
            if line.trim().is_empty() || !whole.is_match(line) {
                break;
            }
            from = above;
        }
        (from < end).then_some((from, end))
    }

    // Names in code: class literals, PHP type operators and static member
    // access, C# type arguments and `typeof`, and reads of constants. Each
    // belongs to the innermost declaration around it.
    fn bodies(&mut self, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.clone();
        let masked = std::mem::take(&mut self.masked);
        let mut sites: Vec<(usize, String, &'static str, &'static str, bool)> = Vec::new();
        match lang.as_str() {
            "Java" | "Groovy" => {
                for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*\.\s*class\b")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().split_whitespace().collect(),
                        "USES_TYPE",
                        "class literal",
                        false,
                    ));
                }
            }
            "Kotlin" => {
                for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*::\s*class\b")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().split_whitespace().collect(),
                        "USES_TYPE",
                        "class literal",
                        false,
                    ));
                }
            }
            "PHP" => {
                for c in re!(r"\binstanceof\s+(\\?[A-Za-z_][\w\\]*)").captures_iter(&masked) {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().into(),
                        "USES_TYPE",
                        "instanceof operand",
                        false,
                    ));
                }
                for c in re!(r"\bcatch\s*\(([^)$]*)[$)]").captures_iter(&masked) {
                    let m = c.get(1).unwrap();
                    let mut offset = m.start();
                    for part in m.as_str().split('|') {
                        let name = part.trim();
                        if !name.is_empty() {
                            sites.push((
                                offset + part.find(name).unwrap(),
                                name.into(),
                                "USES_TYPE",
                                "caught exception type",
                                false,
                            ));
                        }
                        offset += part.len() + 1;
                    }
                }
                for c in
                    re!(r"(\$?\\?[A-Za-z_][\w\\]*)\s*::\s*(\$?[A-Za-z_]\w*)").captures_iter(&masked)
                {
                    let (owner, member) = (c.get(1).unwrap(), c.get(2).unwrap());
                    let after = masked[member.end()..].trim_start();
                    if owner.as_str().starts_with('$')
                        || after.starts_with('(')
                        || matches!(owner.as_str(), "self" | "static" | "parent")
                    {
                        continue;
                    }
                    let reason = if member.as_str() == "class" {
                        "class name literal"
                    } else {
                        "static member access"
                    };
                    sites.push((
                        owner.start(),
                        owner.as_str().into(),
                        "USES_TYPE",
                        reason,
                        false,
                    ));
                }
            }
            "C#" => {
                // The operand with its type arguments, `typeof(List<Widget>)`.
                for c in re!(r"\btypeof\s*\(\s*([A-Za-z_][\w.]*(?:\s*<[\w\s.,<>\[\]?]*>)?)")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    let (head, args) = m.as_str().split_once('<').unwrap_or((m.as_str(), ""));
                    sites.push((
                        m.start(),
                        head.trim().into(),
                        "USES_TYPE",
                        "typeof operand",
                        false,
                    ));
                    for name in type_names(args) {
                        let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
                        sites.push((offset, name.into(), "USES_TYPE", "typeof operand", false));
                    }
                }
                csharp_type_arguments(&masked, &mut sites);
            }
            _ => {}
        }
        self.masked = masked;
        sites.sort_by_key(|s| s.0);
        let owners = Owners::new(self.f);
        let mut cursor = owners.cursor();
        for (at, spelling, kind, reason, code) in sites {
            let Some(from) = cursor.at(at) else {
                continue;
            };
            // A member declaration's own type is the field pass's to relate.
            if code && !matches!(from.kind.as_str(), "function" | "method" | "constructor") {
                continue;
            }
            self.link(from, &spelling, at, kind, reason, Accept::Types, emit);
        }
        self.reads(&owners, emit);
    }

    // Reads of constants, by bare name or through their owner.
    fn reads(&mut self, owners: &Owners<'a>, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.clone();
        if !matches!(
            lang.as_str(),
            "Go" | "JavaScript" | "TypeScript" | "Vue" | "Java" | "C#" | "PHP"
        ) || self.constants.is_empty()
        {
            return;
        }
        // Local names that import a constant under another name.
        let constants = self.constants;
        let aliases: HashSet<String> = if js(&lang) {
            self.bindings()
                .iter()
                .filter(|(local, b)| {
                    b.member
                        .as_deref()
                        .is_some_and(|m| m != local.as_str() && constants.contains_key(m))
                })
                .map(|(local, _)| local.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let masked = std::mem::take(&mut self.masked);
        let mut cursor = owners.cursor();
        let mut seen = HashSet::new();
        for m in re!(r"\$?[A-Za-z_]\w*").find_iter(&masked) {
            let name = m.as_str();
            if name.starts_with('$')
                || !self.constants.contains_key(name) && !aliases.contains(name)
            {
                continue;
            }
            let bytes = masked.as_bytes();
            let before = masked[..m.start()].trim_end();
            let after = masked[m.end()..].trim_start();
            // A call, an assignment, a declaration or an object key is
            // not a read of the constant.
            if after.starts_with('(')
                || after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>")
                || after.starts_with(":=")
                || after.starts_with(':')
                    && !after.starts_with("::")
                    && (before.ends_with('{') || before.ends_with(','))
                || bytes.get(m.end()) == Some(&b'\\')
                || before.ends_with('\\')
                || before.ends_with("->")
                || before.ends_with("?.")
            {
                continue;
            }
            let Some(from) = cursor.at(m.start()) else {
                // Module code outside every declaration reads for the file,
                // `console.log(LIMIT)`, but an import or re-export names it.
                // Imports and export lists name the constant without
                // reading it; the parse tree marks them hidden.
                if js(&lang) {
                    let target = match before.strip_suffix('.') {
                        Some(q) => {
                            let q = q.trim_end();
                            let owner = trailing_word(q);
                            let path = q[..q.len() - owner.len()].trim_end();
                            if owner.is_empty()
                                || path.ends_with('.')
                                || self.hides(q.len() - owner.len())
                            {
                                None
                            } else {
                                self.imported_constant(owner, name)
                            }
                        }
                        None if !self.reads_at(m.start()) => None,
                        None => self.module_constant(name),
                    };
                    let file = self.f;
                    if let Some((to, res)) = target {
                        if seen.insert((file.id.as_str(), to.id.as_str())) {
                            let mut r = self.relation(
                                to,
                                to,
                                res,
                                "READS_FIELD",
                                "read of a constant",
                                m.start(),
                                name,
                            );
                            r.from_id = file.id.clone();
                            emit(r);
                        }
                    }
                }
                continue;
            };
            // The name a declaration declares, such as a field named like a constant.
            if from.name == name && name_offset(self.f, from) == m.start() {
                continue;
            }
            let target = if let Some(q) = before.strip_suffix("::") {
                if lang != "PHP" {
                    continue;
                }
                let owner = q
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '\\'))
                    .next()
                    .unwrap();
                if matches!(owner, "self" | "static") {
                    self.enclosing_constant(from, name)
                } else {
                    self.member_constant(from, owner, name, m.start())
                }
            } else if let Some(q) = before.strip_suffix('.') {
                let q = q.trim_end();
                let owner = trailing_word(q);
                // `a.b.NAME` and `this.NAME` are not supported owners.
                let path = q[..q.len() - owner.len()].trim_end();
                if owner.is_empty() || path.ends_with('.') {
                    continue;
                }
                match lang.as_str() {
                    "Java" | "C#" => {
                        // A parameter, local, pattern variable, lambda
                        // parameter or field named like the type is the
                        // receiver, not the type.
                        let target = self.member_constant(from, owner, name, m.start());
                        if target.is_some() && self.binds(from, owner, q.len() - owner.len()) {
                            continue;
                        }
                        target
                    }
                    // A parameter or local named like the import hides it.
                    _ if self.hides(q.len() - owner.len()) => continue,
                    _ => self.imported_constant(owner, name),
                }
            } else {
                if lang == "PHP" {
                    continue;
                }
                let target = match lang.as_str() {
                    "Java" | "C#" => self.enclosing_constant(from, name),
                    "Go" => self.package_constant(name),
                    _ => self.module_constant(name),
                };
                // A local binding in any scope around the use, read from the
                // parse tree, hides the constant; the tree is only parsed
                // for a file with a name that would otherwise resolve.
                if target.is_some() && !self.reads_at(m.start()) {
                    continue;
                }
                target
            };
            let Some((to, res)) = target else {
                continue;
            };
            if to.id == from.id || !seen.insert((from.id.as_str(), to.id.as_str())) {
                continue;
            }
            emit(self.relation(
                from,
                to,
                res,
                "READS_FIELD",
                "read of a constant",
                m.start(),
                name,
            ));
        }
        self.masked = masked;
    }

    // `Owner.NAME` in Java and C#, `Owner::NAME` in PHP: a constant Owner
    // declares or inherits.
    fn member_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<(&'a Symbol, &'static str)> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        match self.member_of(ty, name, 0, &mut HashSet::new()).0 {
            Member::Constant(c) => Some((c, res)),
            _ => None,
        }
    }

    // A bare name inside a type reads the constant of the nearest enclosing
    // type that declares a member of that name, its own or inherited. A
    // nearer type whose member of that name is no constant ends the walk.
    fn enclosing_constant(
        &mut self,
        from: &Symbol,
        name: &str,
    ) -> Option<(&'a Symbol, &'static str)> {
        let mut id = if is_type(from) {
            from.id.as_str()
        } else {
            from.container_id.as_str()
        };
        while let Some(owner) = self.by_id.get(id).copied() {
            if is_type(owner) {
                match self.member_of(owner, name, 0, &mut HashSet::new()).0 {
                    Member::Constant(c) => {
                        let res = if c.file_path == self.f.path {
                            "exact"
                        } else {
                            "name_only"
                        };
                        return Some((c, res));
                    }
                    Member::Other => return None,
                    Member::Nothing => {}
                }
            }
            id = owner.container_id.as_str();
        }
        None
    }

    // What `ty` declares under `name`, directly or through its bases. A bare
    // name finds, in Java, a field (a method lives apart); in C#, any member
    // but a constructor; in PHP, `self::NAME` names a constant only, since a
    // property is spelled with `$`. A base that names several types, any of
    // which declares the name, ends the walk: the read is then unknown.
    //
    // `path` holds the types on the way to `ty`, so only a true cycle cuts
    // the walk; an ancestor reached a second way, as in a diamond, is
    // walked again or read from the cache. The second value says whether
    // the answer is complete: one cut by a cycle or the depth limit is never
    // cached.
    fn member_of(
        &mut self,
        ty: &'a Symbol,
        name: &str,
        depth: usize,
        path: &mut HashSet<&'a str>,
    ) -> (Member<'a>, bool) {
        if depth > 8 || path.contains(ty.id.as_str()) {
            return (Member::Nothing, false);
        }
        if let Some(&known) = self.walked.get(&(ty.id.as_str(), name.to_owned())) {
            return (known, true);
        }
        path.insert(ty.id.as_str());
        let (found, complete) = self.walk_members(ty, name, depth, path);
        path.remove(ty.id.as_str());
        if complete {
            self.walked.insert((ty.id.as_str(), name.to_owned()), found);
        }
        (found, complete)
    }

    fn walk_members(
        &mut self,
        ty: &'a Symbol,
        name: &str,
        depth: usize,
        path: &mut HashSet<&'a str>,
    ) -> (Member<'a>, bool) {
        let all = self.all;
        let direct: Vec<&'a Symbol> = self
            .declared
            .and_then(|d| d.get(&(ty.id.as_str(), name)))
            .cloned()
            .unwrap_or_default();
        let constants = self.constants;
        let constant = |m: &Symbol| {
            constants
                .get(name)
                .is_some_and(|cs| cs.iter().any(|c| c.id == m.id))
        };
        if let Some(&c) = direct.iter().find(|m| constant(m)) {
            return (Member::Constant(c), true);
        }
        let counts = |m: &Symbol| match ty.language.as_str() {
            "Java" => matches!(
                m.kind.as_str(),
                "field" | "constant" | "variable" | "property"
            ),
            "C#" => m.kind != "constructor",
            _ => false,
        };
        if direct.iter().any(|m| counts(m)) {
            return (Member::Other, true);
        }
        // Without the base lists, an inherited member may hide the name.
        let Some((bases, fields)) = self.bases_of(ty) else {
            return (Member::Other, true);
        };
        // A Java interface constant is no symbol; the tree still shows the
        // type declares the name.
        if fields.contains(&name) {
            return (Member::Other, true);
        }
        let mut found = Member::Nothing;
        let mut complete = true;
        for base in bases {
            let leaf = base.rsplit(['.', ':', '\\']).next().unwrap_or(base).trim();
            let candidates: Vec<&'a Symbol> = all
                .get(leaf)
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|t| is_type(t) && t.language == ty.language)
                        .collect()
                })
                .unwrap_or_default();
            let mut candidates = self.narrow(ty, base, candidates);
            // A C# class or struct does not inherit an interface's members
            // as simple names.
            if ty.language == "C#" && ty.kind != "interface" {
                candidates.retain(|c| c.kind != "interface");
            }
            let several = candidates.len() > 1;
            for candidate in candidates {
                let (member, whole) = self.member_of(candidate, name, depth + 1, path);
                complete &= whole;
                match member {
                    Member::Nothing => {}
                    _ if several => return (Member::Other, complete),
                    Member::Other => return (Member::Other, complete),
                    Member::Constant(c) => match found {
                        Member::Constant(prev) if prev.id != c.id => {
                            return (Member::Other, complete)
                        }
                        _ => found = Member::Constant(c),
                    },
                }
            }
        }
        (found, complete)
    }

    // The base types `ty` names, read from its file's parse tree; None when
    // that parse ran out of time, which is reported once per file.
    fn bases_of(&mut self, ty: &'a Symbol) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
        let (Some(files), Some(lists)) = (self.files, self.base_lists) else {
            return Some(Default::default());
        };
        let Some(&file) = files.get(ty.file_path.as_str()) else {
            return Some(Default::default());
        };
        let budget = self.budget;
        let mut lists = lists.borrow_mut();
        let entry = lists.entry(file.path.as_str()).or_insert_with(|| {
            let parsed = crate::syntax::field_types::bases(file, budget);
            if parsed.is_none() && matches!(file.language.as_str(), "Java" | "C#" | "PHP") {
                self.failures.push(scope_timeout(
                    &file.path,
                    budget,
                    "inherited constant lookup",
                ));
            }
            parsed
        });
        let text =
            |r: &std::ops::Range<usize>| std::str::from_utf8(file.content.get(r.clone())?).ok();
        let range = ty.source_start_byte..ty.source_end_byte.max(ty.source_start_byte + 1);
        match entry {
            None if matches!(file.language.as_str(), "Java" | "C#" | "PHP") => None,
            None => Some(Default::default()),
            Some(lists) => Some(
                lists
                    .iter()
                    .find(|o| {
                        range.contains(&o.name.start) && text(&o.name) == Some(ty.name.as_str())
                    })
                    .map(|o| {
                        (
                            o.bases.iter().filter_map(text).collect(),
                            o.fields.iter().filter_map(text).collect(),
                        )
                    })
                    .unwrap_or_default(),
            ),
        }
    }

    // The types a base spelling in `ty`'s declaration can name. A qualified
    // spelling names the type whose full name ends with it. A bare spelling
    // that several types share names one in `ty`'s file, else one in `ty`'s
    // package or namespace; otherwise all stay, and the caller treats the
    // base as unknown.
    fn narrow(&self, ty: &Symbol, base: &str, candidates: Vec<&'a Symbol>) -> Vec<&'a Symbol> {
        let index = &self.modules.type_imports;
        let norm = |n: &str| n.trim_start_matches('\\').replace('\\', ".");
        let base = norm(base.trim());
        if base.contains('.') {
            return candidates
                .into_iter()
                .filter(|c| {
                    index
                        .full_name(&c.id)
                        .map(norm)
                        .is_some_and(|full| full == base || full.ends_with(&format!(".{base}")))
                })
                .collect();
        }
        if candidates.len() < 2 {
            return candidates;
        }
        let local: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|c| c.file_path == ty.file_path)
            .collect();
        if local.len() == 1 {
            return local;
        }
        let namespace = |s: &Symbol| {
            index
                .full_name(&s.id)
                .map(norm)
                .and_then(|full| full.rsplit_once('.').map(|(ns, _)| ns.to_owned()))
        };
        let own = namespace(ty);
        let same: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|c| own.is_some() && namespace(c) == own)
            .collect();
        if same.len() == 1 {
            return same;
        }
        candidates
    }

    // A bare Go name reads a constant of its own package.
    fn package_constant(&self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let dir = directory(&self.f.path);
        let test = self.f.path.ends_with("_test.go");
        let mut candidates = self.constants.get(name)?.iter().copied().filter(|c| {
            c.language == "Go"
                && directory(&c.file_path) == dir
                && (test || !c.file_path.ends_with("_test.go"))
        });
        let first = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        Some((
            first,
            if first.file_path == self.f.path {
                "exact"
            } else {
                "package"
            },
        ))
    }

    // A bare JavaScript or TypeScript name reads a constant of its own module
    // or one it imports, directly or through re-exports.
    fn module_constant(&mut self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let path = self.f.path.clone();
        if let Some(local) = self
            .constants
            .get(name)
            .and_then(|c| c.iter().copied().find(|c| c.file_path == path))
        {
            return Some((local, "exact"));
        }
        let constants = self.constants;
        let binding = self.bindings().get(name)?;
        if binding.module || binding.external_package() {
            return None;
        }
        // `import { LIMIT as OTHER }` reads LIMIT under the local name OTHER.
        let member = binding.member.as_deref().unwrap_or(name);
        let candidates = constants.get(member)?.clone();
        unique(
            candidates
                .into_iter()
                .filter(|c| js(&c.language) && binding.matches_call(&path, &c.file_path)),
        )
        .map(|c| (c, "import_resolved"))
    }

    // `alias.NAME`: a Go package or a JavaScript namespace import.
    fn imported_constant(&mut self, alias: &str, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let path = self.f.path.clone();
        let go = self.f.language == "Go";
        let candidates = self.constants.get(name)?.clone();
        let binding = self.bindings().get(alias)?;
        if !go && (!(binding.module || binding.js_namespace) || binding.external_package()) {
            return None;
        }
        unique(candidates.into_iter().filter(|c| {
            (if go {
                c.language == "Go"
            } else {
                js(&c.language)
            }) && c.file_path != path
                && binding.matches(&path, &c.file_path)
        }))
        .map(|c| (c, "import_resolved"))
    }
}

fn unique<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Accept {
    Types,
    // A decorator can be any callable.
    Decorators,
    // A JVM annotation names a type or a Java `@interface`.
    Annotations,
}

fn annotation(s: &Symbol) -> bool {
    is_type(s) || s.kind == "annotation"
}

fn decorator(s: &Symbol) -> bool {
    is_type(s) || s.kind == "function"
}

// The trailing run of identifier bytes of `text`. Identifier bytes are ASCII,
// so the run always starts on a character boundary.
fn trailing_word(text: &str) -> &str {
    let run = text
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
        .count();
    &text[text.len() - run..]
}

// The innermost symbol around each byte, visited in increasing order.
struct Owners<'a> {
    spans: Vec<&'a Symbol>,
}

impl<'a> Owners<'a> {
    fn new(f: &'a File) -> Self {
        let mut spans: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| s.language == f.language && s.source_start_byte < s.source_end_byte)
            .collect();
        spans.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        Self { spans }
    }

    fn cursor(&self) -> Cursor<'_, 'a> {
        Cursor {
            spans: &self.spans,
            next: 0,
            stack: Vec::new(),
        }
    }
}

struct Cursor<'o, 'a> {
    spans: &'o [&'a Symbol],
    next: usize,
    stack: Vec<&'a Symbol>,
}

impl<'a> Cursor<'_, 'a> {
    fn at(&mut self, at: usize) -> Option<&'a Symbol> {
        while let Some(&s) = self
            .spans
            .get(self.next)
            .filter(|s| s.source_start_byte <= at)
        {
            while self
                .stack
                .last()
                .is_some_and(|top| top.source_end_byte <= s.source_start_byte)
            {
                self.stack.pop();
            }
            self.stack.push(s);
            self.next += 1;
        }
        while self
            .stack
            .last()
            .is_some_and(|top| top.source_end_byte <= at)
        {
            self.stack.pop();
        }
        self.stack.last().copied()
    }
}

// C# generic type arguments in code, such as `Get<Widget>()`,
// `new List<Widget>()` or `List<Widget> items = ...`.
fn csharp_type_arguments(
    masked: &str,
    sites: &mut Vec<(usize, String, &'static str, &'static str, bool)>,
) {
    for m in re!(r"[A-Za-z_]\w*<").find_iter(masked) {
        let open = m.end() - 1;
        // Type arguments hold only names and punctuation, so the scan stops
        // at the first other byte: a comparison never runs far.
        let mut depth = 0usize;
        let mut close = None;
        for (i, &b) in masked.as_bytes()[open..].iter().enumerate() {
            match b {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                b if b.is_ascii_alphanumeric() || b" _.,[]?\t\r\n".contains(&b) => {}
                _ => break,
            }
        }
        let Some(close) = close.filter(|&c| c > open + 1) else {
            continue;
        };
        let args = &masked[open + 1..close];
        let after = masked[close + 1..].trim_start();
        let declaration = re!(r"^[A-Za-z_]\w*\s*(?:[=;,)]|\bin\b)").is_match(after);
        if !(after.starts_with('(') || after.starts_with('.') || declaration) {
            continue;
        }
        for name in type_names(args) {
            let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
            sites.push((offset, name.into(), "USES_TYPE", "type argument", true));
        }
    }
}

// The identifiers of a type expression that can name a declared type: the
// last segment of each path, never a qualifier or a builtin.
fn type_names(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for path in type_paths(text) {
        let leaf = path.rsplit(['.', ':', '\\']).next().unwrap().trim();
        if !out.contains(&leaf) {
            out.push(leaf);
        }
    }
    out
}

// Each path of a type expression whose last segment can name a declared
// type, spelled whole. A path rooted in a standard library, such as
// `std::ops::Range`, names no repository type.
fn type_paths(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for m in
        re!(r"[A-Za-z_][A-Za-z0-9_]*(?:\s*(?:\.|::|\\)\s*[A-Za-z_][A-Za-z0-9_]*)*").find_iter(text)
    {
        let path = m.as_str();
        let root = path.split(['.', ':', '\\']).next().unwrap().trim();
        let leaf = path.rsplit(['.', ':', '\\']).next().unwrap().trim();
        if root != leaf
            && matches!(
                root,
                "std"
                    | "core"
                    | "alloc"
                    | "boost"
                    | "java"
                    | "javax"
                    | "kotlin"
                    | "scala"
                    | "System"
                    | "Microsoft"
            )
        {
            continue;
        }
        if likely_type(leaf) && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

// Byte offset just past the first whole-word `name` in `text`.
fn after_name(text: &str, name: &str) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let b = text.as_bytes();
    text.match_indices(name)
        .find(|(i, _)| {
            !(*i > 0 && word(b[i - 1])) && !b.get(i + name.len()).copied().is_some_and(word)
        })
        .map(|(i, _)| i + name.len())
}

fn name_offset(f: &File, s: &Symbol) -> usize {
    let end = s.source_end_byte.min(f.content.len());
    let start = s.source_start_byte.min(end);
    std::str::from_utf8(&f.content[start..end])
        .ok()
        .and_then(|t| after_name(t, &s.name))
        .map_or(start, |i| start + i - s.name.len())
}

// The index of the delimiter closing the one at `open`.
fn balanced(text: &str, open: usize, o: u8, c: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in text.as_bytes().iter().enumerate().skip(open) {
        if b == o {
            depth += 1;
        } else if b == c {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

// The comma-separated items of `text[from..to]` outside nested brackets.
fn split_top(text: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = from;
    for (i, b) in text.as_bytes()[from..to].iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth == 0 => {
                out.push((start, from + i));
                start = from + i + 1;
            }
            _ => {}
        }
    }
    out.push((start, to));
    out
}

// The brace depth at each byte of `text`.
fn depths(text: &str) -> Vec<u16> {
    let mut depth = 0u16;
    text.bytes()
        .map(|b| {
            match b {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth
        })
        .collect()
}

// Restores the code inside `${...}` of JavaScript template literals, which
// the string masker blanks with the literal: `${LIMIT}` reads LIMIT. String
// literals inside a substitution stay blank; nested templates recurse.
fn template_expressions(text: &[u8], masked: &mut [u8]) {
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                    i += 1;
                }
                i += 2;
            }
            b'\'' | b'"' => i = skip_string(text, i),
            b'`' => i = template(text, masked, i, 0),
            _ => i += 1,
        }
    }
}

// The index after the quoted string at `start`, which ends at its quote or
// the end of the line.
fn skip_string(text: &[u8], start: usize) -> usize {
    let quote = text[start];
    let mut i = start + 1;
    while i < text.len() && text[i] != quote && text[i] != b'\n' {
        i += if text[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

// Restores the substitutions of the template at `start` and returns the
// index after it.
fn template(text: &[u8], masked: &mut [u8], start: usize, depth: usize) -> usize {
    let mut i = start + 1;
    while i < text.len() {
        match text[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if text.get(i + 1) == Some(&b'{') => {
                i += 2;
                let mut braces = 1usize;
                while i < text.len() && braces > 0 {
                    match text[i] {
                        // Comments in a substitution stay blank.
                        b'/' if text.get(i + 1) == Some(&b'/') => {
                            while i < text.len() && text[i] != b'\n' {
                                i += 1;
                            }
                            continue;
                        }
                        b'/' if text.get(i + 1) == Some(&b'*') => {
                            i += 2;
                            while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                                i += 1;
                            }
                            i += 2;
                            continue;
                        }
                        b'{' => braces += 1,
                        b'}' => braces -= 1,
                        b'\'' | b'"' => {
                            i = skip_string(text, i);
                            continue;
                        }
                        b'`' => {
                            // Templates nest without bound in source; past
                            // the cap the inner one's text reads as code.
                            if depth >= 64 {
                                i += 1;
                                continue;
                            }
                            i = template(text, masked, i, depth + 1);
                            continue;
                        }
                        _ => {}
                    }
                    if braces > 0 {
                        masked[i] = text[i];
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    i
}

// Blanks the bodies of JavaScript regular expression literals, which the
// string masker leaves: `/ERROR/.test(s)` reads no binding named ERROR. A
// slash opens a literal where an operand is expected: after an operator,
// an opening bracket, a comma, a line start or a keyword such as return.
fn mask_regexps(masked: String) -> String {
    let mut bytes = masked.into_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'/' || bytes.get(i + 1).is_some_and(|b| matches!(b, b'/' | b'*')) {
            i += 1;
            continue;
        }
        // The previous non-blank byte, found without rereading the prefix.
        let mut k = i;
        while k > 0 && matches!(bytes[k - 1], b' ' | b'\t' | b'\r') {
            k -= 1;
        }
        let word_start = bytes[..k]
            .iter()
            .rposition(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')))
            .map_or(0, |p| p + 1);
        // `</a>` closes a JSX tag and `/>` ends one, and after a postfix
        // `n++` a slash divides: none of them opens a literal.
        let postfix = k > 1 && matches!(&bytes[k - 2..k], b"++" | b"--");
        if bytes.get(i + 1) == Some(&b'>') || k > 0 && bytes[k - 1] == b'<' || postfix {
            i += 1;
            continue;
        }
        let operand = k == 0
            || b"(,=:[!&|?{};+-*%>~^\n".contains(&bytes[k - 1])
            || matches!(
                &bytes[word_start..k],
                b"return" | b"typeof" | b"case" | b"in" | b"of" | b"yield" | b"await" | b"void"
            );
        if !operand {
            i += 1;
            continue;
        }
        // Scan to the closing slash on the same line, outside a class.
        let mut j = i + 1;
        let mut class = false;
        let mut end = None;
        while j < bytes.len() && bytes[j] != b'\n' {
            match bytes[j] {
                b'\\' => j += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    end = Some(j);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else {
            i += 1;
            continue;
        };
        for b in &mut bytes[i + 1..end] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
        i = end + 1;
    }
    String::from_utf8(bytes).unwrap_or_default()
}

// Source with comments and string bodies blanked, offsets preserved.
fn mask(language: &str, path: &str, text: &str) -> String {
    match language {
        "Python" => python::mask(text),
        "PHP" => {
            let mut masked = resolver::masked(text).into_bytes();
            let mut i = 0;
            while i < masked.len() {
                if masked[i] == b'#' && masked.get(i + 1) != Some(&b'[') {
                    while i < masked.len() && masked[i] != b'\n' {
                        masked[i] = b' ';
                        i += 1;
                    }
                }
                i += 1;
            }
            String::from_utf8(masked).unwrap_or_default()
        }
        "JavaScript" | "TypeScript" | "Vue" => {
            let mut masked = resolver::masked(text).into_bytes();
            template_expressions(text.as_bytes(), &mut masked);
            let mut masked =
                mask_regexps(String::from_utf8(masked).unwrap_or_default()).into_bytes();
            // JSX text children are prose, `<p>LIMIT</p>`; a `.ts` file has
            // no JSX, and its `<T>` casts must stay code.
            if matches!(extension(path), "jsx" | "tsx" | "js" | "mjs" | "cjs") {
                jsx::mask_text(&mut masked);
            }
            String::from_utf8(masked).unwrap_or_default()
        }
        _ => resolver::masked(text),
    }
}

mod jsx;

#[cfg(test)]
mod tests;
