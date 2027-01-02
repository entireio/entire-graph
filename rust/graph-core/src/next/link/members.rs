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
    let go_packages = go_reads::Packages::new(inv);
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
    let annotated = jvm_reads::annotations(inv, all);
    let annotations = annotated.as_ref().unwrap_or(all);
    let mut files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| policy::rules(&f.language).enabled)
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    // Go package reads are lazy and report a timeout at the first
    // consumer. Keep them on the ordered owner. The other files share
    // only immutable indexes and own their own scopes and diagnostics.
    let mut diagnostics: Vec<Vec<Diagnostic>> = files.iter().map(|_| Vec::new()).collect();
    let run =
        |i: usize, packages: Option<&go_reads::Packages<'a>>, emit: &mut dyn FnMut(Relation)| {
            let file = files[i];
            let mut rows = crate::incremental::rows(file, 4);
            if crate::incremental::replay(file, &mut rows, emit) {
                return Vec::new();
            }
            let mut pass = Pass::new(file, modules, all, annotations, &constants);
            pass.declared = Some(&declared);
            pass.go_packages = packages;
            pass.run(inv.scope_timeout.as_ref(), &mut |r| {
                crate::incremental::capture(&mut rows, emit, r)
            })
        };
    ordered::with_owner(
        &mut diagnostics,
        inv.workers,
        emit,
        |i| policy::rules(&files[i].language).reads == Reads::Package,
        |i, out, emit| *out = run(i, Some(&go_packages), emit),
        |i, out, emit| *out = run(i, None, emit),
    );
    failures.extend(diagnostics.into_iter().flatten());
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

// A file chooses one policy before its declarations are visited. Absence
// of a stage is distinct from a stage with an empty lookup result.
mod policy {
    use super::*;
    type Rules = MemberPolicy;
    include!(concat!(env!("OUT_DIR"), "/member_policy.rs"));
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Reads {
    #[default]
    None,
    Package,
    Namespace,
    Module,
    Enclosing,
    StaticImport,
    StaticOnly,
}

#[derive(Clone, Copy, Default)]
enum Payload {
    #[default]
    None,
    Declared(fn(&str) -> bool),
    Spans(fn(&str, &str, usize, &mut Vec<(usize, usize)>)),
}

type ImportLookup = for<'p, 'a> fn(
    &mut Pass<'p, 'a>,
    &str,
    &Candidates<'_, 'a>,
) -> Option<Option<MemberTarget<'a>>>;
type PathLookup = for<'p, 'a> fn(
    &mut Pass<'p, 'a>,
    &str,
    &str,
    &Candidates<'_, 'a>,
) -> Option<Option<MemberTarget<'a>>>;

#[derive(Clone, Copy, Default)]
struct MemberPolicy {
    enabled: bool,
    reads: Reads,
    constant: Option<fn(&File, &Symbol) -> bool>,
    mask: Option<fn(&str, &str) -> String>,
    import: Option<ImportLookup>,
    qualified: Option<PathLookup>,
    whole_path: bool,
    namespaced: bool,
    declared_fields: bool,
    payload: Payload,
    header: Option<(u8, u8)>,
    decoration: Option<Accept>,
    decoration_line: Option<fn() -> &'static crate::next::pattern::Regex>,
    attributes: Option<fn(&str, usize, &mut Vec<(usize, String)>)>,
    accept_annotation: Option<fn(&str, &str) -> bool>,
    suffix: Option<&'static str>,
    body: Option<fn(&str, &mut Vec<TypeSite>)>,
}

fn modifier(prefix: &str, word: &str) -> bool {
    prefix
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == word)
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
        let rules = policy::rules(&f.language);
        if rules.reads == Reads::Module {
            // The Python declaration walk emits only module constants as variables.
            for s in f.symbols.iter().filter(|s| s.kind == "variable") {
                result.entry(s.name.as_str()).or_default().push(s);
            }
            continue;
        }
        let Some(candidate) = rules.constant else {
            continue;
        };
        let enums = jvm_reads::enum_owners(f);
        let candidates: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "field" | "class")
                    && enums.contains(s.container_id.as_str())
                    || matches!(s.kind.as_str(), "variable" | "field" | "constant")
                        && s.language == f.language
                        && candidate(f, s)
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

