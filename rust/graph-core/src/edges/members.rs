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
    // Go files by path and each one's package, read from its tree on first
    // need, so a constant matches only its own package, not an external
    // test package in the same directory.
    let go_files: HashMap<&str, &File> = inv
        .files
        .iter()
        .filter(|f| f.language == "Go")
        .map(|f| (f.path.as_str(), f))
        .collect();
    let go_packages: std::cell::RefCell<HashMap<&str, Option<String>>> = Default::default();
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
        pass.declared = Some(&declared);
        pass.go_files = Some(&go_files);
        pass.go_packages = Some(&go_packages);
        failures.extend(pass.run(inv.scope_timeout.as_ref(), emit));
    }
    failures
}

// The type whose member a bare name inside `from` names: `from` itself, or
// the type that directly holds it. A symbol nested in another callable has
// no such type here.
fn innermost_type<'a>(
    by_id: &HashMap<&'a str, &'a Symbol>,
    from: &'a Symbol,
) -> Option<&'a Symbol> {
    if is_type(from) {
        return Some(from);
    }
    by_id
        .get(from.container_id.as_str())
        .copied()
        .filter(|owner| is_type(owner))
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
// TypeScript, Java enum constants and `static final` fields, `const` and `static readonly` C#
// fields, and PHP class constants. The parse tree decides, so each
// declaration's own modifiers count; the line's text only picks the files
// worth parsing. A file whose parse runs out of time declares none.
fn constants(inv: &Inventory) -> (ByName<'_>, Vec<Diagnostic>) {
    let mut result = ByName::new();
    let mut failures = Vec::new();
    for f in &inv.files {
        if f.language == "Python" {
            // The Python declaration walk emits only module constants as variables.
            for s in f.symbols.iter().filter(|s| s.kind == "variable") {
                result.entry(s.name.as_str()).or_default().push(s);
            }
            continue;
        }
        // Java enum constants are implicitly static final. Include both
        // ordinary fields and the classes that own constant-specific bodies.
        let mut enums: HashSet<&str> = HashSet::new();
        if f.language == "Java" {
            enums.extend(
                f.symbols
                    .iter()
                    .filter(|s| s.kind == "enum")
                    .map(|s| s.id.as_str()),
            );
        }
        let candidates: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "field" | "class")
                    && enums.contains(s.container_id.as_str())
                    || candidate(f, s)
            })
            .collect();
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
    // A PHP enum case is a field, even when attributes or line breaks
    // separate its name from the case keyword. The tree confirms the case.
    if f.language == "PHP" && s.kind == "field" {
        return !top;
    }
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
pub(super) fn scope_timeout(
    path: &str,
    budget: Option<&(u64, String)>,
    skipped: &str,
) -> Diagnostic {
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
    // Every declared member by (container ID, name).
    declared: Option<&'p HashMap<(&'a str, &'a str), Vec<&'a Symbol>>>,
    // Go files by path, and each one's package name read on first need.
    go_files: Option<&'p HashMap<&'a str, &'a File>>,
    go_packages: Option<&'p std::cell::RefCell<HashMap<&'a str, Option<String>>>>,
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
            declared: None,
            go_files: None,
            go_packages: None,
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
            let fields = crate::syntax::field_types::declarations(f, self.budget).map(
                |(declared, exhausted)| {
                    if exhausted {
                        let mut d = crate::syntax::diagnostic(
                            &f.path,
                            "E_PARSE_DEPTH_EXCEEDED",
                            "field type walk exceeded its budget".into(),
                        );
                        d.effect_on_semantic_completeness =
                            "field types past the walk budget skipped for this file".into();
                        self.failures.push(d);
                    }
                    declared
                },
            );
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
            // A Rust path names a type of the module its prefix names:
            // `crate::`, `self::`, `super::` or a declared child module.
            if self.f.language == "Rust" && spelling.contains("::") {
                let module = spelling.rsplit_once("::").map_or("", |p| p.0).trim();
                // Only the exact module the prefix names: an ancestor file
                // may hold a namesake the path does not name.
                let found = self.modules.rust_module(&self.f.path, module);
                if let Some(i) = found {
                    let file = self.modules.path(i);
                    return unique(all.get(leaf)?.iter().copied().filter(|to| {
                        ok(to)
                            && signature::compatible(from, to)
                            && to.id != from.id
                            && to.file_path == file
                    }))
                    .map(|to| (to, "import_resolved"));
                }
            }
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
                    true,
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
            true,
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
        // A qualified type keeps its qualifier and resolves directly (an
        // import binding, a Java or C# namespace, a Rust module, a JS module)
        // or not at all, never by its leaf to a same-named type elsewhere.
        let names = match s.language.as_str() {
            // The declared type read from the parse tree.
            "Go" | "JavaScript" | "TypeScript" | "Vue" | "Java" | "C#" => {
                let mut names = Vec::new();
                for t in self.declared_types(s) {
                    names.extend(type_paths(t));
                }
                names
            }
            // Other languages read the type from the signature.
            _ => match s.signature.trim().split_once(char::is_whitespace) {
                Some((_, ty)) => type_paths(ty),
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
            // Members read from the parse tree: Python class-body
            // annotations, Scala fields and class parameters, Dart fields, and
            // the payloads of Rust tuple structs and enum variants. A
            // qualified type resolves directly or not at all.
            "Python" | "Scala" | "Dart" | "Rust" => {
                if s.language == "Rust" && !matches!(s.kind.as_str(), "struct" | "enum") {
                    return;
                }
                let scope = Symbol {
                    id: String::new(),
                    ..s.clone()
                };
                let mut seen = HashSet::new();
                for (at, t) in self.declared_type_spans(s) {
                    for path in type_paths(t) {
                        if seen.insert(path) {
                            self.hold(s, &scope, path, at, emit);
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
            // The masked source, so a comment or a string in a member's span
            // names no type; a span off a character boundary is skipped.
            let Some(text) = self.masked.get(from..to).map(str::to_owned) else {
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
            // A PHP type keeps its namespace, leading backslash included,
            // which the PHP type resolver reads.
            let names: Vec<&str> = if self.f.language == "PHP" {
                re!(r"\\?[A-Za-z_]\w*(?:\\[A-Za-z_]\w*)*")
                    .find_iter(text)
                    .map(|m| m.as_str())
                    .filter(|n| likely_type(n.rsplit('\\').next().unwrap_or(n)))
                    .collect()
            } else {
                type_paths(text)
            };
            for name in names {
                self.hold(s, &scope, name, from, emit);
            }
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
            // A qualified argument keeps its qualifier.
            let names = type_paths(args);
            for name in names {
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
                    for name in type_paths(args) {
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
            "Go" | "JavaScript" | "TypeScript" | "Vue" | "Java" | "C#" | "PHP" | "Python"
        ) || self.constants.is_empty()
        {
            return;
        }
        // Local names that import a constant under another name.
        let constants = self.constants;
        let aliases: HashSet<String> = if lang == "Python" {
            if self.text.contains("import") {
                self.modules.python_constant_aliases(&self.f.path)
            } else {
                HashSet::new()
            }
        } else if js(&lang) {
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
        // A switch label is selected by the switch operand, even when a
        // static import brings a different enum's constant into scope.
        let mut labels = HashMap::new();
        let mut java_fields = HashMap::new();
        let mut imports = HashMap::new();
        if lang == "Java" {
            if self.masked.contains("switch") && self.masked.contains("case") {
                match crate::syntax::java_scopes::read(self.f, &self.text, self.budget) {
                    Ok(facts) => {
                        labels = facts.switch_labels;
                        java_fields = facts.fields;
                    }
                    // Other constant reads do not depend on switch facts.
                    Err(failure) => self.failures.push(failure),
                }
            }
            if re!(r"\bimport\s+static\b").is_match(&self.masked) {
                for import in java_header::java_class_header(&self.text).static_imports {
                    if let Some(member) = import.member {
                        imports
                            .entry(member)
                            .and_modify(|owner: &mut Option<String>| {
                                if owner.as_ref() != Some(&import.class) {
                                    *owner = None;
                                }
                            })
                            .or_insert(Some(import.class));
                    }
                }
            }
        }
        let masked = std::mem::take(&mut self.masked);
        let mut cursor = owners.cursor();
        let mut seen = HashSet::new();
        for m in re!(r"\$?[A-Za-z_]\w*").find_iter(&masked) {
            let name = m.as_str();
            if name.starts_with('$')
                || !(self.constants.contains_key(name)
                    || aliases.contains(name)
                    || lang == "Python" && masked[..m.start()].trim_end().ends_with('.'))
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
                // The parse tree decides keys where it reads expression
                // positions; elsewhere `{ NAME:` is a key.
                || after.starts_with(':')
                    && !after.starts_with("::")
                    && (before.ends_with('{') || before.ends_with(','))
                    && !matches!(
                        lang.as_str(),
                        "JavaScript" | "TypeScript" | "Vue" | "Go" | "Java" | "C#" | "Python"
                    )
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
                                || !self.reads_at(q.len() - owner.len())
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
                // PHP permits non-ASCII bytes in identifiers. Keep the whole
                // owner so ÉRole cannot match Role or hide a leading '$'.
                let q = q.trim_ascii_end();
                let owner = q
                    .rsplit(|c: char| {
                        c.is_ascii() && !(c.is_ascii_alphanumeric() || matches!(c, '_' | '\\'))
                    })
                    .next()
                    .unwrap();
                // A variable, property or preceding class constant is a
                // dynamic receiver, even when it shares an enum's name.
                let prefix = q[..q.len() - owner.len()].trim_end();
                if prefix.ends_with('$') || prefix.ends_with("->") || prefix.ends_with("::") {
                    continue;
                }
                if matches!(owner, "self" | "static") {
                    self.enclosing_constant(from, name)
                } else {
                    self.member_constant(from, owner, name, m.start())
                }
            } else if let Some(q) = before.strip_suffix('.') {
                let q = q.trim_end();
                let owner = trailing_word(q);
                let path = q[..q.len() - owner.len()].trim_end();
                if lang != "Java" && (owner.is_empty() || path.ends_with('.')) {
                    continue;
                }
                match lang.as_str() {
                    "Java" => {
                        let Some(qualifier) = java_qualifier(q) else {
                            continue;
                        };
                        let at = q.len() - qualifier.len();
                        let Some((ty, res)) = self.target(from, qualifier, at, Accept::Types)
                        else {
                            continue;
                        };
                        if ty.kind != "enum" && qualifier.contains('.') {
                            continue;
                        }
                        let Some(member) = self.own_constant(ty, name) else {
                            continue;
                        };
                        let root = qualifier.split('.').next().unwrap_or_default().trim();
                        if !self.reads_at(at) || self.binds(from, root, at) {
                            continue;
                        }
                        if ty.kind == "enum"
                            && ty.id != from.id
                            && seen.insert((from.id.as_str(), ty.id.as_str()))
                        {
                            emit(self.relation(
                                from,
                                ty,
                                res,
                                "USES_TYPE",
                                "static member access",
                                at,
                                qualifier,
                            ));
                        }
                        Some((member, res))
                    }
                    "C#" => {
                        // A parameter, local, pattern variable, lambda
                        // parameter or field named like the type is the
                        // receiver, not the type.
                        let target = self.member_constant(from, owner, name, m.start());
                        let at = q.len() - owner.len();
                        if target.is_some() && (!self.reads_at(at) || self.binds(from, owner, at)) {
                            continue;
                        }
                        target
                    }
                    // A parameter or local named like the import hides it.
                    // The receiver must be code: a parameter or local of that
                    // name hides the import, and text the masker missed is no
                    // expression.
                    "Python" if !self.bindings().get(owner).is_some_and(|b| b.module) => continue,
                    _ if !self.reads_at(q.len() - owner.len()) => continue,
                    _ => self.imported_constant(owner, name),
                }
            } else {
                if lang == "PHP" {
                    continue;
                }
                // A resolved enum label is in the selector's namespace.
                // Even a same-named parameter cannot hide that member.
                let label = labels.get(&m.start());
                let enum_case = label
                    .and_then(Option::as_deref)
                    .and_then(|ty| self.java_enum_constant(from, ty, name, m.start()));
                let target = match lang.as_str() {
                    "Java" => match label {
                        // An enum can also declare ordinary static final fields.
                        // Only field declarations, never enum cases, appear in
                        // the scope reader's field map.
                        Some(_) => enum_case.or_else(|| {
                            self.enclosing_constant(from, name).filter(|(c, _)| {
                                java_fields
                                    .get(&c.source_start_byte)
                                    .is_some_and(|fields| fields.contains_key(name))
                            })
                        }),
                        None => self.enclosing_constant(from, name).or_else(|| {
                            let owner = imports.get(name)?.as_deref()?;
                            if self.binds(from, name, m.start()) {
                                return None;
                            }
                            self.java_enum_constant(from, owner, name, m.start())
                        }),
                    },
                    "C#" => self.enclosing_constant(from, name),
                    "Go" => self.package_constant(name),
                    _ => self.module_constant(name),
                };
                // A local binding in any scope around the use, read from the
                // parse tree, hides the constant; the tree is only parsed
                // for a file with a name that would otherwise resolve.
                if target.is_some() && enum_case.is_none() && !self.reads_at(m.start()) {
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
    // declares itself. A constant Owner only inherits is not resolved: no
    // edge.
    fn member_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<(&'a Symbol, &'static str)> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        Some((self.own_constant(ty, name)?, res))
    }

    fn java_enum_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<(&'a Symbol, &'static str)> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        if ty.kind != "enum" {
            return None;
        }
        Some((self.own_constant(ty, name)?, res))
    }

    // A bare name or PHP's `self::NAME` normally stops at the innermost
    // type. A Java enum constant's class body can also see its siblings.
    fn enclosing_constant(
        &self,
        from: &'a Symbol,
        name: &str,
    ) -> Option<(&'a Symbol, &'static str)> {
        let ty = innermost_type(&self.by_id, from)?;
        if let Some(c) = self.own_constant(ty, name) {
            return Some((c, "exact"));
        }
        if ty.language != "Java"
            || ty.kind != "class"
            || self
                .declared?
                .get(&(ty.id.as_str(), name))
                .is_some_and(|members| members.iter().any(|m| m.kind == "field"))
        {
            return None;
        }
        let owner = self.by_id.get(ty.container_id.as_str())?;
        if owner.kind != "enum" || self.own_constant(owner, &ty.name)?.id != ty.id {
            return None;
        }
        self.own_constant(owner, name).map(|c| (c, "exact"))
    }

    // The constant `ty` itself declares under `name`.
    fn own_constant(&self, ty: &Symbol, name: &str) -> Option<&'a Symbol> {
        let constants = self.constants.get(name)?;
        self.declared?
            .get(&(ty.id.as_str(), name))?
            .iter()
            .copied()
            .find(|m| constants.iter().any(|c| c.id == m.id))
    }

    // A bare Go name reads a constant of its own package.
    fn package_constant(&mut self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let dir = directory(&self.f.path);
        let test = self.f.path.ends_with("_test.go");
        let micros = self.budget.map(|(micros, _)| *micros);
        let budget = self.budget;
        let (files, packages) = (self.go_files?, self.go_packages?);
        let mut timed_out = Vec::new();
        let mut package = |path: &str| -> Option<String> {
            let file = *files.get(path)?;
            packages
                .borrow_mut()
                .entry(file.path.as_str())
                .or_insert_with(|| {
                    crate::syntax::local_bindings::go_package(file, micros).unwrap_or_else(|| {
                        // A parse out of time names no package: reported once.
                        timed_out.push(scope_timeout(&file.path, budget, "package constant reads"));
                        None
                    })
                })
                .clone()
        };
        let own = package(&self.f.path);
        let candidates: Vec<&'a Symbol> = match &own {
            Some(own) => self
                .constants
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|c| {
                    c.language == "Go"
                        && directory(&c.file_path) == dir
                        && (test || !c.file_path.ends_with("_test.go"))
                        && package(&c.file_path).as_deref() == Some(own.as_str())
                })
                .collect(),
            None => Vec::new(),
        };
        self.failures.extend(timed_out);
        let [first] = candidates[..] else {
            return None;
        };
        Some((
            first,
            if first.file_path == self.f.path {
                "exact"
            } else {
                "package"
            },
        ))
    }

    fn python_constant(
        &mut self,
        local: &str,
        attribute: Option<&str>,
    ) -> Option<(&'a Symbol, &'static str)> {
        let modules = self.modules;
        let file = self.f;
        let constants = self.constants;
        let (source, name) = if let Some(member) = attribute {
            if modules.python_receiver_rebound(&file.path, local) {
                return None;
            }
            let (module, name) = self
                .bindings()
                .get(local)?
                .python_member(local, Some(member))?;
            (modules.path(modules.resolve(&file.path, module)?.0), name)
        } else {
            (file.path.as_str(), local)
        };
        let (path, original) = modules.python_value(source, name)?;
        let resolution = if path == file.path {
            "exact"
        } else {
            "import_resolved"
        };
        unique(
            constants
                .get(original)?
                .iter()
                .copied()
                .filter(|s| s.file_path == path),
        )
        .map(|s| (s, resolution))
    }

    // A bare Python, JavaScript or TypeScript name reads a constant of its own module
    // or one it imports, directly or through re-exports.
    fn module_constant(&mut self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        if self.f.language == "Python" {
            return self.python_constant(name, None);
        }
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
        if self.f.language == "Python" {
            return self.python_constant(alias, Some(name));
        }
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

// Keep the full package or enclosing type in a Java enum access.
// A receiver such as get().Role is not a qualified type name.
fn java_qualifier(text: &str) -> Option<&str> {
    let mut prefix = text;
    loop {
        let start = prefix
            .trim_end_matches(|c: char| c == '$' || unicode_ident::is_xid_continue(c))
            .len();
        if start == prefix.len() {
            return None;
        }
        let Some(rest) = text[..start].trim_end().strip_suffix('.') else {
            return Some(&text[start..]);
        };
        prefix = rest.trim_end();
    }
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
        // A qualified argument keeps its qualifier, which the resolver binds
        // by namespace or not at all.
        for name in type_paths(args) {
            let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
            sites.push((offset, name.into(), "USES_TYPE", "type argument", true));
        }
    }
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

#[cfg(test)]
thread_local! {
    static TEMPLATE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Restores the substitutions of the template at `start` and returns the
// index after it.
fn template(text: &[u8], masked: &mut [u8], start: usize, depth: usize) -> usize {
    let mut i = start + 1;
    while i < text.len() {
        #[cfg(test)]
        TEMPLATE_STEPS.with(|s| s.set(s.get() + 1));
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
        // PHP-aware: heredoc and nowdoc bodies, multiline strings, comments
        // and text outside `<?php` are blank; attributes stay code.
        "PHP" => imports::php_code(text),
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
