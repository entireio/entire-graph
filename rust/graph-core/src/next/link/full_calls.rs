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
        let perl_sites = lang == "Perl" && crate::next::use_family(lang);
        let mut tokens = (self.sites.is_some() || rust_sites || lang == "Lua" || perl_sites)
            .then(scip::Tokens::default);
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
            let language = self.source.call_language();
            if let Some(calls) =
                prepared.filter(|_| language == lang && std::ptr::eq(original, block))
            {
                calls.names(block, sites.as_mut(), bare)
            } else {
                resolver::scan_names_with_sites(block, false, language, false, sites.as_mut(), bare)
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
        if let Some(sites) = tokens.as_mut().filter(|_| perl_sites) {
            self.modules
                .perl_receiver_names(self.source, offset, block.len(), &mut names, sites);
        }
        let rust;
        let mut rust_modules = BTreeMap::new();
        if lang == "Rust" && self.source.use_rust_resolver() {
            self.rust_bare_sites(block, offset, &mut names, tokens.as_mut());
        }
        if lang == "Rust" && block.contains("::") {
            rust = resolver::masked(block);
            // On the selected route the syntax tree already distinguishes
            // parsed bare generics from names qualified by a type or module.
            if self.source.use_rust_resolver() {
                if let (Some(from), Some(tokens)) = (from, tokens.as_mut()) {
                    self.rust_generic_modules(from, block, offset, &mut names, tokens);
                }
            } else {
                for c in re!(r"\b([a-z_]\w*)\s*::\s*<[^()\n]+>\s*\(").captures_iter(&rust) {
                    let Some(name) = c.get(1) else {
                        continue;
                    };
                    if let Some(tokens) = &mut tokens {
                        tokens.push(name.as_str(), name.start());
                    }
                    names.insert(name.as_str(), false);
                }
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