/// A name lookup narrowed to the symbol kinds and scope of one use.
struct Candidates<'s, 'a> {
    from: &'s Symbol,
    all: &'s ByName<'a>,
    accept: fn(&Symbol) -> bool,
}

impl<'a> Candidates<'_, 'a> {
    fn imported(&self, member: &str, within: impl Fn(&Symbol) -> bool) -> Option<MemberTarget<'a>> {
        unique(self.all.get(member)?.iter().copied().filter(|to| {
            (self.accept)(to)
                && signature::compatible(self.from, to)
                && to.id != self.from.id
                && within(to)
        }))
        .map(|to| (to, "import_resolved"))
    }
}

type TypeSite = (usize, String, &'static str, &'static str, bool);
type MemberTarget<'a> = (&'a Symbol, &'static str);
type Seen<'a> = HashSet<(&'a str, &'a str)>;

struct Pass<'p, 'a> {
    policy: MemberPolicy,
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
    fields: Option<Option<crate::syntax::field_types::Fields>>,
    // The declarations above by each name they declare, as (name start,
    // index), built once.
    field_index: HashMap<&'a str, Vec<(usize, usize)>>,
    // Field and property symbols by (container ID, name), built once.
    members: Option<HashMap<(&'a str, &'a str), &'a Symbol>>,
    // Every declared member by (container ID, name).
    declared: Option<&'p HashMap<(&'a str, &'a str), Vec<&'a Symbol>>>,
    go_packages: Option<&'p go_reads::Packages<'a>>,
    scopes: Option<Option<std::sync::Arc<crate::syntax::lexical::Scopes>>>,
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
        let policy = policy::rules(&f.language);
        let masked = policy
            .mask
            .map_or_else(|| resolver::masked(&text), |mask| mask(&f.path, &text));
        let mut lines = vec![0];
        lines.extend(
            text.bytes()
                .enumerate()
                .filter(|p| p.1 == b'\n')
                .map(|p| p.0 + 1),
        );
        Self {
            policy,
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
        self.bindings.get_or_insert_with(|| {
            let mut bindings = imports::scan(self.f, &self.text, self.modules, &mut |_| {});
            if self.policy.reads == Reads::Module {
                bindings.retain(|_, binding| binding.python_top_level);
            }
            bindings
        })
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
            let hidden = crate::syntax::local_bindings::scope(self.f, micros);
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
                    for (i, n) in declarations.names() {
                        if let Some(name) = text(&n) {
                            self.field_index.entry(name).or_default().push((n.start, i));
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
                fields
                    .types(i)
                    .filter_map(|r| Some((r.start, text(&r)?)))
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
        if self.policy.reads != Reads::Enclosing {
            return self.hides(at);
        }
        self.csharp_binds(name, at)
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
    ) -> Option<MemberTarget<'a>> {
        let php = self.policy.namespaced;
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
        let candidates = Candidates {
            from,
            all,
            accept: ok,
        };
        if leaf == spelling {
            if let Some(found) = self.through_import(leaf, &candidates) {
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
            if let Some(qualified) = self.policy.qualified {
                if let Some(found) = qualified(self, spelling, leaf, &candidates) {
                    return found;
                }
            }
            // A qualified Java or C# name resolves by its package,
            // namespace or enclosing type, or not at all.
            if self.policy.whole_path {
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
            let file = self.f;
            let path = file.path.as_str();
            let reads = self.policy.reads;
            let binding = self.bindings().get(root)?;
            if reads == Reads::Module && binding.module {
                return candidates
                    .imported(leaf, |to| binding.resolved.contains(to.file_path.as_str()));
            }
            if reads == Reads::Namespace && (binding.module || binding.js_namespace) {
                return javascript_reads::namespace(binding, path, leaf, &candidates);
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
        name: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        (self.policy.import?)(self, name, candidates)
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
        let names = if self.policy.declared_fields {
            self.declared_types(s)
                .into_iter()
                .flat_map(type_paths)
                .collect()
        } else if let Some((_, ty)) = s.signature.trim().split_once(char::is_whitespace) {
            type_paths(ty)
        } else {
            return;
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
        match self.policy.payload {
            Payload::Spans(scan) => scan(&s.kind, masked, start, &mut found),
            Payload::Declared(accept) if accept(&s.kind) => {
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
            let names: Vec<&str> = if self.policy.namespaced {
                php_reads::type_names(text)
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
        let Some((open, close)) = self.policy.header else {
            return;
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
        let Some(accept) = self.policy.decoration else {
            return;
        };
        let Some((from, to)) = self.decoration(s) else {
            return;
        };
        let region = self.masked[from..to].to_owned();
        let mut names: Vec<(usize, String)> = Vec::new();
        if let Some(attributes) = self.policy.attributes {
            attributes(&region, from, &mut names);
        } else {
            for c in
                re!(r"@(?:[a-z]+:)?([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)").captures_iter(&region)
            {
                let Some(c_group1) = c.get(1) else {
                    continue;
                };
                let n = c_group1;
                if self
                    .policy
                    .accept_annotation
                    .is_some_and(|accept| !accept(n.as_str(), &region[n.end()..]))
                {
                    continue;
                }
                let spelling: String = n.as_str().split_whitespace().collect();
                names.push((from + n.start(), spelling));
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
            if let Some(suffix) = self.policy.suffix {
                let long = format!("{spelling}{suffix}");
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
        let whole = self.policy.decoration_line.map_or_else(
            || re!(r"^\s*(?:@[\w.:]+(?:\s*\([^()]*\))?\s*)+$"),
            |line| line(),
        );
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
        let mut sites = Vec::new();
        if let Some(scan) = self.policy.body {
            scan(&self.masked, &mut sites);
        }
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
        let reads = self.policy.reads;
        if reads == Reads::None || self.constants.is_empty() {
            return;
        }
        // Local names that import a constant under another name.
        let aliases = if reads == Reads::Module {
            self.python_aliases()
        } else if reads == Reads::Namespace {
            self.script_aliases()
        } else {
            HashSet::new()
        };
        let java = (reads == Reads::StaticImport).then(|| self.java_constants());
        let masked = std::mem::take(&mut self.masked);
        let mut cursor = owners.cursor();
        let mut seen = HashSet::new();
        for m in re!(r"\$?[A-Za-z_]\w*").find_iter(&masked) {
            let name = m.as_str();
            if name.starts_with('$')
                || !(self.constants.contains_key(name)
                    || aliases.contains(name)
                    || reads == Reads::Module && masked[..m.start()].trim_end().ends_with('.'))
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
                    && reads == Reads::StaticOnly
                || bytes.get(m.end()) == Some(&b'\\')
                || before.ends_with('\\')
                || before.ends_with("->")
                || before.ends_with("?.")
            {
                continue;
            }
            let Some(mut from) = cursor.at(m.start()) else {
                if reads == Reads::Namespace {
                    self.script_file_read(before, name, m.start(), &mut seen, emit);
                }
                continue;
            };
            // The name a declaration declares, such as a field named like a constant.
            if from.name == name && name_offset(self.f, from) == m.start() {
                continue;
            }
            let target = if let Some(q) = before.strip_suffix("::") {
                if reads != Reads::StaticOnly {
                    continue;
                }
                self.php_constant(from, q, name, m.start())
            } else if let Some(q) = before.strip_suffix('.') {
                let q = q.trim_end();
                let owner = trailing_word(q);
                let path = q[..q.len() - owner.len()].trim_end();
                if reads != Reads::StaticImport && (owner.is_empty() || path.ends_with('.')) {
                    continue;
                }
                match reads {
                    Reads::StaticImport => {
                        self.java_qualified_constant(from, q, name, &mut seen, emit)
                    }
                    Reads::Enclosing => {
                        self.csharp_constant(from, owner, name, q.len() - owner.len(), m.start())
                    }
                    // A parameter or local named like the import hides it.
                    // The receiver must be code: a parameter or local of that
                    // name hides the import, and text the masker missed is no
                    // expression.
                    Reads::Module if !self.bindings().get(owner).is_some_and(|b| b.module) => {
                        continue
                    }
                    _ if !self.reads_at(q.len() - owner.len()) => continue,
                    _ => self.imported_constant(owner, name),
                }
            } else if let Some(java) = &java {
                from = self.java_constant_owner(from, name);
                self.java_bare_constant(from, name, m.start(), java)
            } else {
                let target = match reads {
                    Reads::StaticOnly => continue,
                    Reads::Enclosing => self.enclosing_constant(from, name),
                    Reads::Package => self.package_constant(name),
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
    // declares itself. A constant Owner only inherits is not resolved: no
    // edge.
    fn member_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<MemberTarget<'a>> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        Some((self.own_constant(ty, name)?, res))
    }

    // A bare name or PHP's `self::NAME` normally stops at the innermost
    // type. A Java enum constant's class body can also see its siblings.
    fn enclosing_constant(&self, from: &'a Symbol, name: &str) -> Option<MemberTarget<'a>> {
        let ty = innermost_type(&self.by_id, from)?;
        if let Some(c) = self.own_constant(ty, name) {
            return Some((c, "exact"));
        }
        if policy::rules(&ty.language).reads == Reads::StaticImport {
            return self.java_sibling_constant(ty, name);
        }
        None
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

    // A bare Python, JavaScript or TypeScript name reads a constant of its own module
    // or one it imports, directly or through re-exports.
    fn module_constant(&mut self, name: &str) -> Option<MemberTarget<'a>> {
        if self.policy.reads == Reads::Module {
            return self.python_constant(name, None);
        }
        self.script_constant(name)
    }

    // `alias.NAME`: a Go package or a JavaScript namespace import.
    fn imported_constant(&mut self, alias: &str, name: &str) -> Option<MemberTarget<'a>> {
        let file = self.f;
        let path = file.path.as_str();
        if self.policy.reads == Reads::Module {
            return self.python_constant(alias, Some(name));
        }
        let go = self.policy.reads == Reads::Package;
        let candidates = self.constants.get(name)?;
        let binding = self.bindings().get(alias)?;
        if !go && (!(binding.module || binding.js_namespace) || binding.external_package()) {
            return None;
        }
        unique(candidates.iter().copied().filter(|c| {
            (if go {
                policy::rules(&c.language).reads == Reads::Package
            } else {
                js(&c.language)
            }) && c.file_path != path
                && binding.matches(path, &c.file_path)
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

// Each path of a type expression whose last segment can name a declared
// type, spelled whole. A path rooted in a standard library, such as
// `std::ops::Range`, names no repository type.
fn type_paths(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for m in
        re!(r"[A-Za-z_][A-Za-z0-9_]*(?:\s*(?:\.|::|\\)\s*[A-Za-z_][A-Za-z0-9_]*)*").find_iter(text)
    {
        let path = m.as_str();
        let root = path
            .split(['.', ':', '\\'])
            .next()
            .unwrap_or_default()
            .trim();
        let leaf = path
            .rsplit(['.', ':', '\\'])
            .next()
            .unwrap_or_default()
            .trim();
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

#[path = "../lang/javascript/jsx_members.rs"]
mod jsx;

#[path = "../lang/jvm/constant_lookup.rs"]
mod jvm_constant_lookup;
use self::jvm_constant_lookup::java_qualifier;

#[path = "../lang/dotnet/constant_lookup.rs"]
mod dotnet_constant_lookup;
use self::dotnet_constant_lookup::csharp_type_arguments;

#[path = "../lang/javascript/constant_lookup.rs"]
mod javascript_constant_lookup;
use self::javascript_constant_lookup::{mask_regexps, template_expressions};

#[path = "../lang/php/member_reads.rs"]
mod php_reads;

#[path = "../lang/swift/member_reads.rs"]
mod swift_reads;

#[path = "../lang/dotnet/member_reads.rs"]
mod dotnet_reads;

#[path = "../lang/jvm/member_reads.rs"]
mod jvm_reads;

#[path = "../lang/javascript/member_reads.rs"]
mod javascript_reads;

#[path = "../lang/python/member_reads.rs"]
mod python_reads;

#[path = "../lang/go/member_reads.rs"]
mod go_reads;

#[path = "../lang/rust/member_reads.rs"]
mod rust_reads;

#[cfg(test)]
#[path = "../../edges/members/tests.rs"]
mod tests;

#[cfg(test)]
thread_local! {
    static TEMPLATE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
use javascript_constant_lookup::template;
