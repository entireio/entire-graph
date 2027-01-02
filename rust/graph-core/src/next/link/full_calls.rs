//! Full profile call resolution. Unlike the shallow scanner this keeps
//! ambiguous, name-only and external callees, together with their evidence.
use super::*;
use std::collections::BTreeMap;

#[path = "full_calls/direct.rs"]
mod direct;
#[path = "full_calls/hierarchy.rs"]
mod hierarchy;
#[path = "full_calls/scope_chain.rs"]
mod scope_chain;
pub(super) use hierarchy::{has_bases, strip_generics};

pub(in crate::edges) use scope_chain::CsharpTrees;
#[path = "../lang/scripting/lua_direct.rs"]
mod lua_direct;
#[path = "full_calls/nominal.rs"]
mod nominal;
#[path = "../lang/c_family/messages.rs"]
mod objc;
#[path = "../lang/python/receivers.rs"]
mod python_calls;
#[path = "full_calls/receivers.rs"]
mod receivers;
pub(super) use receivers::rust_pointer_method;
#[path = "../lang/rust/direct_lookup.rs"]
mod rust_direct;
#[path = "../lang/ruby/self_class.rs"]
mod self_class;

#[path = "../lang/data/bindings.rs"]
pub(super) mod sql;
pub(in crate::edges) use self::direct::{FromImports, PythonStars};
pub(in crate::edges) use receivers::scala::Parents as ScalaTypes;
pub(in crate::edges) use receivers::{php_mask, rank, ZigSites};
#[path = "full_calls/variables.rs"]
pub(super) mod variables;

#[derive(Default)]
pub(super) struct Index<'a> {
    declared: receivers::Declarations<'a>,
    bases: HashMap<&'a str, Vec<hierarchy::Base<'a>>>,
    unsettled_java: Vec<&'a str>,
    overrides: Vec<(&'a str, &'a str)>,
    other_named: ByName<'a>,
    pub(super) methods: HashMap<&'a str, HashMap<&'a str, &'a Symbol>>,
    fields: HashMap<&'a str, HashMap<&'a str, &'a Symbol>>,
    parent: HashMap<&'a str, &'a str>,
    python_multiple_bases: HashSet<&'a str>,
    ruby: self_class::Classes<'a>,
    scala: receivers::scala::Dispatch<'a>,
    children: HashMap<&'a str, Vec<&'a str>>,
    // Every resolved supertype, interfaces included, in declaration order.
    pub(super) supers: HashMap<&'a str, Vec<&'a str>>,
    // Types whose methods dispatch to implementations: declared interfaces
    // and Python protocols or abstract base classes.
    interfaces: HashSet<&'a str>,
    returns: HashMap<&'a str, HashMap<&'a str, Vec<String>>>,
    swift: HashMap<&'a str, crate::syntax::swift_receivers::Facts>,
    swift_fields: ByName<'a>,
    swift_cases: HashMap<&'a str, HashMap<String, String>>,
    php_properties: HashMap<&'a str, HashMap<String, String>>,
    properties: HashMap<&'a str, HashMap<String, String>>,
    cpp_namespaces: HashMap<&'a str, Vec<(usize, String)>>,
    objc: objc::Methods<'a>,
}

impl Index<'_> {
    fn kotlin_facts(
        &self,
        file: &File,
    ) -> Option<std::sync::Arc<crate::syntax::kotlin_members::Facts>> {
        crate::syntax::kotlin_members::shared(file).cloned()
    }
}

fn evidence(r: &mut Relation, from: &Symbol, kind: &str, detail: &str) {
    r.evidence.push(Evidence::new(
        kind,
        &from.file_path,
        from.start_line,
        from.end_line,
        detail,
    ))
}

fn external(
    from: &Symbol,
    module: &str,
    member: &str,
    detail: &str,
    emit: &mut dyn FnMut(Relation),
) {
    let module = module.trim().trim_matches(['\'', '"']);
    if module.is_empty() || module.starts_with('.') || member.is_empty() {
        return;
    }
    let target = format!(
        "external:symbol:{}.{member}",
        module.strip_suffix('/').unwrap_or(module)
    );
    external_call(from, target, detail, emit);
}

fn external_call(from: &Symbol, to_id: String, detail: &str, emit: &mut dyn FnMut(Relation)) {
    let mut r = Relation {
        from_id: from.id.clone(),
        to_id,
        kind: "CALLS".into(),
        confidence: 0.78,
        reason: "call expression resolved to imported external symbol".into(),
        relation_scope: "external".into(),
        resolution: "import_external".into(),
        target_kind: "external".into(),
        ..Default::default()
    };
    evidence(&mut r, from, "imported_call_site", detail);
    emit(r)
}

// A PHP function import applies only to bare calls. Use the masked source
// so a comment between a receiver operator and the name cannot hide it.
pub(super) fn php_bare_call(text: &str, site: usize) -> bool {
    let prefix = text[..site].trim_end();
    !prefix.ends_with(['\\', '$'])
        && !prefix.ends_with("->")
        && !prefix.ends_with("::")
        && text.as_bytes().get(site) != Some(&b'$')
        && !prefix
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("new"))
}

fn jvm(language: &str) -> bool {
    matches!(language, "Kotlin" | "Java" | "Groovy" | "Scala" | "Clojure")
}

fn native(language: &str) -> bool {
    matches!(language, "C" | "C++" | "Objective-C" | "Objective-C++")
}

// Same-family languages: a candidate of one of them is preferred.
pub(super) fn compatible(source: &str, target: &str) -> bool {
    source == target
        || (js(source) && js(target))
        || (jvm(source) && jvm(target))
        || matches!(
            (source, target),
            ("C#" | "F#", "C#" | "F#")
                | ("Bash" | "Zsh", "Bash" | "Zsh")
                | ("Clojure" | "ClojureScript", "Clojure" | "ClojureScript")
                | ("Swift", "Objective-C" | "C" | "C++")
                | ("Objective-C", "Swift" | "C")
        )
}

// Whether a file of the target language can be the module an import names,
// asked of a unique path match; both are classified file languages. Beyond
// its own family, a listed importer loads only the languages its arm names,
// so a same-named file in any other language is a different module. An
// importer not listed keeps every path match.
pub(super) fn importable(source: &str, target: &str) -> bool {
    compatible(source, target)
        || match source {
            // Native extension modules, cgo and Clang modules.
            "Python" | "Go" | "Swift" => native(target),
            _ => !js(source) && !jvm(source),
        }
}

impl Calls<'_> {
    pub(super) fn scan_profile(
        &self,
        index: Option<&Index<'_>>,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        prepared: Option<&resolver::Prepared>,
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.is_none() && self.source.language == "Python" && !self.bindings.is_empty() {
            self.dotted(None, &python::mask(block), emit);
        }
        if let Some(owner) = from.filter(|_| self.source.language == "Java") {
            self.java_qualified_constructors(owner, block, offset, index.is_some(), emit);
        }
        let Some(index) = index else {
            return self.scan(from, block, offset, emit);
        };
        let lang = self.source.language.as_str();
        if from.is_none() && js(lang) {
            self.commonjs_top_level(index, block, emit);
        }
        if matches!(lang, "C" | "C++" | "Go") {
            return self.scan(from, block, offset, emit);
        }
        let typed = from.and_then(|from| self.rust_typed_paths(from, block, offset));
        let direct = |emit: &mut dyn FnMut(Relation)| {
            let prepared = if typed.is_some() { None } else { prepared };
            let block = typed.as_deref().unwrap_or(block);
            if lang == "Python" {
                self.python_calls(index, from, block, offset, emit);
            } else {
                self.direct(index, from, block, offset, prepared, emit);
            }
        };
        let Some(from) = from else {
            return direct(emit);
        };
        scan_with_async(
            from,
            block,
            offset,
            self.sites,
            direct,
            |name, offsets| {
                let sites = self.scoped_use(Some(from), name).map(|s| s.at(offsets));
                self.targets_at(Some(from), name, false, sites.as_ref())
            },
            emit,
        );
    }

    /// Receiver calls outside every declaration, credited to the file. `top`
    /// is the file's source with every declaration blanked in place, so its
    /// offsets are file offsets. The scan runs as a caller with an empty id,
    /// the key syntax scopes give the top level, and its edges leave from
    /// the file like every other top-level call. `seen` holds the kinds and
    /// targets the file already calls, which are not repeated.
    pub(super) fn top_level_receivers(
        &self,
        index: &Index<'_>,
        top: &str,
        at: usize,
        seen: &HashSet<(String, String)>,
        emit: &mut dyn FnMut(Relation),
    ) {
        // `at` places the caller in the file, for the namespace and `use`
        // scope a PHP section is resolved in.
        let file = Symbol {
            file_path: self.source.path.as_str().into(),
            language: self.source.language.as_str().into(),
            source_start_byte: at,
            ..Default::default()
        };
        self.receivers(index, &file, top, 0, &mut |mut r| {
            if !r.from_id.is_empty() {
                return emit(r);
            }
            // Only calls: field and member accesses need a declaration.
            if !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
                || seen.contains(&(r.kind.clone(), r.to_id.clone()))
            {
                return;
            }
            r.from_id = self.source.id.clone();
            let detail = r.evidence.first().map(|e| e.detail.clone());
            r.evidence.clear();
            self.call_site(&mut r, None, detail.as_deref().unwrap_or_default());
            emit(r)
        });
    }

    pub(super) fn call_site(&self, r: &mut Relation, from: Option<&Symbol>, name: &str) {
        if let Some(from) = from {
            evidence(r, from, "call_site", name)
        } else {
            r.evidence.push(Evidence::new(
                "top_level_call_site",
                &self.source.path,
                0,
                0,
                name,
            ));
            r.confidence = r.confidence.min(0.8);
            r.reason = "top-level call expression resolved to symbol".into();
        }
    }

    // PHP imports bind types independently of functions. Resolve explicit
    // constructors in both profiles before passing bare calls to the scanner.
    pub(super) fn php_names<'b>(
        &self,
        from: Option<&Symbol>,
        block: &'b str,
        full: bool,
        emit: &mut dyn FnMut(Relation),
        mut tokens: Option<&mut scip::Tokens>,
    ) -> BTreeMap<&'b str, bool> {
        let masked = receivers::php_mask(block);
        let (functions, mut constructors) = resolver::scan_php_names(block, &masked);
        // Parentheses are optional when there are no arguments. Require a
        // complete literal type followed by an expression delimiter, so
        // dynamic names like new Item::$class never bind the prefix.
        for cap in re!(r"(?i)\bnew\s+(\\?[A-Z_]\w*(?:\\[A-Z_]\w*)*)\s*(?:[;,)\]]|\?>|$)")
            .captures_iter(&masked)
        {
            let Some(cap_group1) = cap.get(1) else {
                continue;
            };
            let site = cap_group1;
            let spelling = &block[site.range()];
            if !spelling.eq_ignore_ascii_case("class") {
                constructors.insert((spelling, site.start()));
            }
        }
        // A top-level block covers the whole file. Resolve each occurrence
        // before deduplicating names shared by multiple namespace blocks.
        let mut seen = HashSet::new();
        let mut names = BTreeMap::new();
        let mut imported = HashSet::new();
        for (name, site, kind) in constructors
            .into_iter()
            .map(|(n, i)| (n, i, "CONSTRUCTS"))
            .chain(functions.into_iter().map(|(n, i)| (n, i, "CALLS")))
        {
            let at = from.map_or(site, |s| s.source_start_byte);
            let to = if kind == "CONSTRUCTS" {
                let type_imports::Choice::Bound(to) =
                    self.type_imports.php_type(self.source, at, name)
                else {
                    continue;
                };
                to
            } else {
                let Some(spec) = self
                    .type_imports
                    .php_function_import(&self.source.path, at, name)
                else {
                    if let Some(tokens) = &mut tokens {
                        if php_bare_call(&masked, site) {
                            tokens.push(name, site);
                        }
                    }
                    names.insert(name, false);
                    continue;
                };
                // Do not send a qualified use back to direct name resolution:
                // it would see the same import without the site's qualifier.
                if !php_bare_call(&masked, site) {
                    continue;
                }
                let first = imported.insert((name, spec));
                if (!first && self.sites.is_none()) || self.skip_name(from, name, block) {
                    continue;
                }
                let Some(to) = self.modules.php_function(spec) else {
                    if !first {
                        continue;
                    }
                    if let (Some(from), Some(path)) =
                        (from.filter(|_| full), imports::php_function_path(spec))
                    {
                        if let Some((namespace, member)) = path.rsplit_once('\\') {
                            external(from, namespace, member, name, emit);
                        } else {
                            external_call(from, format!("external:symbol:{path}"), name, emit);
                        }
                    }
                    continue;
                };
                to
            };
            if self.skip_name(from, name, block) || from.is_some_and(|s| s.id == to.id) {
                continue;
            }
            let first = seen.insert((name, &to.id));
            if !first && self.sites.is_none() {
                continue;
            }
            let mut relation = self.php_target(from, name, to, kind);
            if let Some(sites) = self.sites {
                let terminal = name.rsplit('\\').next().unwrap_or_default();
                sites.token(
                    &relation,
                    terminal,
                    from.map_or(0, |s| s.source_start_byte) + site + name.len() - terminal.len(),
                );
            }
            if !first {
                continue;
            }
            if full {
                if let Some(from) = from {
                    evidence(&mut relation, from, "call_site", name);
                } else {
                    let line = self.line_starts.partition_point(|&start| start <= site);
                    relation.evidence.push(Evidence::new(
                        "top_level_call_site",
                        &self.source.path,
                        line,
                        line,
                        name,
                    ));
                }
            }
            emit(relation);
        }
        names
    }

    fn php_target(&self, from: Option<&Symbol>, name: &str, to: &Symbol, kind: &str) -> Relation {
        // An unqualified global class in this file needs no import
        // resolution. Keep the ordinary direct call's exact confidence.
        let local = kind == "CONSTRUCTS"
            && to.file_path == self.source.path
            && name.eq_ignore_ascii_case(&to.name)
            && self
                .type_imports
                .namespace(&to.file_path, to.source_start_byte)
                .is_empty();
        let (confidence, reason, scope, resolution) = if local {
            (0.92, call_forms::local_reason("PHP", to), "file", "exact")
        } else {
            (
                0.86,
                "direct call expression resolved through import path",
                "module",
                "import_resolved",
            )
        };
        Relation {
            from_id: from.map_or(&self.source.id, |s| &s.id).clone(),
            to_id: to.id.clone(),
            kind: kind.into(),
            confidence: if from.is_some() { confidence } else { 0.8 },
            reason: if from.is_some() {
                reason
            } else {
                "top-level call expression resolved to symbol"
            }
            .into(),
            relation_scope: scope.into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            ..Default::default()
        }
    }

    // Multiple occurrences with the same argument and terminal name can
    // contribute to one fact, even if they construct different types or
    // include a bare call bound through a separate function import.
    pub(super) fn php_flow_targets(
        &self,
        from: &Symbol,
        name: &str,
        offsets: &[usize],
        masked: &str,
    ) -> Vec<Relation> {
        let mut targets = Vec::new();
        let mut direct = false;
        let mut seen = HashSet::new();
        for &site in offsets {
            if let Some(start) = resolver::php_constructor_start(masked.as_bytes(), site) {
                let Some(spelling) = masked.get(start..site + name.len()) else {
                    continue;
                };
                let type_imports::Choice::Bound(to) =
                    self.type_imports
                        .php_type(self.source, from.source_start_byte, spelling)
                else {
                    continue;
                };
                if seen.insert(&to.id) {
                    targets.push(self.php_target(Some(from), spelling, to, "CONSTRUCTS"));
                }
            } else if php_bare_call(masked, site)
                || self
                    .type_imports
                    .php_function_import(&self.source.path, from.source_start_byte, name)
                    .is_none()
            {
                direct = true;
            }
        }
        if direct {
            targets.extend(self.targets_at(Some(from), name, true, None));
        }
        targets
    }

    fn direct(
        &self,
        index: &Index<'_>,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        prepared: Option<&resolver::Prepared>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = self.source.language.as_str();
        let id = from.map_or(&self.source.id, |s| &s.id);
        let template = (lang == "Rust")
            .then(|| modules::mask_codegen(block))
            .flatten();
        let ruby = (lang == "Ruby").then(|| ruby::mask(block));
        let zig_mask = (lang == "Zig")
            .then(|| self.zig_mask(block, offset))
            .flatten();
        let swift_mask = index
            .swift
            .get(self.source.path.as_str())
            .and_then(|facts| facts.mask_closure_calls(block, offset));
        let lua = (lang == "Lua").then(|| lua_direct::mask(block)).flatten();
        let nested = (lang == "R")
            .then(|| bind::rules(lang).mask)
            .flatten()
            .and_then(|mask| mask(self, block, offset));
        let original = block;
        let block = ruby
            .as_deref()
            .or(swift_mask.as_deref())
            .or(template.as_deref())
            .or(zig_mask.as_deref())
            .or(lua.as_deref())
            .or(nested.as_deref())
            .unwrap_or(block);
        let inner = from
            .filter(|_| lang == "Rust")
            .and_then(|f| self.rust_inner_mask(f, block, offset));
        let block = inner.as_deref().unwrap_or(block);
        let julia_mask = (lang == "Julia").then(|| julia::mask(block));
        let mut sites = matches!(lang, "Svelte" | "Astro").then(BTreeMap::new);
        let rust_sites = lang == "Rust" && from.is_some();
        let mut tokens =
            (self.sites.is_some() || rust_sites || lang == "Lua").then(scip::Tokens::default);
        // Prefix forms are collected by call_forms below. In (lazy-seq
        // (step x)), the suffix seq is not a parenthesized callee.
        let mut names = if julia_mask.is_some() || matches!(lang, "Clojure" | "ClojureScript") {
            std::collections::BTreeMap::new()
        } else if lang == "PHP" {
            self.php_names(from, block, true, emit, tokens.as_mut())
        } else if lang == "C#" {
            self.csharp_bare_names(from, block, tokens.as_mut())
        } else if lang == "Scala" {
            self.scala_names(
                block,
                offset,
                index.scala.consumed.get(self.source.path.as_str()),
                tokens.as_mut(),
            )
        } else {
            // These grammars have their own call syntax. Their dedicated
            // passes distinguish commands and forms from declarations.
            let bare = match lang {
                "SQL" | "Bash" | "Zsh" => None,
                _ => tokens.as_mut(),
            };
            if let Some(calls) = prepared.filter(|_| std::ptr::eq(original, block)) {
                calls.names(block, sites.as_mut(), bare)
            } else {
                resolver::scan_names_with_sites(
                    block,
                    false,
                    lang == "Dart",
                    false,
                    sites.as_mut(),
                    bare,
                )
            }
        };
        // A Zig call through a namespace path binds only to what the path
        // names, never to a bare name of its last segment. Its edge comes
        // first: the first edge to a target is the one kept. Nor is a method
        // call on a value whose type the tree decides a bare name: the
        // receiver pass binds it.
        let mut zig = vec![];
        call_forms::extend(
            lang,
            julia_mask.as_deref().unwrap_or(block),
            &mut names,
            tokens.as_mut(),
            &mut |at| match (lang == "Zig")
                .then(|| self.zig_call(offset + at))
                .flatten()
            {
                Some(zig_paths::Named::Unknown) if self.zig_typed_site(from, offset + at) => false,
                None | Some(zig_paths::Named::Unknown) => true,
                Some(zig_paths::Named::To(to)) => {
                    zig.push((to, at));
                    false
                }
                Some(_) => false,
            },
        );
        for (to, offsets) in zig_paths::targets(from, zig) {
            let mut r = self.zig_relation(from, to);
            self.call_site(&mut r, from, &to.name);
            if let Some(output) = self.sites {
                output.record_offsets(&r, &to.name, offset, offsets);
            }
            emit(r);
        }
        if let Some(from) = from {
            self.restore_local_calls(from, &mut names);
            // Inside the scope of a Kotlin parameter or local named like a
            // type, such as one of function type, `Name()` invokes that value
            // and constructs nothing. A name is dropped only when every call
            // site lies in such a scope.
            if lang == "Kotlin" && !names.is_empty() {
                let params =
                    signature::kotlin_parameters(signature::parameter_list(&from.signature));
                let facts = index.kotlin_facts(self.source);
                let visible = facts
                    .as_deref()
                    .map(|f| receivers::kotlin::visible(f, offset, block.len()))
                    .unwrap_or_default();
                let bound: Vec<&str> = names
                    .keys()
                    .copied()
                    .filter(|name| {
                        (params.iter().any(|p| p.1 == *name)
                            || visible.iter().any(|b| {
                                b.name == *name
                                    && b.kind != crate::syntax::kotlin_members::Kind::LocalFunction
                            }))
                            && self
                                .global
                                .get(*name)
                                .is_some_and(|s| s.iter().any(|s| is_type(s)))
                    })
                    .collect();
                if !bound.is_empty() {
                    let masked = resolver::masked(block);
                    // Only the scopes matter here, not the types.
                    let shadows = receivers::kotlin::shadows(
                        from,
                        self.source,
                        &masked,
                        offset,
                        &visible,
                        // Only whether a site is shadowed matters here.
                        None,
                        &Default::default(),
                        &Default::default(),
                        |name| bound.contains(&name),
                        &|_, _| String::new(),
                        &|_, _| String::new(),
                        &|ty, _| ty.to_owned(),
                    );
                    for name in bound {
                        // `Name(` or `Name<Args>(`.
                        let sites = match regex::Regex::new(&format!(
                            r"\b{}\s*(?:<[^<>()\n]*(?:<[^<>()\n]*>[^<>()\n]*)*>\s*)?\(",
                            regex::escape(name)
                        )) {
                            Ok(re) => re,
                            Err(error) => {
                                crate::next::pattern::failed(error);
                                continue;
                            }
                        };
                        let shadowed = |at: usize| {
                            shadows
                                .get(name)
                                .is_some_and(|s| s.iter().any(|s| s.range.contains(&at)))
                        };
                        let mut found = sites.find_iter(&masked).peekable();
                        if found.peek().is_some() && found.all(|m| shadowed(m.start())) {
                            names.remove(name);
                        }
                    }
                }
            }
        }
        let scope = julia_mask
            .as_deref()
            .filter(|_| !names.is_empty())
            .and_then(|masked| julia::Scope::new(from, block, masked, &self.source.symbols));
        if ruby.is_some() {
            ruby::suffixes(block, &mut names);
        }
        // Shell commands at the top level of a script are calls too.
        if matches!(lang, "Bash" | "Zsh") {
            shell::scan(block, &mut names, tokens.as_mut());
        }
        let rust;
        let mut rust_modules = BTreeMap::new();
        if lang == "Rust" && block.contains("::") {
            rust = resolver::masked(block);
            for c in re!(r"\b([a-z_]\w*)\s*::\s*<[^()\n]+>\s*\(").captures_iter(&rust) {
                let Some(name) = c.get(1) else {
                    continue;
                };
                if let Some(tokens) = &mut tokens {
                    tokens.push(name.as_str(), name.start());
                }
                names.insert(name.as_str(), false);
            }
            // Emit path calls before bare names: the first edge to a target
            // is the one kept, and a path names its module.
            if let Some(from) = from {
                rust_modules = self.rust_paths(from, &rust, offset, emit);
            }
        }
        if let Some(extra) = self
            .js
            .get(self.source.path.as_str())
            .and_then(|s| s.calls.get(id))
        {
            for name in extra {
                names.insert(name, false);
            }
        }
        let fixed_calls = bind::rules(lang).fixed_calls;
        let nested = from
            .filter(|_| lang == "Rust")
            .map(|from| self.rust_nested_calls(from, block, offset, emit))
            .unwrap_or_default();
        for (name, callback_only) in names {
            if nested.contains(name) {
                continue;
            }
            if js(lang) && name.contains('.') {
                self.namespace_call(from, name, &mut |mut r| {
                    if let Some(output) = self.sites {
                        if let Some(offsets) = self
                            .js
                            .get(self.source.path.as_str())
                            .and_then(|scan| scan.call_sites.as_ref())
                            .and_then(|owners| owners.get(id))
                            .and_then(|names| names.get(name))
                        {
                            output.record_offsets(
                                &r,
                                name.rsplit('.').next().unwrap_or_default(),
                                0,
                                offsets.iter().copied(),
                            );
                        }
                    }
                    self.call_site(&mut r, from, name);
                    emit(r)
                });
                continue;
            }
            if let (Some(select), Some(caller)) = (fixed_calls, from) {
                if self.emit_fixed_calls(select, caller, name, block, offset, emit) {
                    continue;
                }
            }
            // A nested class declaration is not itself a call. A parsed
            // Scala new expression in the same block is a separate use.
            if self.skip_name(from, name, block)
                && !matches!(
                    &self.source.call_exclusions,
                    crate::syntax::call_sites::Exclusions::ScalaCalls(facts)
                        if facts.constructor_sites(name, offset..offset + block.len()).next().is_some()
                )
            {
                if let Some(r) = self.recursion(from, name, block, offset) {
                    emit(r);
                }
                continue;
            }
            if let (Some(scope), Some(from)) = (&scope, from) {
                if flows::params(from).contains(name) {
                    continue;
                }
                match scope.resolution(name, self.file.get(name).map_or(&[][..], Vec::as_slice)) {
                    julia::Resolution::Generic => {}
                    julia::Resolution::Blocked => continue,
                    julia::Resolution::Method(to) => {
                        let mut r = resolved_call(
                            from,
                            to,
                            0.92,
                            call_forms::local_reason(lang, to),
                            "file",
                            "exact",
                        );
                        evidence(&mut r, from, "call_site", name);
                        if let Some(output) = self.sites {
                            julia::record(
                                self.source,
                                output,
                                std::slice::from_ref(&r),
                                name,
                                offset,
                                block,
                            );
                        }
                        emit(r);
                        continue;
                    }
                }
            }
            let shadowed = self.stores.pinia(name);
            let mut targets = if shadowed && self.scoped_use(from, name).is_none() {
                // Resolve the local spelling even for a renamed import.
                self.bound_targets(from, name, false, None, Some(name))
            } else {
                self.targets(from, name, false)
            };
            if lang == "Julia" {
                if let Some(caller) = from {
                    julia::filter(self.source, caller, self.file.get(name), &mut targets);
                }
            }
            if lang == "Lua" {
                if let ([target], Some(tokens)) = (targets.as_mut_slice(), tokens.as_mut()) {
                    if !self.lua_direct_sites(block, offset, name, target, tokens) {
                        continue;
                    }
                }
            }
            if rust_sites {
                if let ([target], Some(tokens)) = (targets.as_slice(), tokens.as_mut()) {
                    if !self.rust_direct_sites(block, offset, name, target, tokens, &rust_modules) {
                        continue;
                    }
                }
            }
            if targets.is_empty() && !shadowed {
                // A Java static import of a workspace class that gave no edge
                // left the call to the name-only path: no external edge.
                let workspace_java =
                    |b: &&imports::Binding<'_>| lang == "Java" && !b.resolved.is_empty();
                if let (Some(from), Some(binding)) =
                    (from, self.bindings.get(name).filter(|b| !workspace_java(b)))
                {
                    for module in &binding.raw {
                        external(from, module, name, name, &mut |edge| {
                            if let (Some(output), Some(tokens)) = (self.sites, &tokens) {
                                // A merged import cannot identify which module a
                                // particular argument or call belongs to.
                                if binding.raw.len() == 1 {
                                    if js(lang) {
                                        output.javascript(&edge, name, offset, tokens, None);
                                    } else {
                                        output.record(&edge, name, offset, tokens);
                                    }
                                }
                            }
                            emit(edge)
                        })
                    }
                }
            }
            if lang == "Scala" {
                index.scala.filter_direct(self, from, name, &mut targets);
            }
            if let (Some(output), Some(tokens)) = (self.sites, &tokens) {
                if let Some(scope) = self.scoped_use(from, name) {
                    let mut groups = HashMap::<_, Vec<usize>>::new();
                    let mut omitted = 0;
                    for &pos in tokens.offsets(name) {
                        if let Some(binding) = scope.binding_at(pos) {
                            groups.entry(binding).or_default().push(pos);
                        } else if !output.excluded(offset + pos) {
                            omitted += 1;
                        }
                    }
                    // Resolve once per distinct binding, not once per
                    // candidate/occurrence pair. Never create a new edge.
                    let known: HashMap<_, _> = targets.iter().map(|r| (&r.to_id, r)).collect();
                    for offsets in groups.into_values() {
                        let selected = scope.at(&offsets[..1]);
                        let mut found = false;
                        for candidate in self.targets_at(from, name, false, Some(&selected)) {
                            if let Some(target) = known.get(&candidate.to_id) {
                                if callback_only && target.kind == "CONSTRUCTS" {
                                    continue;
                                }
                                output.record_offsets(
                                    target,
                                    name,
                                    offset,
                                    offsets.iter().copied().filter(|&pos| {
                                        target.kind != "CONSTRUCTS" || !tokens.callback(pos)
                                    }),
                                );
                                found = true;
                            }
                        }
                        if !found {
                            omitted += offsets.len();
                        }
                    }
                    if let Some(first) = targets
                        .iter()
                        .find(|target| !callback_only || target.kind != "CONSTRUCTS")
                    {
                        output.omit(first, omitted);
                    }
                } else if lang == "Julia" {
                    julia::record(self.source, output, &targets, name, offset, block);
                } else {
                    for r in &targets {
                        if callback_only && r.kind == "CONSTRUCTS" {
                            continue;
                        }
                        if matches!(lang, "JavaScript" | "TypeScript") {
                            let target = self.file.get(name).and_then(|items| {
                                items.iter().copied().find(|sym| sym.id == r.to_id)
                            });
                            output.javascript(r, name, offset, tokens, target);
                        } else {
                            output.record(r, name, offset, tokens);
                        }
                    }
                }
            }
            for mut r in targets {
                if callback_only && r.kind == "CONSTRUCTS" {
                    continue;
                }
                self.call_site(&mut r, from, name);
                if let Some(offset) = sites.as_ref().and_then(|s| s.get(name)) {
                    let line = from.map_or(1, Symbol::relation_start) + offset;
                    if let Some(site) = r.evidence.last_mut() {
                        site.start_line = line;
                        site.end_line = line;
                    }
                }
                emit(r)
            }
        }
    }
}

// Measured exports identify candidate async calls first so the direct
// resolver can validate them before truncation. Keep the native relation
// order and leave unmeasured scans on their original streaming path.
pub(super) fn scan_with_async(
    from: &Symbol,
    block: &str,
    offset: usize,
    output: Option<&scip::Sites<'_>>,
    direct: impl FnOnce(&mut dyn FnMut(Relation)),
    mut targets: impl FnMut(&str, &[usize]) -> Vec<Relation>,
    emit: &mut dyn FnMut(Relation),
) {
    let Some(output) = output else {
        direct(emit);
        return async_calls(from, block, targets, emit);
    };
    let mut delayed = Vec::new();
    async_calls(
        from,
        block,
        |name, offsets| {
            let resolved = targets(name, offsets);
            for target in &resolved {
                output.expect_async(target, name, offset, offsets);
            }
            resolved
        },
        &mut |edge| delayed.push(edge),
    );
    if delayed.is_empty() {
        return direct(emit);
    }
    output.validate_async(|| direct(emit));
    delayed.into_iter().for_each(emit);
}

pub(super) fn async_calls(
    from: &Symbol,
    block: &str,
    mut targets: impl FnMut(&str, &[usize]) -> Vec<Relation>,
    emit: &mut dyn FnMut(Relation),
) {
    if ![
        "await",
        "go",
        "Promise.",
        "asyncio.gather",
        "tokio::spawn",
        "Task.Run",
    ]
    .iter()
    .any(|needle| block.contains(needle))
    {
        return;
    }
    let stripped = if from.language == "PHP" {
        php_mask(block)
    } else {
        resolver::masked(block)
    };
    let mut names = BTreeMap::<_, Vec<usize>>::new();
    for pattern in [
        re!(r"(?-u)\bawait\s+([A-Za-z_$][\w$]*)\s*\("),
        re!(r"(?-u)\bgo\s+([A-Za-z_]\w*)\s*\("),
        re!(
            r"\b(?:Promise\.all|Promise\.race|asyncio\.gather|tokio::spawn|Task\.Run)\s*\([^)]*?([A-Za-z_]\w*)\s*\("
        ),
    ] {
        for c in pattern.captures_iter(&stripped) {
            let Some(site) = c.get(1) else {
                continue;
            };
            if from.language == "PHP" && !php_bare_call(&stripped, site.start()) {
                continue;
            }
            let n = site.as_str();
            names
                .entry(n.strip_prefix('$').unwrap_or(n))
                .or_default()
                .push(site.start());
        }
    }
    for (name, offsets) in names {
        if name == from.name && !matches!(from.kind.as_str(), "test" | "task") {
            continue;
        }
        for mut r in targets(name, &offsets) {
            if r.kind == "CONSTRUCTS" {
                continue;
            }
            r.kind = "ASYNC_CALLS".into();
            r.confidence = r.confidence.min(0.85);
            r.reason = "async call site resolved to symbol".into();
            evidence(&mut r, from, "async_call_site", name);
            emit(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inventory(files: &[(&str, &str)], full: bool) -> Inventory {
        let mut inv = Inventory {
            full,
            key: "local/unit".into(),
            ..Default::default()
        };
        for &(path, text) in files {
            if path == "go.mod" || path.ends_with("/go.mod") {
                inv.manifests.insert(path.into(), text.as_bytes().to_vec());
                continue;
            }
            let mut f = File {
                id: format!("file:{path}"),
                path: path.into(),
                language: match extension(path) {
                    "py" | "pyi" | "" => "Python",
                    "go" => "Go",
                    "json" => "JSON",
                    "m" => "Objective-C",
                    "c" | "h" => "C",
                    "java" => "Java",
                    "rb" => "Ruby",
                    "rs" => "Rust",
                    "cs" => "C#",
                    "kt" => "Kotlin",
                    "dart" => "Dart",
                    "jl" => "Julia",
                    "js" | "mjs" | "cjs" => "JavaScript",
                    "php" => "PHP",
                    "pm" => "Perl",
                    "swift" => "Swift",
                    "ml" => "OCaml",
                    "vue" => "Vue",
                    _ => "TypeScript",
                }
                .into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            };
            let parsed = if full && f.language == "C" {
                crate::syntax::c_family::classify(&mut f);
                crate::syntax::c_family::parse_refined(&mut f, &mut None)
            } else {
                crate::parse(&f)
            };
            // Match the parsed inputs that populate passes to the resolver.
            f.call_exclusions = parsed.call_exclusions;
            f.import_sites = parsed.import_sites;
            f.symbols = crate::symbols::records(&inv.key, &f, parsed.entities);
            inv.files.push(f)
        }
        inv
    }

    fn snapshot(files: &[(&str, &str)], full: bool) -> Vec<Relation> {
        let inv = inventory(files, full);
        let mut rows = Vec::new();
        resolve(&inv, &mut |r| rows.push(r));
        rows
    }

    fn has_edge(rows: &[Relation], kind: &str, from: &str, to: &str) -> bool {
        rows.iter().any(|r| {
            r.kind == kind
                && r.from_id.ends_with(from)
                && r.to_id.ends_with(to)
                && r.target_kind != "external"
        })
    }

    #[test]
    fn ruby_singleton_receiver_is_evaluated() {
        let source = "def build()\nend\ndef install\n  def (build()).render()\n  end\nend";
        for full in [false, true] {
            let rows = snapshot(&[("billing.rb", source)], full);
            assert!(
                has_edge(&rows, "CALLS", ":install", ":build"),
                "full={full}"
            );
            assert!(!rows
                .iter()
                .any(|r| r.kind == "CALLS" && r.to_id.ends_with("render")));
        }
    }

    #[test]
    fn nested_ruby_constructor_call_uses_new() {
        let source = "module Billing\n  class Invoice\n    def initialize()\n    end\n  end\n  Invoice.new\nend";
        let rows = snapshot(&[("billing.rb", source)], true);
        assert!(has_edge(
            &rows,
            "CALLS",
            "module:Billing",
            "method:Invoice.initialize"
        ));
        let calls: Vec<_> = rows.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].reason.contains("Class.new"));
    }

    #[test]
    fn named_default_and_namespace_imports_follow_barrels() {
        let files = [
            (
                "src/app.mts",
                r#"import local, { source as renamed } from './impl.mjs';
import { ns, X } from './index';
export function run(){ local(); renamed(); ns.extra(); X() }"#,
            ),
            (
                "src/impl.mts",
                "export default function real() {}\nexport function source() {}",
            ),
            (
                "src/index.ts",
                r#"export * as ns from './more.cjs'; export { default as X } from './x.mjs';
export * from './impl.mjs';
// export * from './comment'"#,
            ),
            ("src/more.cts", "export function extra() {}"),
            ("src/x.mjs", "export default function other() {}"),
        ];
        let rows = snapshot(&files, true);
        for to in [
            "src/impl.mts:function:real",
            "src/impl.mts:function:source",
            "src/x.mjs:function:other",
            "src/more.cts:function:extra",
        ] {
            assert!(
                has_edge(&rows, "CALLS", "app.mts:function:run", to),
                "{to}: {rows:?}"
            );
        }
        let sources: HashSet<_> = rows
            .iter()
            .filter(|r| r.kind == "IMPORTS" && r.from_id == "file:src/index.ts")
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(
            sources,
            HashSet::from(["file:src/impl.mts", "file:src/x.mjs", "file:src/more.cts"])
        );
    }

    #[test]
    fn destructured_imports_follow_lexical_declarations() {
        let files = [
            ("a.cjs", "export function first() {}"),
            ("b.mjs", "export function second() {}"),
            (
                "main.js",
                r#"async function left(){ const {first: work} = await import('./a.cjs'); work() }
async function right(){ const {second: work} = await import('./b.mjs'); work() }
async function shadow(work){ work() }"#,
            ),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            for (from, to) in [("left", "first"), ("right", "second")] {
                assert!(
                    has_edge(
                        &rows,
                        "CALLS",
                        &format!(":function:{from}"),
                        &format!(":function:{to}")
                    ),
                    "{rows:?}"
                );
            }
            assert_eq!(
                rows.iter().filter(|r| r.kind == "CALLS").count(),
                2,
                "{rows:?}"
            );
        }
    }

    #[test]
    fn tsconfig_conditions_and_config_dir_pick_the_intended_source() {
        let rows=snapshot(&[
            ("tsconfig.json",r#"{"extends":"./shared/base.json","compilerOptions":{"customConditions":["source"]}}"#),
            ("shared/base.json",r#"{"compilerOptions":{"paths":{"@/*":["${configDir}/src/*"]}}}"#),
            ("package.json",r##"{"name":"app","exports":{".":{"source":"./src/real.ts","default":"./fallback.ts"}},"imports":{"#private":{"source":"./src/real.ts","default":"./fallback.ts"}}}"##),
            ("src/real.ts","export function chosen() {}"),
            ("fallback.ts","export function chosen() {}"),
            ("main.ts","import {chosen} from 'app';\nimport {chosen as privateFn} from '#private';\nimport {chosen as pathFn} from '@/real';\nfunction run(){chosen(); privateFn(); pathFn()}"),
        ],true);
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "IMPORTS")
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(targets, ["file:src/real.ts"; 3]);
    }

    // A referenced project with no exclude leaves its outDir to the sibling
    // project that includes it, so that sibling's aliases apply there.
    #[test]
    fn a_project_out_dir_belongs_to_the_sibling_that_includes_it() {
        let util = "export function util() {}";
        let main = "import {util} from '@x/util';\nexport function main(){util()}";
        for (exclude, want) in [("", "gen/util.ts"), (r#""exclude":[],"#, "src/lib/util.ts")] {
            let app = format!(
                r#"{{"include":["src"],{exclude}"compilerOptions":{{"outDir":"src/generated","paths":{{"@x/*":["./src/lib/*"]}}}}}}"#
            );
            let rows = snapshot(
                &[
                    (
                        "tsconfig.json",
                        r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./tsconfig.gen.json"}]}"#,
                    ),
                    ("tsconfig.app.json", app.as_str()),
                    (
                        "tsconfig.gen.json",
                        r#"{"include":["src/generated"],"compilerOptions":{"paths":{"@x/*":["./gen/*"]}}}"#,
                    ),
                    ("src/lib/util.ts", util),
                    ("gen/util.ts", util),
                    ("src/generated/main.ts", main),
                    (
                        "src/app.ts",
                        "import {util} from '@x/util';\nexport function app(){util()}",
                    ),
                ],
                true,
            );
            let imports: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == "IMPORTS" && r.from_id == "file:src/generated/main.ts")
                .map(|r| (r.to_id.as_str(), r.resolution.as_str()))
                .collect();
            assert_eq!(
                imports,
                [(format!("file:{want}").as_str(), "import_resolved")],
                "{exclude}"
            );
            assert!(
                has_edge(
                    &rows,
                    "CALLS",
                    "main.ts:function:main",
                    &format!("{want}:function:util")
                ),
                "{exclude}: {rows:?}"
            );
            assert!(
                has_edge(
                    &rows,
                    "CALLS",
                    "app.ts:function:app",
                    "src/lib/util.ts:function:util"
                ),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn deferred_selectors_keep_late_and_conditional_imports() {
        for full in [false, true] {
            for code in [
                "def run(): api.send()\nimport pkg as api\n",
                "try:\n    import pkg as api\nexcept ImportError:\n    api = None\ndef run(): api.send()\n",
                "import pkg as api\nif debug:\n    api = None\ndef run(): api.send()\n",
                "import pkg as api\nclass Local: pass\nif debug:\n    api = Local()\ndef run(): api.send()\n",
            ] {
                for module in ["pkg.py", "pkg/__init__.py"] {
                    let rows = snapshot(&[(module,"def send(): pass\n"),("app.py",code)],full);
                    assert!(has_edge(&rows,"CALLS",":function:run",":function:send"), "{code}: {rows:?}");
                }
            }
            let rows = snapshot(
                &[
                    ("pkg.py", "def send(): pass\n"),
                    (
                        "app.py",
                        "import pkg as api\ndef run(): api.send()\napi = None\n",
                    ),
                ],
                full,
            );
            assert!(
                !has_edge(&rows, "CALLS", ":function:run", ":function:send"),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn module_reassignment_blocks_forwarded_selectors() {
        for full in [false, true] {
            let rows=snapshot(&[
                ("pkg/__init__.py","from .helpers import send\n"),
                ("pkg/helpers.py","def send(): pass\n"),
                ("app.py","import pkg as api\nclass LocalClient:\n    def send(self): pass\napi=LocalClient()\napi.send()\ndef shadow(api): api.send()\n"),
            ],full);
            assert!(
                !rows
                    .iter()
                    .any(|r| r.kind == "CALLS" && r.to_id.ends_with("helpers.py:function:send")),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn class_attributes_are_not_package_exports() {
        for full in [false, true] {
            let rows=snapshot(&[
                ("pkg/__init__.py","from .impl import Client, send\n"),
                ("pkg/impl.py","class Client:\n    @staticmethod\n    def send(): pass\ndef send(): pass\n"),
                ("app.py","from pkg import Client\nimport pkg as api\ndef run(): Client.send()\ndef control(): api.send()\n"),
            ],full);
            assert!(
                !has_edge(&rows, "CALLS", ":function:run", "impl.py:function:send"),
                "{rows:?}"
            );
            assert!(
                has_edge(&rows, "CALLS", ":function:control", "impl.py:function:send"),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn php_readonly_imports_use_the_declared_class() {
        for modifier in ["readonly", "final readonly", "#[Entity] readonly"] {
            let code = format!("<?php\nnamespace Lib;\n{modifier} class User {{ public static function speak(){{}} }}");
            let rows = snapshot(
                &[
                    (
                        "App.php",
                        "<?php\nuse Lib\\User;\nfunction app(){ User::speak(); }",
                    ),
                    ("User.php", &code),
                    (
                        "Other.php",
                        "<?php\nnamespace Other;\nclass User { public static function speak(){} }",
                    ),
                ],
                true,
            );
            assert!(
                has_edge(
                    &rows,
                    "CALLS",
                    "App.php:function:app",
                    "User.php:method:Lib.User.speak"
                ),
                "{modifier}: {rows:?}"
            );
            assert!(!has_edge(
                &rows,
                "CALLS",
                "App.php:function:app",
                "Other.php:method:Other.User.speak"
            ));
        }
    }

    #[test]
    fn ambiguous_php_use_does_not_guess_a_class() {
        let rows = snapshot(
            &[
                (
                    "App.php",
                    "<?php\nuse Lib\\Foo;\nfunction app(){ Foo::bar(); }",
                ),
                (
                    "a/Foo.php",
                    "<?php\nnamespace Lib;\nclass Foo { public static function bar(){} }",
                ),
                (
                    "b/Foo.php",
                    "<?php\nnamespace Lib;\nclass Foo { public static function bar(){} }",
                ),
            ],
            true,
        );
        assert!(
            !has_edge(
                &rows,
                "CALLS",
                ":function:app",
                "Foo.php:method:Lib.Foo.bar"
            ),
            "{rows:?}"
        );
    }

    #[test]
    fn python_submodules_reexports_stubs_and_siblings() {
        let files=[
            ("pkg/__init__.py","from .helpers import target as api\n"),
            ("pkg/helpers.py","def target(): pass"),
            ("pkg/util.py","def f(): pass"),
            ("pkg/sibling.py","from . import util\n"),
            ("top.py","import pkg\nfrom pkg import util\nutil.f()\npkg.api()\ndef call(): pkg.api()"),
            ("stubs.pyi","def stub() -> None: ..."),
            ("main.py","from pkg import util, api as renamed\nfrom stubs import stub\ndef run(): util.f(); renamed(); stub()"),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            for to in [
                "pkg/helpers.py:function:target",
                "pkg/util.py:function:f",
                "stubs.pyi:function:stub",
            ] {
                assert!(
                    has_edge(&rows, "CALLS", ":function:run", to),
                    "{to}: {rows:?}"
                );
            }
            for edge in rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id == "file:top.py")
            {
                assert_eq!(edge.confidence, 0.8);
                assert_eq!(edge.reason, "top-level call expression resolved to symbol");
                assert_eq!(edge.evidence[0].kind, "top_level_call_site");
                assert_eq!(edge.evidence[0].file_path, "top.py");
            }
            assert!(has_edge(
                &rows,
                "CALLS",
                "file:top.py",
                "pkg/helpers.py:function:target"
            ));
            assert!(has_edge(
                &rows,
                "CALLS",
                "file:top.py",
                "pkg/util.py:function:f"
            ));
            assert!(has_edge(
                &rows,
                "CALLS",
                "top.py:function:call",
                "pkg/helpers.py:function:target"
            ));
            assert!(has_edge(
                &rows,
                "IMPORTS",
                "file:pkg/sibling.py",
                "file:pkg/util.py"
            ));
        }
    }

    #[test]
    fn python_package_attributes_win_over_submodules_and_replaced_imports() {
        let files=[
            ("pkg/__init__.py", "from .helpers import target as api, stale\nstale = None\ndef api(): pass\ndef util(): pass"),
            ("pkg/helpers.py","def target(): pass\ndef stale(): pass"),
            ("pkg/util.py","def util(): pass"),
            ("app.py","from pkg import api, util, stale\ndef run(): api(); util(); stale()"),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            for name in ["api", "util"] {
                assert!(
                    has_edge(
                        &rows,
                        "CALLS",
                        "app.py:function:run",
                        &format!("pkg/__init__.py:function:{name}")
                    ),
                    "{rows:?}"
                );
            }
            assert!(!has_edge(
                &rows,
                "IMPORTS",
                "file:app.py",
                "file:pkg/util.py"
            ));
            assert!(!rows.iter().any(|r| r.kind == "CALLS"
                && r.from_id.ends_with("app.py:function:run")
                && (r.to_id.contains("pkg/helpers.py") || r.to_id.contains("pkg/util.py"))));
        }
    }

    #[test]
    fn python_implicit_sibling_resolution_is_only_for_scripts() {
        let files = [
            ("pkg/__init__.py", ""),
            ("pkg/logging.py", "def log(): pass"),
            (
                "pkg/app.py",
                "import logging as logger\ndef run(): logger.log()",
            ),
            ("scripts/utility.py", "def helper(): pass"),
            ("scripts/tool.py", "import utility"),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            assert!(!rows.iter().any(|r|r.from_id.contains("pkg/app.py") && r.to_id.contains("pkg/logging.py")),"{rows:?}");
            assert!(has_edge(
                &rows,
                "IMPORTS",
                "file:scripts/tool.py",
                "file:scripts/utility.py"
            ));
        }
    }

    #[test]
    fn unbound_bare_calls_reach_only_names_in_scope() {
        let files = [
            ("shadow.py", "def open(*a): return 1\ndef len(*a): return 1\ndef helper(): return 2"),
            ("builtins.py", "def run(x):\n    open(x)\n    return len(x)"),
            ("star.py", "from shadow import *\ndef starred(x): return open(x)"),
            ("pkg/__init__.py", "from shadow import *"),
            ("deep.py", "from pkg import *\ndef deep(): return helper()"),
            ("lib/arr.ts", "export function validate(x: number) { return x > 0; }\nexport function used(x: number) { return x; }"),
            ("app/main.ts", "import { used } from \"../lib/arr\";\nexport function main() { used(1); return validate(3); }"),
            ("app/main2.js", "const { used } = require(\"../lib/arr\");\nfunction runjs() { used(1); return validate(3); }\nmodule.exports = { runjs };"),
            ("web/a.js", "function helperGlobal() { return 1; }"),
            ("web/b.js", "function useGlobal() { return helperGlobal(); }"),
            ("W.vue", "<script>\nexport default { name: \"W\" }\nfunction vueOnly() { return 1; }\n</script>\n"),
            ("web/c.js", "function useVue() { return vueOnly(); }"),
            ("pkg2/__init__.py", "from .core import exported"),
            ("pkg2/core.py", "def exported(): return 1\ndef private_core(): return 2"),
            ("reexp.py", "from pkg2 import *\ndef via():\n    exported()\n    return private_core()"),
            ("web/d.js", "// require(\"x\")\nfunction mentioned() { return \"module.exports\"; }"),
            ("web/e.js", "function useMentioned() { return mentioned(); }"),
            ("web/f.js", "function loaderGlobal(loader) { loader.require(\"x\"); a.exports.b = 1; }"),
            ("web/g.js", "function useLoader() { return loaderGlobal(); }"),
            ("types/global2.d.ts", "export {};\ndeclare global {\n  function globalFn(x: number): number;\n}\n"),
            ("types/use.ts", "export function useGlobalFn() { return globalFn(2); }"),
            ("types/analytics.ts", "export function setup() {}\ndeclare global {\n  function trackEvent(name: string): void;\n}\nfunction moduleOnly() {}\n"),
            ("types/button.ts", "import \"./analytics\";\nexport function click() { trackEvent(\"c\"); moduleOnly(); }"),
            ("types/legacy.js", "function legacy() { trackEvent(\"x\"); return globalFn(1); }"),
            ("types/ambient.d.ts", "declare function ambientFn(x: number): void;\n"),
            ("types/amb.ts", "export function amb() { ambientFn(1); }"),
            ("web/obj.js", "var Exporter = {\n  export() { return 1; },\n};\nfunction objHelper() { return 2; }"),
            ("web/obj2.js", "var Exporter2 = {\n  export: function (data) { return data; },\n};\nfunction obj2Helper() { return 3; }"),
            ("web/useobj.js", "function useObj() { objHelper(); return obj2Helper(); }"),
            ("types/globals.d.ts", "declare namespace NodeJS {\n  export interface ProcessEnv { APP: string }\n}\ndeclare function gtag(name: string): void;"),
            ("types/track.ts", "export function track() { gtag(\"x\"); }"),
            ("legacy/scanner.ts", "namespace ts {\n  export function createScanner() { return 1; }\n}"),
            ("legacy/parser.ts", "namespace ts {\n  export function parse() { return createScanner(); }\n}"),
            ("web/req.js", "function require(id) { return id; }\nfunction reqSibling() { return require(\"x\"); }"),
            ("web/usereq.js", "function useReq() { return reqSibling(); }"),
            ("web/umd.js", "function umdHelper() { return 1; }\nif (typeof module !== \"undefined\") module.exports = umdHelper;"),
            ("web/useumd.js", "function useUmd() { return umdHelper(); }"),
            ("web/re.ts", "const RE = /\\(/;\nexport function reHelper() { return RE; }"),
            ("web/view.tsx", "export function View() { return <p>(optional</p>; }\nexport function jsxHelper() { return 1; }"),
            ("web/usere.js", "function useRe() { reHelper(); return jsxHelper(); }"),
            ("types/pkg.d.ts", "declare module \"pkg\" {\n  export function pkgOnly(): void;\n}"),
            ("types/ns.ts", "namespace N {\n  export function nsOnly() { return 1; }\n}"),
            ("types/usepkg.ts", "export function usePkg() { pkgOnly(); return nsOnly(); }"),
            ("web/load.js", "function load({ require }) { return require(\"x\"); }\nfunction loadSibling() { return 1; }"),
            ("web/useload.js", "function useLoad() { return loadSibling(); }"),
            ("types/nshelp.ts", "namespace N2 {\n  export function helperInit() { return 1; }\n}"),
            ("types/nsinit.ts", "namespace N2 {\n  helperInit();\n}"),
            ("py3/core.py", "def deepHelper():\n    return 1\ndef notReexported():\n    return 2"),
            ("py3/bridge.py", "from core import deepHelper"),
            ("py3/facade.py", "from bridge import deepHelper"),
            ("py3/caller.py", "from facade import *\n\ndef deepCaller():\n    deepHelper()\n    return notReexported()"),
            ("vue/Comp.vue", "<script lang=\"ts\">\nexport {};\ndeclare global {\n  function appSignal(): void;\n}\nfunction compLocal() {}\n</script>\n"),
            ("vue/use.ts", "export function go() { appSignal(); compLocal(); }"),
            ("web/arrow.js", "const load = require => require(\"x\");\nfunction arrowSibling() { return 1; }"),
            ("web/usearrow.js", "function useArrow() { return arrowSibling(); }"),
            ("composables/useCounter.ts", "export function useCounter() { return 1; }"),
            ("vue/Counter.vue", "<script setup lang=\"ts\">\nfunction mount() { return useCounter(); }\n</script>\n"),
            ("py4/lib.py", "def semiHelper():\n    return 1"),
            ("py4/caller.py", "pass; from lib import *\ndef semiCaller():\n    return semiHelper()"),
            ("nsx/outer.ts", "namespace NSO {\n  export function outerFn() { return 1; }\n}\nnamespace NSD.deep {\n  export function deepFn() { return 2; }\n}"),
            ("nsx/inner.ts", "namespace NSO.inner {\n  export function innerCall() { return outerFn(); }\n}\nnamespace NSD {\n  export function shallowCall() { return deepFn(); }\n}"),
            ("nsx/spaced.ts", "namespace NSS . inner {\n  export function spacedHelper() { return 1; }\n}"),
            ("nsx/unspaced.ts", "namespace NSS.inner {\n  export function spacedRun() { return spacedHelper(); }\n}"),
            ("pya/core.py", "def aliasedHelper():\n    return 1\ndef renamedOnly():\n    return 2"),
            ("pya/bridge.py", "from core import aliasedHelper as renamedHop\nfrom core import renamedOnly as publicName"),
            ("pya/facade.py", "from bridge import renamedHop as aliasedHelper\nfrom bridge import publicName"),
            ("pya/caller.py", "from facade import *\ndef aliasCaller():\n    aliasedHelper()\n    return renamedOnly()"),
            ("pyall/allpkg/__init__.py", "from .core import *\nfrom .helpers import *\nfrom .dyn import *"),
            ("pyall/allpkg/core.py", "__all__ = [\"compute\"]\ndef compute():\n    return 1\ndef hiddenAll():\n    return 2"),
            ("pyall/allpkg/helpers.py", "def assist():\n    return 3\ndef _privateHelper():\n    return 4"),
            ("pyall/allpkg/dyn.py", "__all__ = names()\ndef dynPublic():\n    return 5\ndef _dynPrivate():\n    return 6"),
            ("pyall/app.py", "from allpkg import *\ndef allMain():\n    compute()\n    assist()\n    dynPublic()\n    hiddenAll()\n    _dynPrivate()\n    return _privateHelper()"),
            ("pyall/commented.py", "__all__ = [\n    \"_listedPrivate\",  # kept on purpose\n]\ndef _listedPrivate():\n    return 7"),
            ("pyall/usecomment.py", "from commented import *\ndef commentMain():\n    return _listedPrivate()"),
            ("pyl/a.py", "def fnLocal():\n    return 1"),
            ("pyl/facade.py", "def load():\n    from a import fnLocal\n    return fnLocal()\nclass Box:\n    from a import fnLocal as boxed"),
            ("pyl/caller.py", "from facade import *\ndef localCaller():\n    return fnLocal()"),
            ("jss/a.js", "class Holder { static { var helperSB = 1; } }\nfunction runSB() { return helperSB(); }"),
            ("jss/b.js", "function helperSB() { return 2; }"),
            ("jsp/block.js", "function runBlock() { jcb(); { let jcb = 1; } }"),
            ("jsp/cb.js", "function runCallback(jcb) { return items.forEach(jcb); }\nfunction runThen(jcb) { return p.then(jcb); }\nfunction runNew(Widget) { return new Widget(); }\nfunction ctlCallback() { return items.forEach(jcb); }\nfunction ctlCallbackBlock() { items.forEach(jcb); arr.map((jcb) => jcb + 1); { let jcb = 1; } }"),
            ("jsp/widget.js", "class Widget {}"),
            ("pyall/mutated.py", "__all__ = []\n__all__.append(\"appended\")\ndef appended():\n    return 8"),
            ("pyall/usemutated.py", "from mutated import *\ndef mutatedMain():\n    return appended()"),
            ("jsp/g.js", "function jcb() { return 1; }"),
            ("jsp/use.js", "function runParam(jcb) { return jcb(); }\nfunction runCatch() { try {} catch (jcb) { jcb(); } }\nfunction runArrow() { return [1].map((jcb) => jcb()); }\nfunction ctlParam() { return jcb(); }"),
            ("pyc/a.py", "from b import *\ndef cycCaller():\n    return cycTarget()"),
            ("pyc/b.py", "from a import *\ndef cycTarget():\n    return 1"),
            ("pyn/x.py", "from y import loopName"),
            ("pyn/y.py", "from x import loopName"),
            ("pyn/caller.py", "from x import *\ndef loopCaller():\n    return loopName()"),
            ("py/core.py", "def coreHelper():\n    return 1"),
            ("py/facade.py", "from core import coreHelper"),
            ("py/caller.py", "from facade import *\n\ndef caller():\n    return coreHelper()"),
            ("spec/named.spec.ts", "export function it() {}"),
            ("spec/a.spec.ts", "import { describe } from \"vitest\";\nit(\"x\", () => {});\nexport function local() { it(\"y\"); }"),
            ("pyt/base.py", "def condTarget(n):\n    return n"),
            ("pyt/cond.py", "try:\n    from base import condTarget\nexcept ImportError:\n    condTarget = None\n\ndef condCaller(n):\n    return condTarget(n)"),
            ("pyesc/lib.py", "__all__ = [\"\\x65scHelper\", \"\\u0075niHelper\", r\"\\x72awHelper\"]\ndef escHelper():\n    return 1\ndef uniHelper():\n    return 2\ndef rawHelper():\n    return 3"),
            ("pyesc/use.py", "from lib import *\ndef escMain():\n    escHelper()\n    uniHelper()\n    return rawHelper()"),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            let calls = |from: &str, to: &str| has_edge(&rows, "CALLS", from, to);
            // Builtins and names nothing imports stay unresolved.
            for to in ["shadow.py:function:open", "shadow.py:function:len"] {
                assert!(!calls("builtins.py:function:run", to), "{full} {rows:?}");
            }
            // The caller's own named import, here inside try and rebound
            // in except, still makes the imported function visible.
            assert_eq!(
                calls(
                    "cond.py:function:condCaller",
                    "pyt/base.py:function:condTarget"
                ),
                full,
                "{rows:?}"
            );
            // __all__ names are decoded: escapes in a plain string name the
            // function, while a raw string keeps the backslash.
            for to in [
                "pyesc/lib.py:function:escHelper",
                "pyesc/lib.py:function:uniHelper",
            ] {
                assert_eq!(calls("use.py:function:escMain", to), full, "{to} {rows:?}");
            }
            assert!(
                !calls("use.py:function:escMain", "pyesc/lib.py:function:rawHelper"),
                "{full} {rows:?}"
            );
            // An edge found through scope says how it was found.
            if full {
                let label = |from: &str, to: &str| {
                    rows.iter()
                        .find(|r| {
                            r.kind == "CALLS" && r.from_id.ends_with(from) && r.to_id.ends_with(to)
                        })
                        .map(|r| (r.reason.clone(), r.relation_scope.clone()))
                };
                assert_eq!(
                    label("deep.py:function:deep", "shadow.py:function:helper"),
                    Some((
                        "direct call expression resolved through a star or named import".into(),
                        "module".into()
                    ))
                );
                assert_eq!(
                    label("b.js:function:useGlobal", "a.js:function:helperGlobal"),
                    Some((
                        "direct call expression resolved to a global script declaration".into(),
                        "workspace".into()
                    ))
                );
            }
            assert!(
                !calls("main.ts:function:main", "arr.ts:function:validate"),
                "{full} {rows:?}"
            );
            assert!(
                !calls("c.js:function:useVue", "W.vue:function:vueOnly"),
                "{full} {rows:?}"
            );
            assert!(
                !calls("main2.js:function:runjs", "arr.ts:function:validate"),
                "{full} {rows:?}"
            );
            // The rest of a module with a declare global block stays local.
            assert!(
                !calls(
                    "button.ts:function:click",
                    "analytics.ts:function:moduleOnly"
                ),
                "{full} {rows:?}"
            );
            // An export after an unbalanced bracket in a regex or JSX text
            // still makes a module; a guarded UMD export is CommonJS.
            for (from, to) in [
                ("usere.js:function:useRe", "re.ts:function:reHelper"),
                ("usere.js:function:useRe", "view.tsx:function:jsxHelper"),
                ("useumd.js:function:useUmd", "umd.js:function:umdHelper"),
                // declare module "pkg" and namespace members are not globals.
                ("usepkg.ts:function:usePkg", "pkg.d.ts:function:pkgOnly"),
                ("usepkg.ts:function:usePkg", "ns.ts:function:nsOnly"),
            ] {
                assert!(!calls(from, to), "{full} {from} -> {to} {rows:?}");
            }
            // renamedOnly is visible only as publicName, not by its own name.
            assert!(
                !calls(
                    "caller.py:function:aliasCaller",
                    "pya/core.py:function:renamedOnly"
                ),
                "{full} {rows:?}"
            );
            // An import inside a function body is not a module re-export.
            assert!(
                !calls(
                    "caller.py:function:localCaller",
                    "pyl/a.py:function:fnLocal"
                ),
                "{full} {rows:?}"
            );
            // Names outside __all__ and underscore names are not star-imported.
            for to in [
                "core.py:function:hiddenAll",
                "helpers.py:function:_privateHelper",
                "dyn.py:function:_dynPrivate",
            ] {
                assert!(!calls("app.py:function:allMain", to), "{full} {to}");
            }
            // A parameter, catch parameter or callback parameter named jcb
            // shadows the classic script's global jcb.
            // A callback argument or constructed parameter shadows too.
            for from in ["runCallback", "runThen"] {
                assert!(
                    !calls(&format!("cb.js:function:{from}"), "jsp/g.js:function:jcb"),
                    "{full} {from}"
                );
            }
            for caller in ["ctlCallbackBlock", "ctlCallback"] {
                let from = format!("cb.js:function:{caller}");
                let to = "jsp/g.js:function:jcb";
                assert!(!calls(&from, to), "{full} {rows:?}");
                assert!(
                    has_edge(&rows, "X-ENTIRE:REFERENCES", &from, to),
                    "{rows:?}"
                );
            }
            assert!(
                !has_edge(
                    &rows,
                    "CONSTRUCTS",
                    "cb.js:function:runNew",
                    "widget.js:class:Widget"
                ),
                "{full} {rows:?}"
            );
            for from in ["runParam", "runCatch", "runArrow"] {
                assert!(
                    !calls(&format!("use.js:function:{from}"), "jsp/g.js:function:jcb"),
                    "{full} {from}"
                );
            }
            // NSD cannot see a member of the nested NSD.deep.
            assert!(
                !calls("inner.ts:function:shallowCall", "outer.ts:function:deepFn"),
                "{full} {rows:?}"
            );
            // Only the followed name crosses the hops, and the rest of a
            // Vue script stays local.
            assert!(
                !calls(
                    "caller.py:function:deepCaller",
                    "py3/core.py:function:notReexported"
                ),
                "{full} {rows:?}"
            );
            assert!(
                !calls("use.ts:function:go", "Comp.vue:function:compLocal"),
                "{full} {rows:?}"
            );
            // A star import reaches only the names a package re-exports.
            assert!(
                !calls("reexp.py:function:via", "core.py:function:private_core"),
                "{full} {rows:?}"
            );
            // Test-runner globals do not link to a same-named function.
            for from in ["file:spec/a.spec.ts", "a.spec.ts:function:local"] {
                assert!(!calls(from, "named.spec.ts:function:it"), "{full} {rows:?}");
            }
            // An imported name still resolves.
            assert!(
                calls("main.ts:function:main", "arr.ts:function:used"),
                "{full} {rows:?}"
            );
            // Star imports, re-exports through them and classic script
            // globals resolve in the full profile. The fast profile has no
            // workspace fallback and leaves them unresolved, as before.
            // Strings, comments and member calls such as loader.require do
            // not make a script a module.
            for (from, to) in [
                ("star.py:function:starred", "shadow.py:function:open"),
                ("deep.py:function:deep", "shadow.py:function:helper"),
                ("reexp.py:function:via", "core.py:function:exported"),
                ("b.js:function:useGlobal", "a.js:function:helperGlobal"),
                ("e.js:function:useMentioned", "d.js:function:mentioned"),
                ("g.js:function:useLoader", "f.js:function:loaderGlobal"),
                // A declare global block is global even inside a module.
                (
                    "use.ts:function:useGlobalFn",
                    "global2.d.ts:function:globalFn",
                ),
                (
                    "button.ts:function:click",
                    "analytics.ts:function:trackEvent",
                ),
                (
                    "legacy.js:function:legacy",
                    "analytics.ts:function:trackEvent",
                ),
                (
                    "legacy.js:function:legacy",
                    "global2.d.ts:function:globalFn",
                ),
                ("amb.ts:function:amb", "ambient.d.ts:function:ambientFn"),
                // Only a top-level import or export makes a module.
                ("useobj.js:function:useObj", "obj.js:function:objHelper"),
                ("useobj.js:function:useObj", "obj2.js:function:obj2Helper"),
                ("track.ts:function:track", "globals.d.ts:function:gtag"),
                (
                    "parser.ts:function:parse",
                    "scanner.ts:function:createScanner",
                ),
                // A destructured require parameter is not CommonJS either.
                (
                    "useload.js:function:useLoad",
                    "load.js:function:loadSibling",
                ),
                // A file-owned call inside the same namespace sees its members.
                ("file:types/nsinit.ts", "nshelp.ts:function:helperInit"),
                // Re-exports are followed through several named hops.
                (
                    "caller.py:function:deepCaller",
                    "py3/core.py:function:deepHelper",
                ),
                // A Vue script's declare global function is global too.
                ("use.ts:function:go", "Comp.vue:function:appSignal"),
                // A single arrow parameter named require is local too.
                (
                    "usearrow.js:function:useArrow",
                    "arrow.js:function:arrowSibling",
                ),
                // Vue, Svelte and Astro callers keep the workspace fallback,
                // as Nuxt-style auto-imports have no import statement.
                (
                    "Counter.vue:function:mount",
                    "useCounter.ts:function:useCounter",
                ),
                // A star import after another statement on its line.
                (
                    "caller.py:function:semiCaller",
                    "py4/lib.py:function:semiHelper",
                ),
                // A namespace nested in NSO sees NSO's members.
                ("inner.ts:function:innerCall", "outer.ts:function:outerFn"),
                // Whitespace around a namespace dot names the same path.
                (
                    "unspaced.ts:function:spacedRun",
                    "spaced.ts:function:spacedHelper",
                ),
                // Aliases along the re-export chain are followed.
                (
                    "caller.py:function:aliasCaller",
                    "pya/core.py:function:aliasedHelper",
                ),
                // A star import binds a literal __all__, or else public
                // names when __all__ is not a literal.
                ("app.py:function:allMain", "allpkg/core.py:function:compute"),
                (
                    "app.py:function:allMain",
                    "allpkg/helpers.py:function:assist",
                ),
                (
                    "app.py:function:allMain",
                    "allpkg/dyn.py:function:dynPublic",
                ),
                ("use.js:function:ctlParam", "jsp/g.js:function:jcb"),
                // A later inner-block binding does not shadow an earlier call.
                ("block.js:function:runBlock", "jsp/g.js:function:jcb"),
                // A mutated __all__ is unknown, so public names stay visible.
                (
                    "usemutated.py:function:mutatedMain",
                    "mutated.py:function:appended",
                ),
                // A commented literal __all__ still lists its private name.
                (
                    "usecomment.py:function:commentMain",
                    "commented.py:function:_listedPrivate",
                ),
                // A var in a class static block does not shadow the global.
                ("a.js:function:runSB", "jss/b.js:function:helperSB"),
                // A star-import cycle terminates and still resolves.
                ("a.py:function:cycCaller", "pyc/b.py:function:cycTarget"),
                // A file that declares its own require is not CommonJS.
                ("usereq.js:function:useReq", "req.js:function:reqSibling"),
                // A star import exposes what the module imports by name.
                ("caller.py:function:caller", "core.py:function:coreHelper"),
            ] {
                assert_eq!(calls(from, to), full, "{from} -> {to} {rows:?}");
            }
        }
    }

    #[test]
    fn one_line_members_do_not_call_each_other() {
        let files = [(
            "src/lib.rs",
            "pub struct S;\nimpl S { pub fn a(&self) -> i32 { 1 } pub fn b(&self) -> i32 { 2 } pub fn c(&self) -> i32 { self.a() } }\npub fn ctl(s: &S) -> i32 { s.a() }\n",
        )];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            let calls = |from: &str, to: &str| has_edge(&rows, "CALLS", from, to);
            assert!(!calls("method:S.a", "method:S.b"), "{full} {rows:?}");
            assert!(!calls("method:S.b", "method:S.a"), "{full} {rows:?}");
            assert!(!calls("method:S.b", "method:S.c"), "{full} {rows:?}");
            if full {
                // A real call on the same line and one elsewhere still resolve.
                assert!(calls("method:S.c", "method:S.a"), "{rows:?}");
                assert!(calls("function:ctl", "method:S.a"), "{rows:?}");
            }
        }
    }

    #[test]
    fn go_bare_calls_reach_only_names_in_scope() {
        let a = r#"package a

import (. `ex/d`)

type T struct{ m interface{ Read() int } }

func len(x int) int { return x }

func Builtins(xs []int) int {
	m := map[int]int{}
	ch := make(chan int)
	s := append(xs, 1)
	delete(m, 1)
	close(ch)
	copy(s, xs)
	clear(m)
	_ = new(int)
	_ = cap(s) + max(1, 2) + min(1, 2)
	_ = real(complex(1, 2)) + imag(complex(1, 2))
	defer recover()
	print(1)
	println(1)
	panic(1)
	return len(3)
}

func Params(cb func() int) (res func() int) {
	early := later()
	loc := func() int { return 1 }
	var later func() int
	for _, rng := range []func() int{} {
		rng()
	}
	clo := func(clo func() int) int { return clo() }
	_ = clo
	_ = early
	return func() int { return cb() + loc() + res() + later() }
}

func (t T) Recv(recv func() int) int { return recv() + t.m.Read() }

func Use(r interface{ Read() int }) int { return 0 }

func Generic[G interface{ Read() int }](g G) int { return g.Read() }

func Result() interface{ Read() int } { return nil }

func Switch(i any) int {
	switch rng := i.(type) {
	case func() int:
		return rng()
	}
	return 0
}

func Select(ch chan func() int) int {
	select {
	case clo := <-ch:
		return clo()
	}
}

func TypeSwitchOperand(i any) int {
	switch loc := loc().(type) {
	case int:
		return loc
	}
	return 0
}

func UsesDot() int { return Dotted() + hiddenDot() }

func Ctl() int { return Helper() }
"#;
        let files = [
            ("go.mod", "module ex\n\ngo 1.22\n"),
            ("a/a.go", a),
            (
                "a/helper.go",
                "package a\n\nfunc Helper() int { return 1 }\nfunc later() int { return 2 }\nfunc Read() int { return 3 }\nfunc cb() int { return 4 }\nfunc res() int { return 5 }\nfunc loc() int { return 6 }\nfunc rng() int { return 7 }\nfunc clo() int { return 8 }\nfunc recv() int { return 9 }\n",
            ),
            ("b/b.go", concat!("package b\n\n", "func append() int { return 0 }\nfunc cap() int { return 0 }\nfunc clear() int { return 0 }\nfunc close() int { return 0 }\nfunc complex() int { return 0 }\nfunc copy() int { return 0 }\nfunc delete() int { return 0 }\nfunc imag() int { return 0 }\nfunc len() int { return 0 }\nfunc make() int { return 0 }\nfunc max() int { return 0 }\nfunc min() int { return 0 }\nfunc new() int { return 0 }\nfunc panic() int { return 0 }\nfunc print() int { return 0 }\nfunc println() int { return 0 }\nfunc real() int { return 0 }\nfunc recover() int { return 0 }\nfunc cb() int { return 0 }\nfunc res() int { return 0 }\nfunc loc() int { return 0 }\nfunc rng() int { return 0 }\nfunc clo() int { return 0 }\nfunc later() int { return 0 }\nfunc recv() int { return 0 }\nfunc Read() int { return 0 }\n")),
            (
                "d/d.go",
                "package d\n\nfunc Dotted() int { return 1 }\nfunc hiddenDot() int { return 2 }\n",
            ),
        ];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            let calls = |from: &str, to: &str| has_edge(&rows, "CALLS", from, to);
            // Nothing in package a reaches package b: builtins, parameters,
            // named results, receivers' parameters, locals, range and
            // closure parameters never bind there.
            assert!(
                !rows.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.contains("a/a.go")
                    && r.to_id.contains("b/b.go")),
                "{full} {rows:?}"
            );
            // A method signature inside an interface type is never a call,
            // even to a same-package function of that name.
            for from in [
                "field:T.m",
                "function:Use",
                "function:Generic",
                "function:Result",
                "method:T.Recv",
            ] {
                assert!(
                    !calls(&format!("a/a.go:{from}"), "a/helper.go:function:Read"),
                    "{full} {from}"
                );
            }
            // Parameters, named results, locals, range and closure
            // parameters shadow same-package functions.
            for to in ["cb", "res", "loc", "rng", "clo"] {
                assert!(
                    !calls(
                        "a/a.go:function:Params",
                        &format!("a/helper.go:function:{to}")
                    ),
                    "{full} {to} {rows:?}"
                );
            }
            assert!(
                !calls("a/a.go:method:T.Recv", "a/helper.go:function:recv"),
                "{full}"
            );
            // A type-switch alias and a select receive variable are locals.
            assert!(
                !calls("a/a.go:function:Switch", "a/helper.go:function:rng"),
                "{full}"
            );
            assert!(
                !calls("a/a.go:function:Select", "a/helper.go:function:clo"),
                "{full}"
            );
            if full {
                // A package-level len shadows the builtin; a dot import and
                // a same-package function still resolve; a call before the
                // local `later` is declared reaches the package function.
                assert!(
                    calls("a/a.go:function:Builtins", "a/a.go:function:len"),
                    "{rows:?}"
                );
                assert!(
                    calls("a/a.go:function:UsesDot", "d/d.go:function:Dotted"),
                    "{rows:?}"
                );
                // A type-switch alias is not in scope in its own operand.
                assert!(
                    calls(
                        "a/a.go:function:TypeSwitchOperand",
                        "a/helper.go:function:loc"
                    ),
                    "{rows:?}"
                );
                // An unexported name never enters scope through a dot import.
                assert!(
                    !calls("a/a.go:function:UsesDot", "d/d.go:function:hiddenDot"),
                    "{rows:?}"
                );
                assert!(
                    calls("a/a.go:function:Ctl", "a/helper.go:function:Helper"),
                    "{rows:?}"
                );
                assert!(
                    calls("a/a.go:function:Params", "a/helper.go:function:later"),
                    "{rows:?}"
                );
            }
        }
    }

    #[test]
    fn python_module_reexports_external_origins() {
        let rows = snapshot(
            &[
                ("pkg/mid.py", "from requests import get as fetch, Session"),
                ("pkg/via.py", "from .mid import fetch as download, Session"),
                (
                    "leaf.py",
                    r#"from pkg.via import download as load, Session as Client
import pkg.mid as m
def direct(): load()
def dotted(): m.fetch()
def construct(): Client()
def method(): Client.open()
"#,
                ),
            ],
            true,
        );
        for (caller, target) in [
            ("direct", "requests.get"),
            ("dotted", "requests.get"),
            ("construct", "requests.Session"),
            ("method", "requests.Session.open"),
        ] {
            let calls = rows
                .iter()
                .filter(|r| r.from_id.ends_with(&format!(":{caller}")) && r.kind == "CALLS")
                .map(|r| r.to_id.as_str())
                .collect::<HashSet<_>>();
            assert_eq!(
                calls,
                HashSet::from([format!("external:symbol:{target}").as_str()]),
                "{caller}"
            );
        }
    }

    #[test]
    fn python_module_reexports_star_precedence() {
        for (mid, target) in [
            ("from pkg.a import f\nfrom pkg.b import *", Some("b")),
            ("from pkg.b import *\nfrom pkg.a import f", Some("a")),
            ("def f(): pass\nfrom pkg.b import *", Some("b")),
            ("from pkg.b import *\ndef f(): pass", Some("mid")),
            ("from pkg.a import f\nfrom pkg.empty import *", Some("a")),
            ("from pkg.left import *\nfrom pkg.right import *", Some("a")),
            ("from pkg.left import *\nfrom pkg.b import *", None),
            (
                "try:\n    from .missing import *\nexcept ImportError:\n    from .b import *",
                Some("b"),
            ),
        ] {
            let rows = snapshot(
                &[
                    ("pkg/a.py", "def f(): pass"),
                    ("pkg/b.py", "__all__ = ['f']\ndef f(): pass"),
                    ("pkg/empty.py", "__all__ = []\ndef f(): pass"),
                    ("pkg/left.py", "from .a import f"),
                    ("pkg/right.py", "from .a import *"),
                    ("pkg/mid.py", mid),
                    ("leaf.py", "from pkg.mid import f\ndef use(): f()"),
                ],
                true,
            );
            let calls = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":use"))
                .map(|r| r.to_id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                calls.len(),
                usize::from(target.is_some()),
                "{mid} {calls:?}"
            );
            if let Some(target) = target {
                assert!(
                    calls[0].ends_with(&format!("pkg/{target}.py:function:f")),
                    "{mid} {calls:?}"
                );
            }
        }
    }

    #[test]
    fn python_module_reexports_missing_star_branch() {
        let mut inv = inventory(
            &[
                ("pkg/a.py", "def f(): pass"),
                ("pkg/skipped.py", "def f(): pass"),
                ("pkg/mid.py", "from .a import *\nfrom .skipped import *"),
            ],
            true,
        );
        inv.files[1].skip = true;
        let modules = modules::Modules::new(&inv);
        assert_eq!(
            modules.python_origin("leaf.py", "pkg.mid", "f"),
            Some(("pkg/a.py", "f"))
        );
    }

    #[test]
    fn python_function_values_use_the_binding_at_each_site() {
        let rows = snapshot(
            &[
                (
                    "lib.py",
                    "def transform(x): return x\ndef replaced(): pass\nreplaced = 3\n",
                ),
                ("pkg/__init__.py", "from lib import transform as apply\n"),
                ("other.py", "def transform(x): return x\n"),
                (
                    "use.py",
                    r#"from pkg import apply as fn
import lib as helpers
from lib import replaced
def forward(xs): return map(fn, xs)
def defaults(cb=fn): return cb
def keyword(xs): return sorted(xs, key=fn)
def qualified(xs): return map(helpers.transform, xs)
def mixed(xs): return fn(list(map(fn, xs)))
def shadow(fn): return map(fn, [])
def annotated(cb: Callable[[fn], bool]): return 0
def hidden():
    fn = 1
    return [fn]
def invalid(): return replaced
def dynamic(helpers): return [helpers.transform]
def missing(): return transform
def before_definition(): return {"fn": local}
def local(x): return x
options = {"cb": local}
def before_write():
    cb = (local)
    return cb
def after_write():
    local = 0
    return local
"#,
                ),
            ],
            true,
        );
        let mut refs: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "X-ENTIRE:REFERENCES")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap_or_default(),
                    r.to_id.as_str(),
                )
            })
            .collect();
        refs.sort();
        let origin = "lib.py:function:transform";
        let local = "use.py:function:local";
        let expected = [
            ("before_definition", local),
            ("before_write", local),
            ("defaults", origin),
            ("forward", origin),
            ("keyword", origin),
            ("mixed", origin),
            ("qualified", origin),
            ("use.py", local),
        ];
        assert_eq!(refs.len(), expected.len(), "{refs:?}");
        for ((from, to), (caller, target)) in refs.iter().zip(expected) {
            assert_eq!(*from, caller, "{refs:?}");
            assert!(to.ends_with(target), "{refs:?}");
        }
        assert!(has_edge(&rows, "CALLS", "use.py:function:mixed", origin));
        assert!(!rows.iter().any(|r| r.kind == "CALLS"
            && r.to_id.ends_with(origin)
            && !r.from_id.ends_with(":mixed")));
    }

    #[test]
    fn python_constant_initializer_keeps_module_calls() {
        for full in [true, false] {
            let calls = |lhs: &str| {
                let rows = snapshot(
                    &[
                        ("util.py", "def build(): pass"),
                        (
                            "app.py",
                            &format!("from util import build as assemble\n{lhs} = [assemble()]"),
                        ),
                    ],
                    full,
                );
                has_edge(&rows, "CALLS", "file:app.py", "util.py:function:build")
            };
            let ordinary = calls("handlers");
            assert_eq!(calls("HANDLERS"), ordinary, "full={full}");
            if full {
                assert!(ordinary);
            }
        }
    }

    #[test]
    fn python_constant_wildcard_aliases() {
        let inv = inventory(
            &[
                ("pkg/base.py", "VALUE = 1"),
                ("pkg/mid.py", "from .base import VALUE as LIMIT, VALUE as HIDDEN\n__all__ = ['LIMIT']"),
                ("pkg/bridge.py", "from .mid import *"),
                ("pkg/use.py", "from .bridge import *\ndef read(): return LIMIT\ndef excluded(): return HIDDEN"),
            ],
            true,
        );
        let mut rows = Vec::new();
        signature::resolve(&inv, &mut |r| rows.push(r));
        rows.retain(|r| r.kind == "READS_FIELD");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(has_edge(
            &rows,
            "READS_FIELD",
            ":read",
            "pkg/base.py:variable:VALUE"
        ));
    }

    #[test]
    fn python_constant_rebound_module_receiver() {
        let inv = inventory(
            &[
                ("pkg/base.py", "VALUE = 1"),
                (
                    "before.py",
                    "m = replacement\nimport pkg.base as m\ndef live(): return m.VALUE",
                ),
                (
                    "after.py",
                    "import pkg.base as m\nm = replacement\ndef replaced(): return m.VALUE",
                ),
                (
                    "child.py",
                    "from pkg import base as m\nm = replacement\ndef child(): return m.VALUE",
                ),
            ],
            true,
        );
        let mut rows = Vec::new();
        signature::resolve(&inv, &mut |r| rows.push(r));
        rows.retain(|r| r.kind == "READS_FIELD");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(has_edge(
            &rows,
            "READS_FIELD",
            ":live",
            "pkg/base.py:variable:VALUE"
        ));
    }

    #[test]
    fn python_constant_final_module_binding() {
        let inv = inventory(
            &[
                ("pkg/base.py", "VALUE = 1"),
                (
                    "first.py",
                    "VALUE = 2\nfrom pkg.base import VALUE\ndef imported(): return VALUE",
                ),
                (
                    "last.py",
                    "from pkg.base import VALUE\nVALUE = 3\ndef local(): return VALUE",
                ),
                (
                    "external.py",
                    "VALUE = 4\nfrom thirdparty import VALUE\ndef remote(): return VALUE",
                ),
            ],
            true,
        );
        let mut rows = Vec::new();
        signature::resolve(&inv, &mut |r| rows.push(r));
        rows.retain(|r| r.kind == "READS_FIELD");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(has_edge(
            &rows,
            "READS_FIELD",
            ":imported",
            "pkg/base.py:variable:VALUE"
        ));
        assert!(has_edge(
            &rows,
            "READS_FIELD",
            ":local",
            "last.py:variable:VALUE"
        ));
    }

    #[test]
    fn python_constant_scope_declarations_and_dotted_imports() {
        let inv = inventory(
            &[
                ("pkg/__init__.py", "VALUE = 1"),
                ("pkg/base.py", "VALUE = 2"),
                (
                    "use.py",
                    r#"import pkg.base
import pkg.base as sub
VALUE = 3
def package(): return pkg.VALUE
def child(): return sub.VALUE
def reset():
    global VALUE
    VALUE = 0
def read():
    global VALUE
    return VALUE
"#,
                ),
            ],
            true,
        );
        let mut rows = Vec::new();
        signature::resolve(&inv, &mut |r| rows.push(r));
        rows.retain(|r| r.kind == "READS_FIELD");
        assert_eq!(rows.len(), 3, "{rows:?}");
        for (from, file) in [
            (":package", "pkg/__init__.py"),
            (":child", "pkg/base.py"),
            (":read", "use.py"),
        ] {
            assert!(
                has_edge(
                    &rows,
                    "READS_FIELD",
                    from,
                    &format!("{file}:variable:VALUE")
                ),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn python_constant_comprehensions_and_dict_keys() {
        let inv = inventory(
            &[(
                "mod.py",
                r#"VALUE = 42
OTHER = 7
def keys(): return {VALUE: 1, OTHER: 2}
def nested(xs): return [VALUE for VALUE in xs]
def iterable(): return {VALUE for VALUE in VALUE}
def pair(xs): return {VALUE: OTHER for VALUE, OTHER in xs}
def generator(xs): return sum(VALUE for VALUE in xs)
def after(xs): return [VALUE for VALUE in xs], VALUE
"#,
            )],
            true,
        );
        let mut rows = Vec::new();
        signature::resolve(&inv, &mut |r| rows.push(r));
        for name in ["keys", "iterable", "after"] {
            assert!(
                has_edge(&rows, "READS_FIELD", &format!(":{name}"), ":VALUE"),
                "{name}"
            );
        }
        assert!(has_edge(&rows, "READS_FIELD", ":keys", ":OTHER"));
        for name in ["nested", "pair", "generator"] {
            assert!(
                !rows
                    .iter()
                    .any(|r| r.from_id.ends_with(&format!(":{name}")) && r.kind == "READS_FIELD"),
                "{name}"
            );
        }
    }

    #[test]
    fn python_module_reexports() {
        let base = "def f(): pass\n";
        for (mid, leaf) in [
            (
                "from pkg.base import f",
                "from pkg.mid import f\ndef uses(): f()",
            ),
            (
                "from .base import f",
                "from .mid import f as g\ndef uses(): g()",
            ),
            (
                "from pkg.base import f as g",
                "from pkg.mid import g as h\ndef uses(): h()",
            ),
            (
                "from pkg.base import *",
                "from pkg.mid import f\ndef uses(): f()",
            ),
            (
                "from pkg.base import f",
                "import pkg.mid as m\ndef uses(): m.f()",
            ),
        ] {
            for full in [false, true] {
                let rows = snapshot(
                    &[
                        ("pkg/base.py", base),
                        ("pkg/mid.py", mid),
                        ("pkg/leaf.py", leaf),
                    ],
                    full,
                );
                assert!(
                    rows.iter().any(|r| r.from_id.ends_with(":uses")
                        && r.to_id.ends_with("pkg/base.py:function:f")
                        && r.kind == "CALLS"
                        && r.resolution == "import_resolved"),
                    "{mid} {leaf} full={full} {rows:?}"
                );
            }
        }
    }

    #[test]
    fn python_module_reexports_class_and_constant() {
        let leaf = r#"from pkg.mid import C, VALUE
from .mid import Public as Widget, LIMIT as limit
import pkg.mid as m

def uses():
    obj = C()
    obj.run()
    return VALUE

def renamed():
    obj = Widget()
    obj.run()
    return limit

def qualified():
    obj = m.Public()
    obj.run()
    return m.LIMIT

def shadow(limit):
    return limit
"#;
        let inv = inventory(
            &[
                (
                    "pkg/base.py",
                    "class C:\n    def run(self): pass\nVALUE = 42",
                ),
                (
                    "pkg/mid.py",
                    "from .base import C, VALUE, C as Public, VALUE as LIMIT",
                ),
                ("pkg/leaf.py", leaf),
            ],
            true,
        );
        let mut rows = Vec::new();
        resolve(&inv, &mut |r| rows.push(r));
        signature::resolve(&inv, &mut |r| rows.push(r));
        for from in [":uses", ":renamed", ":qualified"] {
            for (kind, target) in [
                ("CONSTRUCTS", "pkg/base.py:class:C"),
                ("CALLS", "pkg/base.py:method:C.run"),
                ("READS_FIELD", "pkg/base.py:variable:VALUE"),
            ] {
                assert!(
                    has_edge(&rows, kind, from, target),
                    "{from} {kind} {rows:?}"
                );
            }
        }
        assert!(!has_edge(
            &rows,
            "READS_FIELD",
            ":shadow",
            "pkg/base.py:variable:VALUE"
        ));
    }

    #[test]
    fn python_module_reexports_stop_at_cycles_and_missing_names() {
        for mid in [
            "from pkg.loop import f",
            "from pkg.base import other",
            "from pkg.base import *",
        ] {
            let rows = snapshot(
                &[
                    (
                        "pkg/base.py",
                        "__all__ = ['other']\ndef f(): pass\ndef other(): pass",
                    ),
                    ("pkg/mid.py", mid),
                    ("pkg/loop.py", "from pkg.mid import f"),
                    (
                        "pkg/leaf.py",
                        "from pkg.mid import f\nimport pkg.mid as m\ndef uses(): f(); m.f()",
                    ),
                ],
                true,
            );
            assert!(
                !rows
                    .iter()
                    .any(|r| r.from_id.ends_with(":uses") && r.kind == "CALLS"),
                "{mid} {rows:?}"
            );
        }
    }

    #[test]
    fn python_module_reexports_have_no_hop_limit() {
        let mut files = vec![("pkg/base.py".to_string(), "def f(): pass".to_string())];
        let mut prev = "base".to_string();
        for i in 0..12 {
            let name = format!("mid{i}");
            files.push((format!("pkg/{name}.py"), format!("from .{prev} import f")));
            prev = name;
        }
        files.push((
            "pkg/leaf.py".into(),
            format!("from .{prev} import f\ndef uses(): f()"),
        ));
        let files: Vec<_> = files
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        assert!(has_edge(
            &snapshot(&files, true),
            "CALLS",
            ":uses",
            "pkg/base.py:function:f"
        ));
    }

    #[test]
    fn a_star_imported_module_is_parsed_once_per_snapshot() {
        let mut owned = vec![(
            "shared.py".to_owned(),
            "def sharedFn():\n    return 1".to_owned(),
        )];
        for i in 0..10 {
            owned.push((
                format!("c{i}.py"),
                format!("from shared import *\ndef call{i}():\n    return sharedFn()"),
            ));
        }
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        crate::syntax::python_scopes::FROM_IMPORT_PARSES.with(|n| n.set(0));
        let rows = snapshot(&files, true);
        let parses = crate::syntax::python_scopes::FROM_IMPORT_PARSES.with(|n| n.get());
        for i in 0..10 {
            assert!(
                has_edge(
                    &rows,
                    "CALLS",
                    &format!("c{i}.py:function:call{i}"),
                    "shared.py:function:sharedFn"
                ),
                "{rows:?}"
            );
        }
        // Ten callers and the shared module, each parsed once.
        assert_eq!(parses, 11);
    }

    #[test]
    fn every_local_commonjs_name_form_keeps_a_script_global() {
        // Each script binds require, module or exports locally in one way,
        // so it is not CommonJS and its sibling function stays global.
        let local = [
            "function require(id) { return id; }\nrequire(\"x\");",
            "const load = function require(x) { if (x) require(); return 1; };",
            "function* require() {}\nrequire();",
            "const gen = function* require() { require(); };",
            "const f = (require) => require(\"x\");",
            "const f = require => require(\"x\");",
            "function f({ require }) { return require(\"x\"); }",
            "function f([require]) { return require(\"x\"); }",
            "function f(require = null) { return require(\"x\"); }",
            "function f(...require) { return require(\"x\"); }",
            "const o = { m(require) { return require(\"x\"); } };",
            "try {} catch (require) { require(\"x\"); }",
            "try {} catch ({ require }) { require(\"x\"); }",
            "var require = function () {};\nrequire(\"x\");",
            "let module = {};\nmodule.exports = 1;",
            "const exports = {};\nexports.a = 1;",
            "const { require } = loader;\nrequire(\"x\");",
            "const [require] = list;\nrequire(\"x\");",
            "class module {}\nmodule.exports = 1;",
            "const C = class require { m() { return require(); } };",
        ];
        let mut owned = vec![];
        for (i, form) in local.iter().enumerate() {
            owned.push((
                format!("forms/bind{i}.js"),
                format!("{form}\nfunction bindSib{i}() {{ return 1; }}"),
            ));
        }
        // A CommonJS file with a nested binding of the same name stays a
        // module: the nested binding does not cover the top-level use.
        let commonjs = [
            "module.exports = { test(module) { return module; } };",
            "list.map(module => module.name);\nmodule.exports = 1;",
            "function wrap(exports) { return exports; }\nexports.a = 1;",
            "function load(require) { return require; }\nconst fs = require(\"fs\");",
            "const f = function module() {};\nmodule.exports = f;",
        ];
        for (i, form) in commonjs.iter().enumerate() {
            owned.push((
                format!("forms/cjs{i}.js"),
                format!("{form}\nfunction cjsSib{i}() {{ return 1; }}"),
            ));
        }
        // Where a binding is seen: var hoists to the function or program
        // from any block, as does a plain function declaration in a block,
        // and a binding covers uses before it. let, const, class and
        // generator declarations stay in their block, and nothing declared
        // inside an inner function covers a use outside it.
        let scoped = [
            ("if (a) { var require = f; }\nrequire(\"x\");", true),
            ("for (var require of list) {}\nrequire(\"x\");", true),
            (
                "for (var require = f; ; ) { break; }\nrequire(\"x\");",
                true,
            ),
            (
                "switch (a) { case 1: var require = f; }\nrequire(\"x\");",
                true,
            ),
            ("lbl: { var require = f; }\nrequire(\"x\");", true),
            ("with (o) { var require = f; }\nrequire(\"x\");", true),
            (
                "try {} catch (e) { var require = f; }\nrequire(\"x\");",
                true,
            ),
            ("if (a) { function require() {} }\nrequire(\"x\");", true),
            ("require(\"x\");\nvar require = f;", true),
            ("require(\"x\");\nfunction require() {}", true),
            (
                "function g() { var require = f; return require(\"x\"); }",
                true,
            ),
            ("if (a) { let require = f; }\nrequire(\"x\");", false),
            ("for (let require of list) {}\nrequire(\"x\");", false),
            (
                "switch (a) { case 1: let require = f; }\nrequire(\"x\");",
                false,
            ),
            (
                "try {} catch (e) { const require = f; }\nrequire(\"x\");",
                false,
            ),
            ("{ class require {} }\nrequire(\"x\");", false),
            ("if (a) { function* require() {} }\nrequire(\"x\");", false),
            ("function g() { var require = f; }\nrequire(\"x\");", false),
            (
                "const h = () => { var module = {}; };\nmodule.exports = 1;",
                false,
            ),
        ];
        for (i, (form, _)) in scoped.iter().enumerate() {
            owned.push((
                format!("forms/scope{i}.js"),
                format!("{form}\nfunction scopeSib{i}() {{ return 1; }}"),
            ));
        }
        // An AMD loader call keeps a browser script global.
        owned.push((
            "forms/amd.js".into(),
            "require([\"dep\"], function (dep) { return dep; });\nfunction amdSib() { return 1; }"
                .into(),
        ));
        // A TypeScript class named exports is a local binding too.
        owned.push((
            "forms/tsclass.ts".into(),
            "class exports { static value = 0; }\nexports.value = 1;\nfunction bindSibTsClass() { return 1; }".into(),
        ));
        // TypeScript declares a global require with a signature.
        owned.push((
            "forms/ambient.ts".into(),
            "declare function require(id: string): any;\nrequire(\"x\");\nfunction bindSibTs() { return 1; }".into(),
        ));
        // A label named require is not a binding: the call stays CommonJS.
        owned.push((
            "forms/label.js".into(),
            "require: for (;;) { break require; }\nrequire(\"x\");\nfunction labelSib() { return 1; }".into(),
        ));
        let calls = (0..local.len())
            .map(|i| format!("bindSib{i}();"))
            .chain((0..commonjs.len()).map(|i| format!("cjsSib{i}();")))
            .chain((0..scoped.len()).map(|i| format!("scopeSib{i}();")))
            .collect::<String>();
        owned.push((
            "forms/use.js".into(),
            format!("function useForms() {{ {calls} bindSibTs(); bindSibTsClass(); labelSib(); amdSib(); }}"),
        ));
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let rows = snapshot(&files, true);
        let calls = |to: &str| has_edge(&rows, "CALLS", "use.js:function:useForms", to);
        for i in 0..local.len() {
            assert!(
                calls(&format!("bind{i}.js:function:bindSib{i}")),
                "{}",
                local[i]
            );
        }
        assert!(calls("ambient.ts:function:bindSibTs"), "{rows:?}");
        assert!(calls("tsclass.ts:function:bindSibTsClass"), "{rows:?}");
        assert!(!calls("label.js:function:labelSib"), "{rows:?}");
        for i in 0..commonjs.len() {
            assert!(
                !calls(&format!("cjs{i}.js:function:cjsSib{i}")),
                "{}",
                commonjs[i]
            );
        }
        assert!(calls("amd.js:function:amdSib"), "{rows:?}");
        for (i, (form, local)) in scoped.iter().enumerate() {
            assert_eq!(
                calls(&format!("scope{i}.js:function:scopeSib{i}")),
                *local,
                "{form}"
            );
        }
    }

    #[test]
    fn python_workspace_candidates_prefer_implementations_but_keep_stub_only_names() {
        let mut files = [
            ("mod.pyi", "def f() -> None: ...\ndef stub_only() -> None: ...\nclass Box:\n    def save(self) -> None: ..."),
            ("mod.py", "def f(): pass\nclass Box:\n    def save(self): pass"),
            ("app.py", "from mod import *\ndef run():\n    f()\n    stub_only()\n    box = Box()\n    box.save()"),
        ];
        for _ in 0..2 {
            for full in [false, true] {
                let rows = snapshot(&files, full);
                let from = "app.py:function:run";
                if !full {
                    assert!(
                        !rows
                            .iter()
                            .any(|r| r.from_id.ends_with(from) && r.resolution == "name_only"),
                        "{rows:?}"
                    );
                    continue;
                }
                assert!(
                    rows.iter().any(|r| r.from_id.ends_with(from)
                        && r.to_id.ends_with("mod.py:function:f")
                        && r.confidence == 0.68),
                    "{rows:?}"
                );
                assert!(
                    has_edge(&rows, "CALLS", from, "mod.pyi:function:stub_only"),
                    "{rows:?}"
                );
                assert!(
                    has_edge(&rows, "CONSTRUCTS", from, "mod.py:class:Box"),
                    "{rows:?}"
                );
                assert!(
                    has_edge(&rows, "CALLS", from, "mod.py:method:Box.save"),
                    "{rows:?}"
                );
                assert!(
                    !rows.iter().any(|r| r.from_id.ends_with(from)
                        && r.to_id.contains("mod.pyi:")
                        && !r.to_id.ends_with("stub_only")),
                    "{rows:?}"
                );
            }
            files.swap(0, 1);
        }
    }

    #[test]
    fn python_dotted_calls_prefer_implementation_over_stub() {
        for app in ["app.py", "app.pyi"] {
            let files = [
                ("mod.pyi", "def f() -> None: ...\nclass Box: ..."),
                ("mod.py", "def f(): pass\nclass Box: pass"),
                (app, "import mod as m\nm.f()\ndef run(): m.f(); m.Box()"),
            ];
            for full in [false, true] {
                let rows = snapshot(&files, full);
                assert!(
                    !rows
                        .iter()
                        .any(|r| r.from_id.contains(app) && r.to_id.contains("mod.pyi")),
                    "{rows:?}"
                );
                assert!(has_edge(
                    &rows,
                    "CALLS",
                    &format!("{app}:function:run"),
                    "mod.py:function:f"
                ));
                assert!(has_edge(
                    &rows,
                    "CONSTRUCTS",
                    &format!("{app}:function:run"),
                    "mod.py:class:Box"
                ));
            }
        }
    }

    #[test]
    fn rust_and_php_imports_keep_the_original_member() {
        let rows=snapshot(&[
            ("src/main.rs","use crate::worker::real as alias;\nfn main(){alias();}"),
            ("src/worker.rs","pub fn real() {}"),
            ("App.php","<?php\nuse Lib\\User as Profile;\nuse function Lib\\greet as hello;\nfunction app(){ hello(); Profile::speak(); }"),
            ("User.php","<?php\nnamespace Lib;\nclass User { public static function speak(){} }"),
            ("Functions.php","<?php\nnamespace Lib;\nfunction greet() {}"),
        ],true);
        for (from, to) in [
            ("main.rs:function:main", "worker.rs:function:real"),
            ("App.php:function:app", "Functions.php:function:Lib.greet"),
            ("App.php:function:app", "User.php:method:Lib.User.speak"),
        ] {
            assert!(has_edge(&rows, "CALLS", from, to), "{rows:?}");
        }
    }

    #[test]
    fn nested_go_module_uses_nearest_manifest_in_both_passes() {
        for declaration in [
            "module example.org/tools // tool module",
            "module (\n  \"example.org/tools\" // tool module\n)",
        ] {
            let rows = snapshot(
                &[
                    ("go.mod", "module other"),
                    ("tools/go.mod", declaration),
                    ("tools/lib/lib.go", "package lib\nfunc Work() {}"),
                    (
                        "tools/main.go",
                        "package main\nimport \"example.org/tools/lib\"\nfunc main(){lib.Work()}",
                    ),
                ],
                true,
            );
            assert!(
                has_edge(
                    &rows,
                    "IMPORTS",
                    "file:tools/main.go",
                    "file:tools/lib/lib.go"
                ),
                "{rows:?}"
            );
            assert!(
                has_edge(
                    &rows,
                    "CALLS",
                    "main.go:function:main",
                    "lib.go:function:Work"
                ),
                "{rows:?}"
            );
        }
    }

    #[test]
    fn typed_receivers_and_nested_constructor_calls() {
        let files = [(
            "handler.ts",
            r#"class Service {
    load() {}
}
class Handler {
    private api = inject(Service);
    status: number;
    run() {
        this.api.load();
        this.status = this.status + 1;
    }
}
function check() {
    return wrap(new Service().load());
}
"#,
        )];
        let rows = snapshot(&files, true);
        let relation = |kind: &str, detail: &str| {
            rows.iter()
                .find(|r| r.kind == kind && r.evidence.first().is_some_and(|e| e.detail == detail))
                .unwrap()
        };
        assert_eq!(relation("CALLS", "api.load").confidence, 0.8);
        assert!(relation("CALLS", "new Service().load")
            .to_id
            .ends_with(":method:Service.load"));
        for kind in ["READS_FIELD", "WRITES_FIELD"] {
            assert!(relation(kind, "this.status")
                .to_id
                .ends_with(":field:Handler.status"));
        }
        let fast = snapshot(&files, false);
        assert!(!fast
            .iter()
            .any(|r| r.to_id.ends_with(":method:Service.load") || r.kind.ends_with("_FIELD")));
    }

    #[test]
    fn external_imports_and_async_calls_use_distinct_evidence() {
        let rows = snapshot(
            &[(
                "worker.ts",
                r#"import {send} from 'transport';
async function work() { await run(); send(); }
function run() {}
"#,
            )],
            true,
        );
        let external = rows
            .iter()
            .find(|r| r.to_id == "external:symbol:transport.send")
            .unwrap();
        assert_eq!(external.evidence[0].kind, "imported_call_site");
        assert_eq!(external.evidence[0].detail, "send");
        let call = rows.iter().find(|r| r.kind == "ASYNC_CALLS").unwrap();
        assert_eq!(call.evidence[0].kind, "async_call_site");
        assert_eq!(call.evidence[0].detail, "run");
        assert_eq!(call.confidence, 0.85);
    }

    #[test]
    fn imports_allow_callable_variables_for_receiver_calls() {
        let rows = snapshot(
            &[
                ("api.ts", "export const element = injector.get();\n"),
                (
                    "use.ts",
                    "import * as api from './api';\nfunction make() { api.element(); }\n",
                ),
            ],
            true,
        );
        let edge = rows
            .iter()
            .find(|r| r.kind == "CALLS" && r.to_id.ends_with(":variable:element"))
            .unwrap();
        assert_eq!(edge.resolution, "import_resolved");
        assert_eq!(edge.evidence[0].detail, "api.element");
    }

    #[test]
    fn module_selectors_and_bare_imports_in_python() {
        let rows=snapshot(&[("paths.py","import os\nfrom io import StringIO\ndef collect(p):\n    b = StringIO()\n    return os.path.basename(p)\n")],true);
        let external: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.target_kind == "external")
            .map(|r| (r.to_id.as_str(), r.evidence[0].detail.as_str()))
            .collect();
        assert_eq!(
            external,
            [
                ("external:symbol:io.StringIO", "StringIO"),
                ("external:symbol:os.path.basename", "basename")
            ]
        );
    }

    #[test]
    fn full_receiver_calls_preserve_language_specific_evidence() {
        let examples = [
            (
                "parser.rs",
                "struct Parser;\nimpl Parser { fn parse(&self) {} }\n\
                 fn run() { let parser = Parser::new(); parser.parse(); }\n",
                "Parser.parse",
                "parser.parse",
                0.85,
            ),
            (
                "Box.java",
                "class Box {\n  int span() { return 1; }\n  void use() { new Box().span(); }\n}\n",
                "Box.span",
                "new Box().span",
                0.78,
            ),
            (
                "job.rb",
                "class Job\n  def run\n    perform\n  end\n  def perform\n    true\n  end\nend\n",
                "Job.perform",
                "perform",
                0.85,
            ),
            (
                "Service.cs",
                "public class Service { public void Run() {} }\npublic class Handler {\n  \
                 public Service Target {get;set;}\n  public void Invoke() { Target.Run(); }\n}\n",
                "Service.Run",
                "Target.Run",
                0.8,
            ),
            (
                // The exact same-file method wins before extension dispatch.
                "task.kt",
                "class Task {\n  fun run() {}\n}\nfun Task.execute() { run() }\n",
                "Task.run",
                "run",
                0.92,
            ),
        ];
        for (path, code, target, detail, confidence) in examples {
            let rows = snapshot(&[(path, code)], true);
            let edge = rows
                .iter()
                .find(|r| r.kind == "CALLS" && r.to_id.ends_with(target))
                .unwrap_or_else(|| panic!("{path} did not resolve {target}"));
            assert_eq!(edge.confidence, confidence, "{path}");
            assert_eq!(edge.evidence[0].detail, detail, "{path}");
        }
    }

    #[test]
    fn python_parser_recovery_keeps_external_fallback_distinct_from_shadowing() {
        for (source, expected) in [
            (
                "from lib import compute\ndef run():\n    return compute(1)\nbroken = (\n",
                true,
            ),
            (
                "from lib import compute\ndef run(compute):\n    return compute(1)\n",
                false,
            ),
        ] {
            let rows = snapshot(&[("app.py", source)], true);
            assert_eq!(
                rows.iter()
                    .any(|r| r.kind == "CALLS" && r.to_id == "external:symbol:lib.compute"),
                expected
            );
        }
    }

    #[test]
    fn python_selector_imports_follow_the_file_extension_and_sort_modules() {
        let code = "#!/usr/bin/env python3\nimport signals\ndef run():\n    signals.z.stop()\n    signals.a.stop()\n";
        for (path, expected) in [
            (
                "tool.py",
                vec![
                    "external:symbol:signals.a.stop",
                    "external:symbol:signals.z.stop",
                ],
            ),
            ("tool", vec![]),
        ] {
            let rows = snapshot(&[(path, code)], true);
            let calls = rows
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| r.to_id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(calls, expected, "{path}");
        }
    }

    #[test]
    fn full_imported_receiver_reaches_a_macro_but_bare_calls_ignore_it() {
        let rows = snapshot(
            &[
                ("logging.h", "#define trace(value) do {} while(0)\n"),
                (
                    "app.py",
                    "import logging\ndef run():\n    logging.trace(1)\n",
                ),
                ("main.m", "trace(1);\n"),
            ],
            true,
        );
        let edge = rows
            .iter()
            .find(|r| r.kind == "CALLS" && r.to_id.ends_with(":macro:trace"))
            .unwrap();
        assert_eq!(edge.resolution, "import_resolved");
        assert_eq!(edge.evidence[0].detail, "logging.trace");
        assert!(!rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.from_id.ends_with("main.m")));
    }

    #[test]
    fn nested_python_header_can_forward_enclosing_parameters() {
        let rows = snapshot(
            &[(
                "outer.py",
                "def outer(arg):\n    def inner(arg):\n        return arg\n    return inner\n",
            )],
            true,
        );
        assert!(rows
            .iter()
            .any(|r| r.kind == "DATA_FLOWS" && r.evidence[0].detail == "arg -> inner()"));
        assert!(!rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.evidence[0].detail == "inner"));
    }

    #[test]
    fn dart_setter_and_objective_c_messages_have_receiver_evidence() {
        let cases = [
            ("code.dart","class Request {\n  set data(String body) {}\n}\nvoid send() {\n  var req = Request();\n  req.data = 'body';\n}\n","req.data"),
            ("code.m","@implementation Example\n- (int)read { return 1; }\n- (int)run { return [self read]; }\n@end\n","self.read"),
        ];
        for (path, code, detail) in cases {
            let rows = snapshot(&[(path, code)], true);
            assert!(
                rows.iter()
                    .any(|r| r.kind == "CALLS" && r.evidence[0].detail == detail),
                "{path}"
            );
        }
    }

    #[test]
    fn computed_require_and_malformed_python_alias_keep_authored_target() {
        for (path, code, expected) in [
            ("loader.js", "const prefix = 'node:'\nconst mod = prefix + 'fs'\nconst fs = require(mod)\nfunction load(path) { return fs.readFileSync(path); }\n", "external:symbol:node:fs.readFileSync"),
            ("app.py", "from source import compute as c\ndef run():\n    return c(1)\nbroken=(\n", "external:symbol:source.compute"),
        ] {
            let rows=snapshot(&[(path,code)],true);
            assert!(rows.iter().any(|r|r.kind=="CALLS"&&r.to_id==expected),"{path}");
        }
    }

    #[test]
    fn julia_arguments_and_php_heredoc_are_not_method_calls() {
        for (path, code) in [
            ("scope.jl", "module Scope\nhelper() = 1\nrun(helper) = helper()\nend\n"),
            ("sender.php", "<?php\nclass Transport { public static function leak() {} }\nfunction send() {\n  # Transport::leak()\n  $x = <<<TXT\nTransport::leak()\nTXT;\n}\n"),
        ] {
            let rows=snapshot(&[(path,code)],true);
            assert!(!rows.iter().any(|r|r.kind=="CALLS"&&matches!(r.evidence[0].detail.as_str(),"helper"|"Transport::leak")),"{path}");
        }
    }

    #[test]
    fn nested_factory_disambiguates_receiver_overload_across_files() {
        let rows=snapshot(&[
            ("Events.java","class Events {\n  public static void send(Other value) {}\n  public static void send(Payload value) {}\n}\n"),
            ("Producer.java","class Producer {\n  Payload build() { return new Payload(); }\n  void publish() { Events.send(build()); }\n}\n"),
        ],true);
        let edge = rows
            .iter()
            .find(|r| r.kind == "CALLS" && r.evidence[0].detail == "Events.send")
            .unwrap();
        assert_eq!(edge.resolution, "type_inferred");
        assert_eq!(edge.confidence, 0.78);
        assert!(edge.reason.contains("nested argument return type"));
    }

    #[test]
    fn malformed_top_level_alias_uses_original_name() {
        let rows = snapshot(
            &[("app.py", "from one import compute as c\nc(1)\nbroken=(\n")],
            true,
        );
        let edge = rows.iter().find(|r| r.kind == "CALLS").unwrap();
        assert_eq!(edge.from_id, "file:app.py");
        assert_eq!(edge.to_id, "external:symbol:one.compute");
        assert_eq!(edge.evidence[0].detail, "compute");
        assert_eq!(edge.evidence[0].start_line, 0);
    }

    #[test]
    fn perl_generic_and_arrow_scanners_apply_different_comment_masks() {
        let rows = snapshot(
            &[(
                "lib/App.pm",
                r#"package App;
sub set_variable { return 1 }
sub ignored { return 2 }
sub read_config {
    # $object->ignored
    # overrides the previous one.
    set_variable($name, $value);
}
"#,
            )],
            true,
        );
        let receivers = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.reason.starts_with("Perl receiver"))
            .map(|r| (r.evidence[0].detail.as_str(), r.confidence))
            .collect::<Vec<_>>();
        assert_eq!(receivers, [("one.set_variable", 0.68)]);
    }

    #[test]
    fn perl_reassignment_invalidates_package_inference() {
        let rows=snapshot(&[
            ("lib/Foo.pm","package Foo;\nsub greet { return 1 }\n"),
            ("lib/Other.pm","package Other;\nsub greet { return 2 }\n"),
            ("lib/App.pm","package App;\nsub run {\n  my $x = Foo->new;\n  ($x, $y) = fetch();\n  return $x->greet;\n}\n"),
        ],true);
        assert!(!rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.evidence[0].detail == "x.greet"));
    }

    #[test]
    fn ocaml_local_bindings_do_not_add_definition_candidates() {
        let files = [
            ("inside.ml", "let wrap () = let inner x = x in inner 1\n"),
            ("outside.ml", "let inner x = x\n"),
        ];
        for full in [false, true] {
            let inv = inventory(&files, full);
            let candidates: Vec<_> = inv
                .files
                .iter()
                .flat_map(|f| &f.symbols)
                .filter(|s| s.name == "inner")
                .map(|s| s.id.as_str())
                .collect();
            assert_eq!(candidates, ["local/unit:OCaml:outside.ml:function:inner"]);
            assert!(!snapshot(&files, full).iter().any(|r| r.kind == "CALLS"));
        }
    }

    #[test]
    fn ocaml_only_unshadowed_calls_reach_the_file_binding() {
        let control = "let helper x = x\nlet top () = helper 1\n";
        let source = r#"let helper x = x
let top () = helper 1
let via_let () = let helper y = y + 1 in helper 2
let via_match v = match v with | Some helper -> helper 3 | None -> 0
let via_guard v = match v with | Some helper when helper 1 -> 1 | _ -> 0
let via_fun () = List.iter (fun helper -> helper ()) []
let via_param helper = helper 1
let via_pair pair = let (helper, _) = pair in helper 1
let via_for () = for helper = 0 to 1 do helper 1 done
"#;
        for full in [false, true] {
            // Preserve the published ID even where a local used to collide.
            for (text, id) in [
                (control, "local/unit:OCaml:code.ml:function:helper"),
                (
                    source,
                    "local/unit:OCaml:code.ml:function:helper#sig:3b4f3d86334b22d1",
                ),
            ] {
                let inv = inventory(&[("code.ml", text)], full);
                let helpers: Vec<_> = inv.files[0]
                    .symbols
                    .iter()
                    .filter(|s| s.name == "helper")
                    .map(|s| s.id.as_str())
                    .collect();
                assert_eq!(helpers, [id]);
                let mut calls = Vec::new();
                resolve(&inv, &mut |r| {
                    if r.kind == "CALLS" {
                        calls.push((r.from_id, r.to_id));
                    }
                });
                assert_eq!(
                    calls,
                    [(
                        "local/unit:OCaml:code.ml:function:top".to_owned(),
                        id.to_owned()
                    )],
                    "full={full}"
                );
            }
        }
    }

    fn assert_ocaml_calls_by_line(source: &str, expected: &[(usize, usize)]) {
        for full in [false, true] {
            let inv = inventory(&[("code.ml", source)], full);
            let symbols = &inv.files[0].symbols;
            let line = |id: &str| symbols.iter().find(|s| s.id == id).unwrap().start_line;
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((line(&r.from_id), line(&r.to_id)));
                }
            });
            calls.sort_unstable();
            assert_eq!(calls, expected, "full={full}");
        }
    }

    #[test]
    fn ocaml_nonrecursive_rebinding_uses_the_previous_definition() {
        let source = r#"let solo x = x
let solo x = solo x
let later x = solo x
let rec solo x = solo x
let latest x = solo x
let local () = let rec solo x = solo x in solo 1
"#;
        // The recursive definition hides its predecessors even in its own body.
        assert_ocaml_calls_by_line(source, &[(2, 1), (3, 2), (5, 4)]);
    }

    #[test]
    fn ocaml_method_can_call_its_enclosing_recursive_binding() {
        let source = r#"let build n = n
let rec build n =
  object
    method again = build (n + 1)
  end
"#;
        assert_ocaml_calls_by_line(source, &[(4, 2)]);
    }

    #[test]
    fn ocaml_method_cannot_call_its_enclosing_nonrecursive_binding() {
        let source = r#"let build n =
  object
    method again = build (n + 1)
  end
"#;
        assert_ocaml_calls_by_line(&format!("let build n = n\n{source}"), &[(4, 1)]);
        assert_ocaml_calls_by_line(source, &[]);
    }

    #[test]
    fn ocaml_same_line_method_and_enclosing_binding_own_distinct_calls() {
        let source = r#"let build n = n
let step n = n + 1
let build n = let x = step n in object method again = build x end
"#;
        for full in [false, true] {
            let inv = inventory(&[("code.ml", source)], full);
            let endpoint = |id: &str| {
                let s = inv.files[0].symbols.iter().find(|s| s.id == id).unwrap();
                (s.name.as_str(), s.start_line)
            };
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((endpoint(&r.from_id), endpoint(&r.to_id)));
                }
            });
            calls.sort_unstable();
            assert_eq!(
                calls,
                [(("again", 3), ("build", 1)), (("build", 3), ("step", 2))],
                "full={full}"
            );
        }
    }

    #[test]
    fn ocaml_recursive_module_member_hides_the_outer_binding() {
        assert_ocaml_calls_by_line(
            "let build n = n\nmodule M = struct let rec build n = build (n - 1) end\n",
            &[],
        );
    }

    #[test]
    fn ocaml_recursive_group_hides_earlier_bindings() {
        let source = r#"let odd n = false
let before n = odd n
let rec even n = n = 0 || odd (n - 1)
and odd n = n <> 0 && even (n - 1)
let after n = even n
"#;
        // The recursive group binds both members before either body.
        assert_ocaml_calls_by_line(source, &[(2, 1), (3, 4), (4, 3), (5, 3)]);
    }

    #[test]
    fn ocaml_bare_calls_ignore_module_members_and_respect_label_bindings() {
        let source = r#"let helper x = x
module M = struct
  let helper x = x + 1
end
let top () = helper 1
let label ~helper = helper 1
let opt ?helper () = helper 1
let alias ~helper:f = helper 1
"#;
        assert_ocaml_calls_by_line(source, &[(5, 1), (8, 1)]);
    }

    #[test]
    fn ocaml_pattern_bindings_shadow_names_but_field_labels_do_not() {
        let source = r#"let helper x = x
let pun {helper} = helper 1
let renamed {helper = other} = helper other
let nested v = match v with | Some (_ as helper) -> helper 2 | None -> 0
"#;
        for full in [false, true] {
            let files = [("code.ml", source)];
            let inv = inventory(&files, full);
            let mut names: Vec<_> = inv.files[0]
                .symbols
                .iter()
                .map(|s| s.name.as_str())
                .collect();
            names.sort_unstable();
            assert_eq!(names, ["helper", "nested", "pun", "renamed"]);
            let rows = snapshot(&files, full);
            assert!(has_edge(&rows, "CALLS", ":renamed", ":helper"));
            assert_eq!(rows.iter().filter(|r| r.kind == "CALLS").count(), 1);
        }
    }

    #[test]
    fn ocaml_shadowed_argument_does_not_hide_the_callee() {
        let source = r#"let helper x = x
let apply f = f 1
let run helper = apply helper
"#;
        for full in [false, true] {
            let rows = snapshot(&[("code.ml", source)], full);
            assert!(has_edge(&rows, "CALLS", ":run", ":apply"));
            assert_eq!(rows.iter().filter(|r| r.kind == "CALLS").count(), 1);
        }
    }

    #[test]
    fn ocaml_local_values_are_not_reference_targets() {
        let files = [(
            "code.ml",
            "let run x =\n  let value = 1 in\n  consume x value\n",
        )];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            assert!(!rows.iter().any(|r| r.kind == "CALLS"), "full={full}");
        }
    }

    #[test]
    fn ocaml_reference_filter_only_applies_in_full_profile() {
        let files = [("code.ml", "let value = 1\nlet run x = consume x value\n")];
        for full in [false, true] {
            let rows = snapshot(&files, full);
            assert_eq!(
                rows.iter()
                    .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":function:value")),
                !full
            );
        }
    }

    #[test]
    fn swift_existential_property_falls_back_to_argument_labels() {
        let rows = snapshot(
            &[(
                "Request.swift",
                r#"protocol Delegate: AnyObject {
    func retry(after delay: Int)
}
class Session: Delegate {
    func retry(after delay: Int) {}
}
class Request {
    public private(set) weak var delegate: (any Delegate)?
    func run() {
        guard let delegate else { return }
        delegate.retry(after: 1)
    }
}
"#,
            )],
            true,
        );
        let calls = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.to_id.ends_with("Session.retry"))
            .map(|r| {
                (
                    r.evidence[0].detail.as_str(),
                    r.resolution.as_str(),
                    r.confidence,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(calls, [("delegate.retry", "signature", 0.66)]);
    }

    #[test]
    fn swift_optional_and_inout_receivers_ignore_multiline_text() {
        let rows = snapshot(
            &[(
                "Store.swift",
                r#"struct Buffer {
    mutating func clear() {}
}
struct Store {
    private var cache: Buffer?
    func run(_ value: inout Buffer) {
        cache?.clear()
        value.clear()
    }
    func describe(_ value: inout Buffer) {
        let message = """
            value.clear()
            """
    }
}
"#,
            )],
            true,
        );
        let mut calls = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.to_id.ends_with("Buffer.clear"))
            .map(|r| (r.evidence[0].detail.as_str(), r.confidence))
            .collect::<Vec<_>>();
        calls.sort_by_key(|r| r.0);
        assert_eq!(calls, [("cache.clear", 0.8), ("value.clear", 0.83)]);
    }
}

#[cfg(test)]
#[path = "../../edges/full_calls/sites_tests.rs"]
mod sites_tests;

#[cfg(test)]
pub(in crate::edges) use scope_chain::parse_counter;
