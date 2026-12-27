//! Static module calls in grammars with file, package and alias references.
use super::*;
use std::borrow::Cow;

impl Modules<'_> {
    pub(super) fn module_file(&self, f: &File, spec: &str) -> Option<usize> {
        let lang = f.language.as_str();
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == lang)
        };
        let relative = |s: &str| local(&clean(directory(&f.path), s));
        if spec.starts_with('/') || spec.is_empty() {
            return None;
        }
        match lang {
            "Perl" | "Elixir" => self.declared.get(&(lang, spec)).copied().flatten(),
            "Dart" if spec.starts_with("package:") => {
                let (name, file) = spec.strip_prefix("package:")?.split_once('/')?;
                if name.is_empty() || file.split('/').any(|c| matches!(c, "" | "." | "..")) {
                    return None;
                }
                let mut root = directory(&f.path);
                loop {
                    if let Some(package) = self.pubspecs.get(root) {
                        return if *package == name {
                            local(&clean(root, &format!("lib/{file}")))
                        } else {
                            None
                        };
                    }
                    if root.is_empty() {
                        return None;
                    }
                    root = directory(root);
                }
            }
            "Dart" if !spec.contains(':') => relative(spec),
            "Bash" => relative(spec).or_else(|| local(&clean("", spec))),
            // Path literals keep their dots. Luau's file resolver also
            // handles its extension precedence and directory initializers.
            "Lua" if spec.starts_with("./") || spec.starts_with("../") => self
                .local
                .import(&f.path, spec)
                .filter(|&i| self.inv.files[i].language == lang)
                .or_else(|| relative(spec))
                .or_else(|| relative(&format!("{spec}.lua")))
                .or_else(|| relative(&format!("{spec}/init.lua"))),
            "Lua" => {
                let path = spec.replace('.', "/");
                for raw in [format!("{path}.lua"), format!("{path}/init.lua")] {
                    if let Some(i) = local(&raw).or_else(|| relative(&raw)) {
                        return Some(i);
                    }
                }
                None
            }
            _ => None,
        }
    }

    // The Dart library a file belongs to: the file named by its `part of`,
    // or the file itself, with the part files that library declares.
    fn dart_library(&self, f: &File) -> Vec<usize> {
        fn sites(f: &File) -> Option<&crate::syntax::module_sites::Sites> {
            f.module_sites.as_deref()
        }
        let Some(here) = self.local.file(&f.path) else {
            return vec![];
        };
        let root = sites(f)
            .and_then(|s| s.part_of.as_deref())
            .and_then(|spec| self.module_file(f, spec))
            .unwrap_or(here);
        let library = &self.inv.files[root];
        let mut files = vec![root];
        for spec in sites(library).map_or(&[][..], |s| &s.parts[..]) {
            if let Some(part) = self.module_file(library, spec) {
                files.push(part);
            }
        }
        files.sort_unstable();
        files.dedup();
        files
    }

    // Files that can declare `name` as seen through an import of `target`:
    // its library, and the libraries it re-exports without hiding the name.
    fn dart_exported(&self, target: usize, name: &str) -> Vec<usize> {
        let mut out = vec![];
        let mut queue = vec![target];
        let mut seen = HashSet::new();
        while let Some(i) = queue.pop() {
            if !seen.insert(i) || seen.len() > 32 {
                continue;
            }
            let file = &self.inv.files[i];
            let library = self.dart_library(file);
            // A library's own declaration hides a re-exported namesake.
            let declared = library.iter().any(|&j| {
                self.inv.files[j]
                    .symbols
                    .iter()
                    .any(|s| s.name == name && s.container_id.is_empty() && !s.local)
            });
            out.extend(library);
            let Some(sites) = file.module_sites.as_deref().filter(|_| !declared) else {
                continue;
            };
            for export in &sites.exports {
                if export
                    .filters
                    .iter()
                    .all(|(show, names)| *show == names.iter().any(|n| n == name))
                {
                    queue.extend(self.module_file(file, &export.spec));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    pub(in crate::edges) fn module_calls<'s>(
        &self,
        f: &File,
        global: &ByName,
        source: &'s str,
        emit: &mut dyn FnMut(Relation),
        positions: Option<&scip::Sites<'_>>,
    ) -> Cow<'s, str> {
        let Some(sites) = &f.module_sites else {
            return Cow::Borrowed(source);
        };
        let mut masked = None;
        let lang = f.language.as_str();
        let mut lua_exports = HashMap::new();
        let mut owners = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .collect::<Vec<_>>();
        // Records on one line are ordered by name, not byte offset.
        owners.sort_by_key(|s| s.source_start_byte);
        let mut owners = owners.into_iter().peekable();
        let mut enclosing = vec![];
        let library = (lang == "Dart")
            .then(|| sites.part_of.as_deref())
            .flatten()
            .and_then(|spec| self.module_file(f, spec))
            .map(|i| &self.inv.files[i])
            .filter(|l| l.id != f.id);
        for call in &sites.calls {
            let at = call.span.start;
            while let Some(owner) = owners.next_if(|s| s.source_start_byte <= at) {
                enclosing.push(owner);
            }
            while enclosing.last().is_some_and(|s| s.source_end_byte <= at) {
                enclosing.pop();
            }
            let from = enclosing.last().map_or(&f.id, |s| &s.id);
            let relation = || Relation {
                from_id: from.clone(),
                kind: "CALLS".into(),
                confidence: 0.9,
                relation_scope: "module".into(),
                resolution: "import_resolved".into(),
                reason: "call resolved through module reference".into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new(
                    "call_site",
                    &f.path,
                    call.line,
                    call.line,
                    &call.name,
                )],
                ..Default::default()
            };
            if call.script {
                if let Some(i) = self.module_file(f, &call.name) {
                    let target = &self.inv.files[i];
                    if target.id != f.id {
                        let mut edge = relation();
                        edge.to_id = target.id.clone();
                        edge.target_kind = "file".into();
                        edge.reason = "shell command resolved to script".into();
                        emit(edge);
                    }
                }
                continue;
            }
            // A Dart part file sees the imports of the library it belongs to.
            let visible = sites
                .imports
                .iter()
                .filter(|i| i.scope.contains(&at))
                .map(|i| (f, i))
                .chain(library.iter().flat_map(|l| {
                    l.module_sites
                        .iter()
                        .flat_map(move |s| s.imports.iter().map(move |i| (*l, i)))
                }));
            let name = &call.name;
            let (first, rest) = name.split_once('.').unwrap_or((name, ""));
            let found = visible.clone().rev().find(|(_, i)| i.alias == first);
            let alias = found.map(|(_, i)| i);
            // An import inherited from the library is outside every scope of
            // this part file; its offsets belong to the other file.
            let inherited = found.is_some_and(|(owner, _)| owner.id != f.id);
            let mut selected = vec![];
            let mut excluded = false;
            let shadow = sites
                .locals
                .get(first)
                .filter(|_| alias.is_some() || (lang == "Dart" && rest.is_empty()))
                .and_then(|declarations| {
                    declarations.iter().rev().find(|local| {
                        local.scope.contains(&at)
                            && (inherited
                                || alias
                                    .is_none_or(|import| local.scope.start > import.scope.start))
                    })
                });
            let member = if lang == "Bash" {
                name.as_str()
            } else {
                name.rsplit('.').next().unwrap()
            };
            let candidates = global
                .get(member)
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| s.language == lang && !s.local);
            match lang {
                "Lua" | "Dart" if shadow.is_some() => {
                    // A parameter or local value has no static target. Suppress
                    // bare-name fallback for it, but keep a nested function.
                    // A Dart call in that function's scope binds it even
                    // though its local flag hides it from every other site.
                    if let Some(pos) = shadow.and_then(|s| s.function).filter(|_| rest.is_empty()) {
                        selected.extend(global.get(member).into_iter().flatten().filter(|s| {
                            s.language == lang
                                && (lang == "Dart" || !s.local)
                                && s.file_path == f.path
                                && s.source_start_byte == pos
                        }));
                    }
                }
                "Perl" | "Elixir" => {
                    let expected = if let Some(i) = alias {
                        format!("{}.{rest}", i.spec)
                    } else {
                        name.to_owned()
                    };
                    selected.extend(candidates.filter(|s| s.qualified_name == expected));
                    if lang == "Elixir" && !selected.is_empty() {
                        let first = selected[0];
                        // Multiple clauses of one module/function/arity form
                        // a single callable. Use its first source declaration.
                        if selected.iter().all(|s| {
                            s.file_path == first.file_path && s.container_id == first.container_id
                        }) {
                            let target = self
                                .local
                                .file(&first.file_path)
                                .and_then(|i| self.inv.files[i].module_sites.as_deref());
                            if let Some(target) = target {
                                selected.retain(|s| {
                                    target
                                        .clauses
                                        .get(&s.source_start_byte)
                                        .zip(call.arity.as_ref())
                                        .is_some_and(|(range, arity)| range.contains(arity))
                                });
                                excluded = selected.is_empty();
                                selected.sort_by_key(|s| s.source_start_byte);
                                selected.truncate(1);
                            }
                        }
                    }
                }
                "Lua" => {
                    let Some(i) = alias else { continue };
                    if let Some(target) = self.module_file(f, &i.spec) {
                        let file = &self.inv.files[target];
                        if let Some(end) = file
                            .module_sites
                            .as_ref()
                            .and_then(|s| s.lua_exports.get(rest))
                        {
                            // Resolve the declaration itself. A field can export a
                            // local function under a different name.
                            let functions = lua_exports.entry(target).or_insert_with(|| {
                                file.symbols
                                    .iter()
                                    .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
                                    .map(|s| (s.source_end_byte, s))
                                    .collect::<HashMap<_, _>>()
                            });
                            selected.extend(functions.get(end).copied());
                        }
                    }
                    // Never fall back to an unrelated or private short name.
                    excluded = true;
                }
                "Bash" | "Dart" => {
                    let expected = if alias.is_some() { rest } else { name };
                    if lang == "Dart" && expected.starts_with('_') {
                        continue;
                    }
                    if lang == "Dart" && rest.is_empty() {
                        if let Some(owner) = enclosing
                            .last()
                            .filter(|s| s.kind == "method" && !s.container_id.is_empty())
                        {
                            selected.extend(candidates.clone().filter(|s| {
                                s.kind == "method"
                                    && s.container_id == owner.container_id
                                    && !s
                                        .qualified_name
                                        .rsplit_once('.')
                                        .is_some_and(|(class, name)| class == name)
                            }));
                        }
                    }
                    let candidates = candidates.filter(|s| {
                        s.qualified_name == expected
                            && (lang != "Dart" || s.kind != "function" || s.container_id.is_empty())
                    });
                    if selected.is_empty() && alias.is_none() {
                        // A Dart default constructor and its class have the
                        // same short name. Only the class denotes construction.
                        selected.extend(candidates.clone().filter(|s| s.file_path == f.path));
                    }
                    if selected.is_empty() && alias.is_none() && lang == "Dart" {
                        // A library and its parts share one scope.
                        let library = self.dart_library(f);
                        selected.extend(
                            candidates
                                .clone()
                                .filter(|s| library.iter().any(|&i| self.path(i) == s.file_path)),
                        );
                    }
                    if selected.is_empty() {
                        for (owner, import) in visible
                            .filter(|(_, i)| i.alias == alias.map_or("", |i| i.alias.as_str()))
                        {
                            let root = expected.split('.').next().unwrap_or(expected);
                            let Some(target) = self.module_file(owner, &import.spec) else {
                                continue;
                            };
                            let files = if lang == "Dart" {
                                self.dart_exported(target, root)
                            } else {
                                vec![target]
                            };
                            let mut matching = candidates
                                .clone()
                                .filter(|s| files.iter().any(|&i| s.file_path == self.path(i)));
                            if import
                                .filters
                                .iter()
                                .any(|(show, names)| *show != names.iter().any(|n| n == root))
                            {
                                // A filtered import can only hide its own names.
                                // Keep unrelated fallback calls visible.
                                excluded |= matching.next().is_some();
                                continue;
                            }
                            selected.extend(matching);
                        }
                    }
                }
                _ => continue,
            }
            selected.dedup_by_key(|s| s.id.as_str());
            // Unresolved or ambiguous calls remain available to the
            // generic and receiver passes. Local values intentionally
            // block their fallback to a same-named imported function.
            if selected.len() != 1 && shadow.is_none() && (!excluded || !selected.is_empty()) {
                continue;
            }
            // Consume only the callee spelling. The generic scan must still
            // see other calls and nested arguments, including on this line.
            let buf = masked.get_or_insert_with(|| source.as_bytes().to_vec());
            for b in &mut buf[call.span.clone()] {
                if *b != b'\n' {
                    *b = b' '
                }
            }
            if let [to] = selected.as_slice() {
                if &to.id == from {
                    continue;
                }
                let mut edge = relation();
                if is_type(to) {
                    edge.kind = "CONSTRUCTS".into();
                }
                if to.file_path == f.path {
                    edge.confidence = 0.92;
                    edge.reason = call_forms::local_reason(lang, to).into();
                    edge.relation_scope = "file".into();
                    edge.resolution = "exact".into();
                }
                edge.to_id = to.id.clone();
                // These spans were consumed before the generic pass. Dart
                // keeps comments between the selector and its arguments.
                let token = positions.and_then(|output| {
                    let start = if lang == "Bash" {
                        let quoted = matches!(source.as_bytes().get(at), Some(b'\'' | b'"'));
                        Some(at + usize::from(quoted))
                    } else if rest.is_empty() {
                        Some(at)
                    } else {
                        let span = &source[call.span.clone()];
                        let masked;
                        let code = if lang == "Dart" {
                            masked = resolver::masked(span);
                            &masked
                        } else {
                            span
                        };
                        code.trim_end()
                            .strip_suffix(member)
                            .map(|prefix| at + prefix.len())
                    };
                    start.map(|pos| (output, pos))
                });
                if let Some((output, pos)) = token {
                    output.token(&edge, member, pos);
                }
                if self.full() && call.awaited && edge.kind == "CALLS" {
                    let mut awaited = edge.clone();
                    awaited.kind = "ASYNC_CALLS".into();
                    awaited.confidence = 0.85;
                    awaited.reason = "async call site resolved to symbol".into();
                    awaited.evidence[0].kind = "async_call_site".into();
                    if let Some((output, pos)) = token {
                        output.token(&awaited, member, pos);
                    }
                    emit(awaited);
                }
                emit(edge);
            }
        }
        masked.map_or(Cow::Borrowed(source), |bytes| {
            Cow::Owned(String::from_utf8(bytes).unwrap())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_disambiguate_modules_and_preserve_local_calls() {
        let cases = [
            (
                "Dart",
                "main.dart",
                "import 'pkg/tool.dart' as util;\nvoid localCall() {}\nvoid run() { localCall(); util.ping(); }\n",
                "pkg/tool.dart",
                "void ping() {}\n",
                "other.dart",
                "void ping() {}\n",
                "ping",
            ),
            (
                "Elixir",
                "client.ex",
                "defmodule Client do\n alias Org.Lib.Tool, as: Util\n def local_call(), do: :ok\n def run() do\n local_call()\n Util.ping()\n end\nend\n",
                "odd.ex",
                "defmodule Org.Lib.Tool do\n def ping, do: :ok\nend\n",
                "other.ex",
                "defmodule Util do\n def ping(), do: :bad\nend\n",
                "Org.Lib.Tool.ping",
            ),
            (
                "Perl",
                "client.pl",
                "use Org::Lib;\nsub localCall { 1 }\nsub run { localCall(); Org::Lib::ping(); }\n",
                "lib/Org/Lib.pm",
                "package Org::Lib;\nsub ping { 1 }\n",
                "other.pm",
                "package Other;\nsub ping { 0 }\n",
                "Org::Lib.ping",
            ),
            (
                "Lua",
                "client.lua",
                "local util = require 'pkg.tool'\nfunction localCall() end\nfunction run()\n localCall()\n util.ping()\nend\n",
                "pkg/tool/init.lua",
                "local M = {}\nfunction M.ping() end\nreturn M\n",
                "other.lua",
                "function X.ping() end\n",
                "M.ping",
            ),
            (
                "Bash",
                "bin/client.sh",
                ". '../lib/tool.sh'\nlocalCall() { true; }\nrun() {\n localCall\n ping\n ../lib/tool.sh\n}\n",
                "lib/tool.sh",
                "ping() { true; }\n",
                "other.sh",
                "ping() { false; }\n",
                "ping",
            ),
        ];
        for (language, caller, source, target, definition, decoy, other, callee) in cases {
            for full in [false, true] {
                let (inv, edges) = fixture(
                    language,
                    full,
                    &[(caller, source), (target, definition), (decoy, other)],
                );
                let symbol = |i: usize, name: &str| {
                    &inv.files[i]
                        .symbols
                        .iter()
                        .find(|s| s.name == name)
                        .unwrap()
                        .id
                };
                let caller = symbol(0, "run");
                let local = symbol(
                    0,
                    if language == "Elixir" {
                        "local_call"
                    } else {
                        "localCall"
                    },
                );
                let ping = symbol(1, "ping");
                assert!(ping.ends_with(&format!(":{callee}")), "{ping}");
                let has = |kind: &str, from: &str, to: &str, resolution: &str| {
                    edges.iter().any(|e| {
                        e.kind == kind
                            && e.from_id == from
                            && e.to_id == to
                            && e.resolution == resolution
                    })
                };
                let f = &inv.files[0].id;
                let t = &inv.files[1].id;
                assert!(
                    has("IMPORTS", f, t, "import_resolved"),
                    "{language}: {edges:?}"
                );
                assert!(
                    has("CALLS", caller, ping, "import_resolved"),
                    "{language}: {edges:?}"
                );
                assert!(
                    has("CALLS", caller, local, "exact"),
                    "{language}: {edges:?}"
                );
                assert!(
                    !edges
                        .iter()
                        .any(|e| e.from_id == *caller && e.to_id == *symbol(2, "ping")),
                    "{language}: {edges:?}"
                );
                if language == "Bash" {
                    assert!(has("CALLS", caller, t, "import_resolved"))
                }
            }
        }
    }

    #[test]
    fn comments_between_alias_tokens_preserve_imports_and_calls() {
        for (language, caller, source, target, decoy, library) in [
            (
                "Lua",
                "app.lua",
                "local r = require --[[α]] ('right')\n\
                 function shadow(r) r. --[[note]] ping() end\n\
                 function run() r --[[β]] .ping() end",
                "right.lua",
                "other.lua",
                "local M = {}\nfunction M.ping() end\nreturn M",
            ),
            (
                "Dart",
                "app.dart",
                "import /*α*/ 'right.dart' as r;\n\
                 void shadow(dynamic r) /*note*/ { r /*note*/ .ping(); }\n\
                 void run(){ r /*β*/ . /*γ*/ ping /*δ*/ (); }",
                "right.dart",
                "other.dart",
                "void ping() {}",
            ),
        ] {
            for full in [false, true] {
                let (inv, edges) = fixture(
                    language,
                    full,
                    &[(caller, source), (target, library), (decoy, library)],
                );
                assert!(
                    edges
                        .iter()
                        .any(|e| e.kind == "IMPORTS" && e.to_id == inv.files[1].id),
                    "{edges:?}"
                );
                let shadow = inv.files[0]
                    .symbols
                    .iter()
                    .find(|s| s.name == "shadow")
                    .unwrap();
                assert!(
                    !edges
                        .iter()
                        .any(|e| e.kind == "CALLS" && e.from_id == shadow.id),
                    "{edges:?}"
                );
                let calls: Vec<_> = edges
                    .iter()
                    .filter(|e| e.kind == "CALLS" && e.from_id.ends_with(":run"))
                    .collect();
                assert!(
                    matches!(calls.as_slice(), [e] if e.resolution == "import_resolved"
                        && inv.files[1].symbols.iter().any(|s| s.name == "ping" && s.id == e.to_id)),
                    "{edges:?}"
                );
            }
        }
    }

    // Compare a cold parse with rebuilding sites in the worker pool. Leave
    // declaration data intact on the second pass, as the provider does.
    fn fixture(language: &str, full: bool, files: &[(&str, &str)]) -> (Inventory, Vec<Relation>) {
        let mut inv = Inventory {
            full,
            key: "local/test".into(),
            ..Default::default()
        };
        for &(path, content) in files {
            inv.files.push(File {
                path: path.into(),
                id: format!("file:{path}"),
                language: if path.ends_with(".yaml") {
                    "YAML"
                } else {
                    language
                }
                .into(),
                content: content.into(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 2, false);
        assert!(inv.failures.is_empty(), "{language}: {:?}", inv.failures);
        let mut edges = Vec::new();
        resolve(&inv, &mut |r| edges.push(r));
        for f in &mut inv.files {
            f.module_sites = None;
            f.cached = true;
        }
        crate::populate_with_options(&mut inv, 2, false);
        let mut cached = Vec::new();
        resolve(&inv, &mut |r| cached.push(r));
        assert_eq!(
            serde_json::to_string(&edges).unwrap(),
            serde_json::to_string(&cached).unwrap()
        );
        (inv, edges)
    }

    #[test]
    fn masked_heredoc_does_not_split_original_utf8() {
        for full in [false, true] {
            let (_, edges) = fixture(
                "Bash",
                full,
                &[
                    (
                        "main.sh",
                        "abcé <<EOF| cat\nignored\nEOF\nsource ./tool.sh\nrun() { ping; }\n",
                    ),
                    ("tool.sh", "ping() { true; }\n"),
                ],
            );
            assert!(
                edges
                    .iter()
                    .any(|e| e.kind == "CALLS" && e.to_id.ends_with(":ping")),
                "{edges:?}"
            );
        }
    }

    #[test]
    fn dart_combinators_and_awaited_calls() {
        for filter in ["show pong", "hide ping"] {
            let source=format!("import 'a.dart' {filter};\nimport 'b.dart';\nFuture<void> run() async {{ await ping(); }}");
            let (_, rows) = fixture(
                "Dart",
                true,
                &[
                    ("main.dart", &source),
                    ("a.dart", "void ping() {} void pong() {}"),
                    ("b.dart", "void ping() {}"),
                ],
            );
            for kind in ["CALLS", "ASYNC_CALLS"] {
                let targets = rows
                    .iter()
                    .filter(|r| r.kind == kind && r.from_id.ends_with(":run"))
                    .collect::<Vec<_>>();
                assert!(
                    targets.len() == 1 && targets[0].to_id.contains("b.dart:"),
                    "{rows:?}"
                );
            }
        }
    }

    #[test]
    fn dart_filters_only_mask_names_from_the_filtered_library() {
        for filter in [
            "'dart:math' show max",
            "'math.dart' show max",
            "'math.dart' hide ping",
        ] {
            let source = format!("import {filter};\nvoid run() {{ ping(); }}");
            let (_, rows) = fixture(
                "Dart",
                true,
                &[
                    ("main.dart", &source),
                    ("math.dart", "void max() {}"),
                    ("util.dart", "void ping() {}"),
                ],
            );
            assert!(
                rows.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with(":run")
                    && r.to_id.ends_with(":ping")),
                "{filter}: {rows:?}"
            );
        }
        let (_, rows) = fixture(
            "Dart",
            true,
            &[
                (
                    "main.dart",
                    "import 'math.dart' hide ping;\nvoid run() { ping(); }",
                ),
                ("math.dart", "void ping() {}"),
            ],
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":ping")),
            "{rows:?}"
        );
    }

    #[test]
    fn dart_self_package_imports_and_local_precedence() {
        for full in [false, true] {
            let (_, rows) = fixture(
                "Dart",
                full,
                &[
                    ("pubspec.yaml", "name: parent\n"),
                    ("app/pubspec.yaml", "name: 'demo' # this package\n"),
                    (
                        "app/lib/main.dart",
                        r#"import 'package:demo/tools.dart';
import 'package:parent/tools.dart';
class C { void ping() {} void run() { ping(); } }
class Wrap {
  Wrap();
  static Wrap make() => Wrap();
}
void create() { Request(); }
void shadow(Function ping) { ping(); }
void nested() {
  void ping() {}
  ping();
}
void outer() { ping(); }
"#,
                    ),
                    (
                        "app/lib/tools.dart",
                        "class Request { Request(); }\nvoid ping() {}\n",
                    ),
                    ("lib/tools.dart", "void ping() {}\n"),
                ],
            );
            let has = |from: &str, to: &str, res: &str| {
                rows.iter().any(|r| {
                    r.from_id.ends_with(from) && r.to_id.ends_with(to) && r.resolution == res
                })
            };
            assert!(has(
                "file:app/lib/main.dart",
                "file:app/lib/tools.dart",
                "import_resolved"
            ));
            assert!(has(
                "file:app/lib/main.dart",
                "external:import:package:parent/tools.dart",
                "name_only"
            ));
            assert!(has(":C.run", ":C.ping", "exact"));
            assert!(!has(":C.ping", ":C.run", "exact"));
            assert!(rows.iter().any(|r| r.kind == "CONSTRUCTS"
                && r.from_id.ends_with(":Wrap.make")
                && r.to_id.ends_with(":class:Wrap")));
            assert!(has(":nested", "main.dart:function:ping", "exact"));
            assert!(has(
                ":outer",
                "app/lib/tools.dart:function:ping",
                "import_resolved"
            ));
            assert!(has(":create", ":class:Request", "import_resolved"));
            assert!(!rows.iter().any(|r| r.kind == "CALLS"
                && [":C.run", ":shadow", ":nested"]
                    .iter()
                    .any(|from| r.from_id.ends_with(from))
                && r.to_id.contains("tools.dart")));
        }
    }

    #[test]
    fn dart_redirecting_factories_keep_the_declared_name() {
        let (inv, _) = fixture(
            "Dart",
            true,
            &[(
                "model.dart",
                "class Model { factory Model() = Other.make; factory Model.named() = Other; }",
            )],
        );
        let names = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| s.qualified_name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Model.Model", "Model.named"]);
    }

    #[test]
    fn lua_relative_imports_and_calls_share_dialect_resolution() {
        let lib = "function M.ping() end\nreturn M";
        for full in [false, true] {
            for (path, spec, target) in [
                ("app/main.luau", "./api", "app/api.luau"),
                ("app/main.luau", "../pkg", "pkg/init.luau"),
                ("app/main.luau", "./api.lua", "app/api.lua"),
                ("app/main.lua", "./api", "app/api.lua"),
            ] {
                let src = format!("local m = require('{spec}')\nfunction run() m.ping() end");
                let (_, rows) = fixture(
                    "Lua",
                    full,
                    &[
                        (path, &src),
                        ("api.lua", lib),
                        ("app/api.lua", lib),
                        ("app/api.luau", lib),
                        ("pkg/init.luau", lib),
                    ],
                );
                for (kind, expected) in [
                    ("IMPORTS", format!("file:{target}")),
                    ("CALLS", format!("local/test:Lua:{target}:function:M.ping")),
                ] {
                    let got = rows
                        .iter()
                        .filter(|e| e.kind == kind)
                        .map(|e| &e.to_id)
                        .collect::<Vec<_>>();
                    assert_eq!(got, [&expected], "{path}: {spec}: {rows:?}");
                }
            }
        }
    }

    fn assert_lua_require(member: &str, cases: &[(&str, Option<&str>)]) {
        let main = format!("local p = require('./lib')\nfunction use() p.{member}() end");
        for full in [false, true] {
            for (client, path) in [("main.lua", "lib.lua"), ("main.luau", "lib.luau")] {
                for &(source, expected) in cases {
                    let (_, rows) = fixture("Lua", full, &[(client, &main), (path, source)]);
                    assert!(
                        rows.iter()
                            .any(|r| r.kind == "IMPORTS" && r.to_id == format!("file:{path}")),
                        "{path}: {rows:?}"
                    );
                    let calls: Vec<_> = rows
                        .iter()
                        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":use"))
                        .map(|r| (r.to_id.clone(), r.resolution.as_str()))
                        .collect();
                    let want: Vec<_> = expected
                        .map(|name| {
                            (
                                format!("local/test:Lua:{path}:function:{name}"),
                                "import_resolved",
                            )
                        })
                        .into_iter()
                        .collect();
                    assert_eq!(calls, want, "{source}: {rows:?}");
                }
            }
        }
    }

    #[test]
    fn lua_require_selects_only_the_returned_table() {
        let cases = [
            (
                "local Hidden = { ping = function() end }\nlocal Public = {}\nreturn Public",
                None,
            ),
            (
                "local Hidden = { ping = function() end }\nlocal Public = {}\n\
                 function Public.ping() end\nreturn Public",
                Some("Public.ping"),
            ),
            ("local Public = { ping = function() end }\nreturn (Public)", Some("Public.ping")),
            ("local Hidden = {}\nHidden.ping = function() end\nreturn {}", None),
            ("local Hidden = { ping = function() end }\ndo Hidden = nil end\nreturn Hidden", None),
            ("local Hidden = { ping = function() end }\nlocal Public = {}\nreturn Public, Hidden", None),
            ("local M = { ping = function() end }\nlocal M = {}\nreturn M", None),
            ("function M.ping(M) end\nreturn M", Some("M.ping")),
            ("local M = {}\ndo function M.ping() end end\nreturn M", Some("M.ping")),
            ("local Hidden = { ping = function() end }", None),
            ("local Public = { ping = function() end }\nreturn Public.child", None),
            ("local Public = { ping = function() end }\nreturn choose(Public)", None),
            ("local Public = {}\nPublic.ping = function() end\nreturn Public", Some("Public.ping")),
            // Direct members follow the binding that receives the write, even
            // for globals and objects produced by a constructor call.
            ("M = {}; function M.ping() end; return M", Some("M.ping")),
            ("M = {}; M.ping = function() end; return M", Some("M.ping")),
            ("local M = setmetatable({}, mt); function M.ping() end; return M", Some("M.ping")),
            ("local Point = Object:extend(); function Point.ping() end; return Point", Some("Point.ping")),
            ("local M = {}; function M.ping() end; return setmetatable(M, mt)", Some("M.ping")),
            ("local M = { ping = function() end }; local M = {}; return M", None),
            ("local M = {}; function M.ping() end; local M = {}; return M", None),
            ("local M = {}; function M.ping() end; M = new(); return M", None),
            ("local M = {}; function M.ping() end; local setmetatable = wrap; return setmetatable(M, mt)", None),
            ("local M = {}; function M.ping() end; return setmetatable(M.child, mt)", None),
            ("local A = {}; local B = {}; if flag then return A end; function B.ping() end; return B", None),
            ("local A = {}; local B = {}; do return A end; function B.ping() end; return B", None),
            ("local M = {}; function M.ping() end; if flag then return nil end; return M", None),
            ("local M = {}; function M.ping() end; if flag then return M end; return M", Some("M.ping")),
        ];
        assert_lua_require("ping", &cases);
    }

    #[test]
    fn lua_table_aliases_keep_export_identity() {
        for tail in [
            "local exported = M; return exported",
            "local a = (M); local b = a; return (b)",
            "local exported; exported = M; return exported",
            "local a = setmetatable(M, mt); return a",
            "local a = M; M = {}; return a",
            "local exported; M, exported = {}, M; return exported",
            "do local a = M; return a end",
            "local exported; do exported = M end; return exported",
            "if flag then local a = M; return a else return M end",
            "local a = M; do local a = {}; a.ping = nil end; return a",
        ] {
            let source = format!("local M = {{}}; function M.ping() end; {tail}");
            assert_lua_require("ping", &[(&source, Some("M.ping"))]);
        }
        assert_lua_require(
            "ping",
            &[
                (
                    "local M = {}; local a = M; function a.ping() end; return M",
                    Some("a.ping"),
                ),
                (
                    "local M = {}; local a = M; a.ping = function() end; return M",
                    Some("a.ping"),
                ),
            ],
        );
    }

    #[test]
    fn lua_alias_mutations_follow_the_bound_table() {
        for (tail, expected) in [
            ("a.ping = nil; return M", None),
            ("a['ping'] = false; return M", None),
            ("a[key] = nil; return M", None),
            ("M.ping = nil; return a", None),
            ("if flag then a.ping = nil end; return M", None),
            ("a, a.ping = {}, nil; return M", None),
            ("a.ping = send; return M", Some("send")),
            ("a['other'] = nil; return M", Some("M.ping")),
            ("a = {}; a.ping = nil; return M", Some("M.ping")),
            ("a = unknown; return a", None),
            ("if flag then a = {} end; return a", None),
            ("if flag then M = {} end; M.ping = nil; return a", None),
            ("if flag then a = {} end; a.ping = nil; return M", None),
            (
                "if flag then a = {} end; a.other = nil; return M",
                Some("M.ping"),
            ),
            (
                "local x; if flag then x = a end; x.ping = nil; return M",
                None,
            ),
            (
                "local x; if flag then x = a else x = {} end; local y = x; y[key] = nil; return M",
                None,
            ),
            ("if flag then a = {} end; function a:ping() end; return M", None),
            ("if flag then a = {} else a = {} end; a.ping = nil; return M", Some("M.ping")),
            ("if flag then a = {} end; a = {}; a.ping = nil; return M", Some("M.ping")),
            ("local x; if c then x = {} elseif d then x = a else x = {} end; x.ping = send; return M", None),
            ("if flag then a = {} end; a.ping = send; return a", None),
            ("local x = flag and M or other; return x", None),
            ("return choose(a)", None),
            ("local x = M.child; return x", None),
        ] {
            let source = format!(
                "local function send() end; local M = {{}}; function M.ping() end; local a = M; {tail}"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
    }

    #[test]
    fn lua_require_needs_every_branch_to_return_the_same_table() {
        for (branches, target) in [
            ("if flag then return M else return M end", Some("M.ping")),
            (
                "if a then do return M end elseif b then return M \
                 else if c then return M else return M end end",
                Some("M.ping"),
            ),
            ("if flag then return M end", None),
            ("if flag then return M else log() end", None),
            (
                "if a then return M elseif b then log() else return M end",
                None,
            ),
            ("if a then if b then return M end else return M end", None),
            (
                "if flag then return M else local M = {}; return M end",
                None,
            ),
            ("if flag then return M else return nil end", None),
            ("while a do if b then return M else return M end end", None),
        ] {
            let src = format!("local M = {{}}; function M.ping() end; {branches}");
            assert_lua_require("ping", &[(&src, target)]);
        }
    }

    #[test]
    fn lua_unconditional_functions_keep_their_export_binding() {
        for (declaration, expected) in [
            ("local ping; do function ping() end end", Some("ping")),
            ("local ping; function ping() end", Some("ping")),
            (
                "local ping; do function ping<T>(v: T): T return v end end",
                Some("ping"),
            ),
            ("function ping() end", Some("ping")),
            (
                "local ping; do do function ping() end end end",
                Some("ping"),
            ),
            ("local ping; do local function ping() end end", None),
            ("local ping; if flag then function ping() end end", None),
            ("local ping; do function ping() end; ping = nil end", None),
            ("local ping; do function ping() end end; ping = other", None),
            (
                "local function ping() end; do local ping = nil end",
                Some("ping"),
            ),
        ] {
            let source = format!("{declaration}; local M = {{ ping = ping }}; return M");
            assert_lua_require("ping", &[(&source, expected)]);
        }
    }

    #[test]
    fn lua_loop_carried_aliases_invalidate_exports() {
        for statements in [
            "while c do x.ping = nil; x = M end",
            "while c do x.ping = nil; x = M; if stop then break end end",
            "for i = 1, 2 do x['ping'] = nil; x = M end",
            "repeat x[key] = nil; x = M until done",
            "for k, v in iter() do function x:ping() end; x = M end",
            "while c do local a = x; a.ping = nil; if flag then x = M end end",
            "local y = {}; while c do x.ping = nil; x = y; y = M end",
            "local y = {}; while c do x, y = y, M end; x.ping = nil",
            "while c do do x.ping = nil end; x = M end",
            "while c do while d do x.ping = nil end; x = M end",
        ] {
            let source = format!(
                "local M = {{}}; function M.ping() end; local x = {{}}; {statements}; return M"
            );
            assert_lua_require("ping", &[(&source, None)]);
        }
    }

    #[test]
    fn lua_loop_writes_respect_shadowing_and_rebinding() {
        for statements in [
            "x.ping = nil; x = M",
            "while c do x.ping = nil; x = M; break end",
            "while c do x.ping = nil; x = M; do break end end",
            "while c do x.other = nil; x = M end",
            "while c do x.other = nil; x = M; if done then return M end end",
            "while c do x = {}; x.ping = nil; x = M end",
            "while c do local x = {}; x.ping = nil; x = M end",
            "while c do x.ping = nil; do local x = M end end",
            "for x in iter() do x.ping = nil; x = M end",
            "while c do x.ping = nil; x = M; x = {} end",
        ] {
            let source = format!(
                "local M = {{}}; function M.ping() end; local x = {{}}; {statements}; return M"
            );
            assert_lua_require("ping", &[(&source, Some("M.ping"))]);
        }
    }

    #[test]
    fn lua_loop_revisits_preserve_declarations_and_unrelated_paths() {
        let source = "local M = { sub = {} }; function M.sub.ping() end; \
                      local x = { sub = {} }; while c do \
                      x.sub['ping'] = nil; x = M; M.during = function() end end; \
                      M.after = function() end; return M";
        assert_lua_require("sub.ping", &[(source, None)]);
        assert_lua_require("after", &[(source, Some("M.after"))]);
        let restored = "local function send() end; local M = {}; function M.ping() end; \
                        local x = {}; while c do x.ping = nil; x = M end; \
                        M.ping = send; return M";
        assert_lua_require("ping", &[(restored, Some("send"))]);
        for path in ["lib.lua", "lib.luau"] {
            let (inv, _) = fixture("Lua", true, &[(path, source)]);
            let symbols = &inv.files[0].symbols;
            let module = symbols.iter().find(|s| s.qualified_name == "M");
            let Some(module) = module else {
                panic!("missing module in {path}")
            };
            for name in ["M.during", "M.after"] {
                let mut found = symbols.iter().filter(|s| s.qualified_name == name);
                assert_eq!(
                    found.next().map(|s| s.container_id.as_str()),
                    Some(module.id.as_str())
                );
                assert!(found.next().is_none(), "duplicate {name} in {path}");
            }
        }
    }

    #[test]
    fn lua_function_copies_keep_declaration_identity() {
        for (body, expected) in [
            ("local forwarded = ping", Some("ping")),
            ("local f = (ping); local forwarded = f", Some("ping")),
            ("local forwarded: any = ping", Some("ping")),
            ("local forwarded; do forwarded = ping end", Some("ping")),
            ("local forwarded = ping; ping = nil", Some("ping")),
            ("local forwarded; ping, forwarded = nil, ping", Some("ping")),
            (
                "local forwarded = ping; do local forwarded = nil end",
                Some("ping"),
            ),
            ("local forwarded = ping; forwarded = other", Some("other")),
            ("local forwarded = ping; forwarded = nil", None),
            ("local forwarded; if flag then forwarded = ping end", None),
            (
                "local forwarded = ping; if flag then forwarded = other end",
                None,
            ),
            ("do local forwarded = ping end", None),
            ("local forwarded = ping or other", None),
        ] {
            let source = format!(
                "local function ping() end; local function other() end; {body}; return {{ ping = forwarded }}"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
        assert_lua_require(
            "ping",
            &[(
                "local function ping() end; local forwarded = ping; local M = {}; \
             M.ping = forwarded; forwarded = nil; return M",
                Some("ping"),
            )],
        );
    }

    #[test]
    fn lua_sparse_branch_writes_retain_the_skipped_receiver() {
        for (branches, expected) in [
            (
                "if a then x = N elseif b then x = N else x = N end",
                Some("M.ping"),
            ),
            ("if a then y = N elseif b then x = N else x = N end", None),
            ("if a then x = N elseif b then y = N else x = N end", None),
            ("if a then x = N elseif b then x = N else y = N end", None),
            (
                "if a then x = N; x = N elseif b then y = N else x = N end",
                None,
            ),
            (
                "if a then x = N elseif b then local x = N else x = N end",
                None,
            ),
            ("if a then x = N elseif b then x = N end", None),
            (
                "if a then x = M; x = N elseif b then x = N else x = N end",
                Some("M.ping"),
            ),
        ] {
            let source = format!(
                "local M = {{}}; function M.ping() end; local N = {{}}; local x = M; local y; \
                 {branches}; x.ping = nil; return M"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
    }

    #[test]
    fn lua_parallel_member_targets_capture_original_parents() {
        for (body, expected) in [
            ("M.sub, M.sub.ping = {}, send", None),
            ("M['sub'], M['sub']['ping'] = {}, send", None),
            ("M.sub.ping, M.sub = send, {}", None),
            ("local a = M; a.sub, M.sub.ping = {}, send", None),
            ("local a = M.sub; M.sub, a.ping = {}, send", None),
            ("M.sub = {}; M.sub.ping = send", Some("send")),
            ("M.other, M.sub.ping = {}, send", Some("send")),
            ("M.sub, M.sub.ping = {ping = keep}, send", Some("keep")),
            ("M.sub, M.sub[key] = {ping = keep}, nil", Some("keep")),
            ("M.sub, M[key].ping = {ping = keep}, nil", Some("keep")),
            ("M.sub, M.sub.ping = {ping = keep}, nil", Some("keep")),
            ("M.sub, M.sub.ping = {ping = keep}, unknown", Some("keep")),
            ("M[key], M.sub.ping = {}, send", None),
        ] {
            let source = format!(
                "local function send() end; local function keep() end; \
                 local M = {{ sub = {{}}, other = {{}} }}; {body}; return M"
            );
            assert_lua_require("sub.ping", &[(&source, expected)]);
        }
        for (body, expected) in [
            ("M.sub, M.sub.ping = {}, send", Some("send")),
            ("M.sub, M.sub[key] = {}, nil", None),
            ("M.sub, M[key].ping = {}, nil", None),
            ("M.sub, M.sub.other = {}, nil", Some("keep")),
            ("M.sub, M.sub.ping = {}, nil", None),
        ] {
            let source = format!(
                "local function send() end; local function keep() end; \
                 local M = {{ sub = {{}} }}; M.sub.ping = keep; local saved = M.sub; \
                 {body}; return saved"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
        assert_lua_require(
            "sub.inner.ping",
            &[(
                "local function send() end; local M = { sub = { inner = {} } }; \
             M.sub.inner, M['sub'].inner.ping = {}, send; return M",
                None,
            )],
        );
    }

    #[test]
    fn lua_nested_alias_writes_follow_the_selected_table() {
        for (body, expected) in [
            ("local a = M.sub; a.ping = nil", None),
            ("local a; M.sub, a = {}, M.sub; M.sub.ping = replace; a.ping = nil", Some("replace")),
            ("local a; a, M.sub = M.sub, {}; M.sub.ping = replace; a.ping = nil", Some("replace")),
            ("local function setmetatable() return {} end; local a = setmetatable(M.sub, {}); a.ping = nil", Some("send")),
            ("local a = M.sub; M.sub = {}; a.ping = replace", None),
            ("local a; a = M.sub; a.ping = nil", None),
            ("local a; do a = M.sub end; a.ping = nil", None),
            ("local a = (M).sub; a.ping = nil", None),
            ("local a = setmetatable(M.sub, {}); a.ping = nil", None),
            ("local a = M['missing']; a.ping = nil", Some("send")),
            (
                "local a = M.sub; if flag then a = M.other end; a.ping = nil",
                None,
            ),
            ("local a = M[key]; a.ping = replace", None),
            ("local a = M[1]; a.ping = nil", Some("send")),
            ("local a = M['sub.ping']; a.ping = nil", Some("send")),
            (
                "local a = M.sub; if flag then return M end; a.ping = replace",
                None,
            ),
            ("local a = M['sub']; a['ping'] = nil", None),
            ("local a = (M.sub); local b = a; b.ping = nil", None),
            ("local a: any = M.sub; a[key] = nil", None),
            ("local a = M.sub; a.ping = replace", Some("replace")),
            ("local a = M.sub; a.other = nil", Some("send")),
            ("local a = M.other; a.ping = nil", Some("send")),
            ("local a = M.sub; a = {}; a.ping = nil", Some("send")),
            (
                "local a = M.sub; do local a = {}; a.ping = nil end",
                Some("send"),
            ),
            (
                "local a = M.sub; M.sub = {}; M.sub.ping = replace; a.ping = nil",
                Some("replace"),
            ),
            ("local a; if flag then a = M.sub end; a.ping = nil", None),
            ("local a = M.sub; if flag then a.ping = replace end", None),
            ("local a = M[key]; a.ping = nil", None),
            ("local a = M[key]; a.other = nil", Some("send")),
            ("local a = M.sub; a = M.other; a.ping = nil", Some("send")),
            ("local x = {}; while c do x.ping = nil; x = M.sub end", None),
            (
                "local a = M.sub; a.ping = nil; M.sub.ping = replace",
                Some("replace"),
            ),
        ] {
            let source = format!(
                "local function send() end; local function replace() end; \
                 local M = {{ sub = {{}}, other = {{}} }}; M.sub.ping = send; {body}; return M"
            );
            assert_lua_require("sub.ping", &[(&source, expected)]);
        }
        for (body, expected) in [
            ("local a = M.sub; local b = a['inner']; b.ping = nil", None),
            ("local a = (M.sub)['inner']; a.ping = nil", None),
            ("local a = M['sub'].inner; a.ping = nil", None),
            (
                "local a = M.sub.inner; a.other = nil",
                Some("M.sub.inner.ping"),
            ),
            ("local a = M[key].inner; a.ping = nil", None),
        ] {
            let source = format!(
                "local M = {{ sub = {{ inner = {{}} }} }}; function M.sub.inner.ping() end; \
                 {body}; return M"
            );
            assert_lua_require("sub.inner.ping", &[(&source, expected)]);
        }
        assert_lua_require(
            "sub.inner.ping",
            &[(
                "local M = { sub = { inner = {} } }; local a = M.sub.inner; \
             function M.sub.inner.ping() end; a.ping = nil; return M",
                None,
            )],
        );
    }

    #[test]
    fn lua_require_follows_explicit_function_references() {
        let cases = [
            (
                "local function ping() end; local M = { ping = ping }; return M",
                Some("ping"),
            ),
            (
                "local function ping() end; return { ping = ping }",
                Some("ping"),
            ),
            (
                "local function send() end; return { ping = send }",
                Some("send"),
            ),
            (
                "local function send() end; local M = { ['ping'] = (send) }; return M",
                Some("send"),
            ),
            (
                "local function ping() end; local M = {}; M.ping = ping; return M",
                Some("ping"),
            ),
            (
                "local function ping() end; local M = { ping = other.ping }; return M",
                None,
            ),
            (
                "local function ping() end; local ping = other; return { ping = ping }",
                None,
            ),
            (
                "local function ping() end; local M = { ping = ping }; M.ping = nil; return M",
                None,
            ),
            (
                "local function ping() end; return { ping = ping, ping = false }",
                None,
            ),
            ("local function ping() end; local M = setmetatable({ ping = ping }, mt); return M", Some("ping")),
            ("local function ping() end; return setmetatable({ ping = ping }, mt)", Some("ping")),
            ("local function send<T>(v: T): T return v end\nlocal M: any = { ping = send }\nreturn M", Some("send")),
            ("local function ping() end; local M = { ping = ping }; M[key] = nil; return M", None),
            ("local function ping() end; local M = { ping = ping }; if flag then M.ping = nil end; return M", None),
        ];
        assert_lua_require("ping", &cases);
    }

    #[test]
    fn lua_require_matches_the_whole_export_path() {
        let cases = [
            ("local M = { sub = {} }; function M.sub.ping() end; function M.ping() end; return M", Some("M.sub.ping")),
            ("local M = {}; function M.ping() end; return M", None),
            ("local M = {}; function M.sub.ping() end; local M = {}; return M", None),
            ("local M = {}; function M.other.ping() end; return M", None),
            ("local M = { sub = {} }; function M.sub.ping() end; M.sub = {}; return M", None),
            ("local M = { sub = {} }; function M.sub.ping() end; M.sub.ping = nil; return M", None),
        ];
        assert_lua_require("sub.ping", &cases);
        assert_lua_require(
            "sub:ping",
            &[(
                "local M = { sub = {} }; function M.sub:ping() end; return M",
                Some("M.sub.ping"),
            )],
        );
    }

    #[test]
    fn lua_constructor_keys_invalidate_only_possible_exports() {
        for (field, expected) in [
            ("[key] = false", None),
            ("[keys[i]] = nil", None),
            ("['p' .. 'ing'] = false", None),
            (r"['pi\110g'] = false", None),
            ("['ping'] = false", None),
            ("['other'] = false", Some("M.ping")),
            ("[('other')] = false", Some("M.ping")),
            ("[ [=[other]=] ] = false", Some("M.ping")),
            ("['ping.more'] = false", Some("M.ping")),
            ("[1] = false", Some("M.ping")),
            ("[true] = false", Some("M.ping")),
            ("keys[i]", Some("M.ping")),
        ] {
            let source = format!(
                "local key = 'ping'; local M = {{ ping = function() end, {field} }}; return M"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
        assert_lua_require(
            "ping",
            &[
                (
                    "local function send() end; return { [key] = false, ping = send }",
                    None,
                ),
                (
                    "local function send() end; local M = { ping = function() end, [key] = false }; \
                     M.ping = send; return M",
                    Some("send"),
                ),
                (
                    "local M = { ping = function() end, sub = { [key] = false } }; return M",
                    Some("M.ping"),
                ),
            ],
        );
    }

    #[test]
    fn lua_nested_writes_replace_only_matching_exports() {
        for (write, expected) in [
            ("M.sub['ping'] = nil", None),
            ("M['sub'].ping = nil", None),
            ("M[ --[[field]] 'sub'][ --[[key]] 'ping'] = nil", None),
            ("M[-- field\n'sub'][-- key\n'ping'] = nil", None),
            ("M['sub']['ping'] = replacement", Some("replacement")),
            (r#"M.sub["ping"] = replacement"#, Some("replacement")),
            ("M.sub[ [=[ping]=] ] = replacement", Some("replacement")),
            ("M.sub['ping'] = unknown", None),
            (r#"M.sub["pi\110g"] = nil"#, None),
            ("M.sub[key] = replacement", None),
            ("M[key].ping = nil", None),
            ("M['sub'][keys[i]] = nil", None),
            ("M[keys[i]].ping = nil", None),
            ("M.sub[key or 'other'] = nil", None),
            ("if flag then M.sub['ping'] = replacement end", None),
            ("M.sub['other'] = nil", Some("send")),
            ("M.sub[ [[other]] ] = nil", Some("send")),
            ("M.sub['ping.more'] = nil", Some("send")),
            ("M.sub[1] = nil", Some("send")),
            ("M.sub[true] = nil", Some("send")),
            ("M.other[key] = nil", Some("send")),
            ("M[key].other = nil", Some("send")),
            ("M[keys[i]].other = nil", Some("send")),
            ("M.sub.ping[key] = nil", Some("send")),
            (
                "M.sub[key] = nil; M['sub'].ping = replacement",
                Some("replacement"),
            ),
        ] {
            let source = format!(
                "local function send() end; local function replacement() end; \
                 local M = {{ sub = {{}}, other = {{}} }}; M.sub.ping = send; {write}; return M"
            );
            assert_lua_require("sub.ping", &[(&source, expected)]);
        }
        for write in ["M.sub['inner']", "M.sub[key]", "M[key]['inner']"] {
            let source = format!(
                "local M = {{ sub = {{ inner = {{}} }} }}; function M.sub.inner.ping() end; \
                 {write} = {{}}; return M"
            );
            assert_lua_require("sub.inner.ping", &[(&source, None)]);
        }
    }

    #[test]
    fn lua_explicit_exports_preserve_file_and_function_imports() {
        let main = r#"
local early = require('./first')
local M = {}
function M.run()
    local late = require('./second')
    early.send()
    late.send()
end
return M
"#;
        for full in [false, true] {
            for ext in ["lua", "luau"] {
                let first = format!("first.{ext}");
                let second = format!("second.{ext}");
                let (_, rows) = fixture(
                    "Lua",
                    full,
                    &[
                        (&format!("main.{ext}"), main),
                        (
                            &first,
                            "local function start() end; return { send = start }",
                        ),
                        (
                            &second,
                            "local M = {}; function M.send() end; return setmetatable(M, mt)",
                        ),
                    ],
                );
                for (path, member) in [(&first, "start"), (&second, "M.send")] {
                    assert!(rows
                        .iter()
                        .any(|r| r.kind == "IMPORTS" && r.to_id == format!("file:{path}")));
                    assert!(
                        rows.iter().any(|r| r.kind == "CALLS"
                            && r.from_id.ends_with(":M.run")
                            && r.to_id == format!("local/test:Lua:{path}:function:{member}")
                            && r.resolution == "import_resolved"),
                        "{rows:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn lua_export_references_keep_the_original_declaration() {
        let lib = "local function send() end; local M = { ping = send }; local function send() end; return M";
        let client = "local p = require('./lib')\nfunction use() p.ping() end";
        for full in [false, true] {
            let (inv, rows) = fixture("Lua", full, &[("main.lua", client), ("lib.lua", lib)]);
            let functions: Vec<_> = inv
                .files
                .iter()
                .flat_map(|file| &file.symbols)
                .filter(|s| s.name == "send")
                .collect();
            assert_eq!(functions.len(), 2);
            assert_ne!(functions[0].id, functions[1].id);
            let calls: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":use"))
                .map(|r| (&r.to_id, r.resolution.as_str()))
                .collect();
            assert_eq!(calls, [(&functions[0].id, "import_resolved")]);
        }
    }

    #[test]
    fn lua_parenthesized_require_binds_a_literal_module() {
        for full in [false, true] {
            for (arg, resolves) in [
                (r#"("pkg.tool")"#, true),
                ("( 'pkg.tool' )", true),
                ("('pkg.' .. name)", false),
            ] {
                let src = format!("local util = require{arg}\nfunction run() util.ping() end");
                let (_, rows) = fixture(
                    "Lua",
                    full,
                    &[
                        ("pkg/tool.lua", "function M.ping() end\nreturn M"),
                        ("other.lua", "function M.ping() end\nreturn M"),
                        ("main.lua", &src),
                    ],
                );
                assert_eq!(
                    rows.iter()
                        .any(|e| e.kind == "IMPORTS" && e.to_id == "file:pkg/tool.lua"),
                    resolves,
                    "{src}: {rows:?}"
                );
                assert_eq!(
                    rows.iter().any(|e| e.kind == "CALLS"
                        && e.to_id.ends_with(":pkg/tool.lua:function:M.ping")
                        && e.resolution == "import_resolved"),
                    resolves,
                    "{src}: {rows:?}"
                );
            }
        }
    }

    #[test]
    fn lua_requires_the_builtin_loader_for_static_imports() {
        for full in [false, true] {
            for (src, resolves) in [
                ("function run(require) local tools = require 'a'; tools.ping() end", false),
                ("local require = loader; local tools = require('a'); tools.ping()", false),
                ("local function require(x) return custom end; local tools = require 'a'; tools.ping()", false),
                ("for _, require in pairs(loaders) do local tools = require 'a'; tools.ping() end", false),
                ("for require = 1, 5 do local tools = require 'a'; tools.ping() end", false),
                ("do local require = custom end; local tools = require 'a'; tools.ping()", true),
                ("function f(require) end; local tools = require 'a'; tools.ping()", true),
                ("local require = require 'a'; require.ping()", true),
            ] {
                let (_, rows) = fixture("Lua", full, &[
                    ("main.lua", src),
                    ("a.lua", "function M.ping() end\nreturn M"),
                    ("other.lua", "function M.ping() end\nreturn M"),
                ]);
                assert_eq!(rows.iter().any(|r| r.kind == "IMPORTS" && r.to_id == "file:a.lua"), resolves, "{src}: {rows:?}");
                assert_eq!(rows.iter().any(|r| r.kind == "CALLS" && r.to_id.ends_with(":a.lua:function:M.ping") && r.resolution == "import_resolved"), resolves, "{src}: {rows:?}");
            }
        }
    }

    #[test]
    fn lua_conditional_bindings_end_before_the_next_branch() {
        let src = r#"local tools = require 'a'
if condition then
    local tools = require 'b'
    tools.ping()
elseif tools.ping() then
    local tools = {}
    tools.ping()
else
    tools.ping()
end
tools.ping()"#;
        for full in [false, true] {
            let (_, rows) = fixture(
                "Lua",
                full,
                &[
                    ("main.lua", src),
                    ("a.lua", "function M.ping() end\nreturn M"),
                    ("b.lua", "function M.ping() end\nreturn M"),
                ],
            );
            let calls: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| (r.evidence[0].start_line, r.to_id.split(':').nth(2).unwrap()))
                .collect();
            assert_eq!(
                calls,
                [(4, "b.lua"), (5, "a.lua"), (9, "a.lua"), (11, "a.lua")]
            );
        }
    }

    #[test]
    fn lua_concurrent_cold_and_cached_parses_keep_independent_quote_state() {
        let a = "local tool = require('one')\n".repeat(96);
        let b = "local tool = require(\"two\")\n".repeat(96);
        let (inv, _) = fixture("Lua", true, &[("a.lua", &a), ("b.lua", &b)]);
        for file in inv.files {
            assert_eq!(file.module_sites.unwrap().imports.len(), 96);
        }
        let broken = crate::syntax::parse("broken.lua", "Lua", b"x = 'unterminated\n");
        assert!(!broken.failures.is_empty());
        let clean = crate::syntax::parse("clean.lua", "Lua", b"local x = [[hello world]]\n");
        assert!(clean.failures.is_empty(), "{:?}", clean.failures);
    }

    #[test]
    fn lua_import_shadow_is_lexical() {
        for full in [false, true] {
            let (_, rows) = fixture(
                "Lua",
                full,
                &[
                    ("lib/tools.lua", "function M.ping() end\nreturn M\n"),
                    (
                        "main.lua",
                        r#"local tools = require 'lib.tools'
function by_arg(tools) tools.ping() end
function by_local()
  local tools = {}
  tools.ping()
end
function ok() tools.ping() end
"#,
                    ),
                ],
            );
            let callers = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.to_id.ends_with(":M.ping"))
                .map(|r| r.from_id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(callers, ["local/test:Lua:main.lua:function:ok"]);
        }
    }

    #[test]
    fn elixir_directives_do_not_all_bind_aliases() {
        for directive in [
            "import Org.Tools, only: []",
            "use Org.Tools",
            "use Org.Tools, as: Tools",
            "require Org.Tools",
        ] {
            let source =
                format!("defmodule Client do\n {directive}\n def run(), do: Tools.ping()\nend\n");
            let (_, rows) = fixture(
                "Elixir",
                true,
                &[
                    ("main.ex", &source),
                    (
                        "outer.ex",
                        "defmodule Org.Tools do\n def ping(), do: 1\nend\n",
                    ),
                    ("tools.ex", "defmodule Tools do\n def ping(), do: 2\nend\n"),
                ],
            );
            assert!(rows
                .iter()
                .any(|r| r.kind == "IMPORTS" && r.to_id == "file:outer.ex"));
            let targets = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":Client.run"))
                .map(|r| r.to_id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(targets, ["local/test:Elixir:tools.ex:method:Tools.ping"]);
        }
    }

    #[test]
    fn ambiguous_or_unknown_modules_leave_the_call_available_to_fallback() {
        let (inv,_) = fixture("Elixir",true,&[
            ("client.ex","defmodule Client do\n def run(), do: Other.ping()\n def next(), do: Missing.foo()\nend\n"),
            ("a.ex","defmodule Other do\n def ping(), do: 1\nend\n"),
            ("b.ex","defmodule Other do\n def ping(), do: 2\nend\n"),
        ]);
        let global = index(inv.files.iter().flat_map(|f| f.symbols.iter()));
        let modules = Modules::new(&inv);
        let client = &inv.files[0];
        let source = std::str::from_utf8(&client.content).unwrap();
        let direct = modules.module_calls(
            client,
            &global,
            source,
            &mut |_| panic!("no unique module should win"),
            None,
        );
        assert_eq!(direct, source);
    }

    #[test]
    fn elixir_commented_heads_preserve_visibility_and_arity() {
        let client = r#"defmodule Client do
  def run(), do: Lib.ping(1)
  def zero(), do: Lib.ping()
  def hidden(), do: Lib.secret(1)
end
"#;
        let lib = r#"defmodule Lib do
  def ping(), do: 0
  def(
    # Public guarded overload
    ping(x) when is_integer(x),
    do: x
  )
  defp(
    # Private, despite the parenthesis
    secret(x),
    do: x
  )
end
"#;
        for full in [false, true] {
            let (inv, rows) = fixture("Elixir", full, &[("client.ex", client), ("lib.ex", lib)]);
            let targets = |name: &str| {
                rows.iter()
                    .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(name))
                    .map(|r| &r.to_id)
                    .collect::<Vec<_>>()
            };
            for (from, line) in [(":Client.run", 3), (":Client.zero", 2)] {
                let to = inv.files[1]
                    .symbols
                    .iter()
                    .find(|s| s.start_line == line)
                    .unwrap();
                assert_eq!(targets(from), [&to.id], "{rows:?}");
            }
            assert!(inv.files[1].symbols.iter().any(|s| s.name == "secret"));
            assert!(targets(":Client.hidden").is_empty(), "{rows:?}");
        }
    }

    #[test]
    fn elixir_trailing_block_is_one_argument_even_with_a_pipeline() {
        let client = r#"defmodule Client do
  def run() do
    Lib.wrap() do
      :ok
    end
  end
  def piped(x) do
    x |> Lib.wrap() do
      :ok
    end
  end
  def inline(), do: Lib.wrap(do: :ok)
  def empty(), do: Lib.wrap()
end
"#;
        let lib = r#"defmodule Lib do
  def wrap(), do: :empty
  def wrap(opts), do: opts
  def wrap(x, opts), do: {x, opts}
end
"#;
        for full in [false, true] {
            let (inv, rows) = fixture("Elixir", full, &[("client.ex", client), ("lib.ex", lib)]);
            for (owner, line) in [
                (":Client.run", 3),
                (":Client.piped", 4),
                (":Client.inline", 3),
                (":Client.empty", 2),
            ] {
                let expected = &inv.files[1]
                    .symbols
                    .iter()
                    .find(|s| s.start_line == line)
                    .unwrap()
                    .id;
                let calls: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(owner))
                    .map(|r| &r.to_id)
                    .collect();
                assert_eq!(calls, [expected], "{owner}, full={full}");
            }
        }
    }

    #[test]
    fn elixir_default_argument_arity_selects_the_right_declaration() {
        let (inv, rows) = fixture("Elixir",true,&[
            ("client.ex","defmodule Client do\n def run(), do: Lib.ping(1)\n def both(), do: Lib.ping(1,2)\nend\n"),
            ("lib.ex",r#"defmodule Lib do
  def ping(), do: 0
  def ping(x, y \\ 0) when is_integer(x), do: x+y
end
"#)
        ]);
        let expected = &inv.files[1]
            .symbols
            .iter()
            .find(|s| s.start_line == 3)
            .unwrap()
            .id;
        for from in [":Client.run", ":Client.both"] {
            let targets = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(from))
                .map(|r| &r.to_id)
                .collect::<Vec<_>>();
            assert_eq!(targets, [expected], "{rows:?}");
        }
    }

    #[test]
    fn elixir_aliases_resolve_clauses_by_arity_and_keep_nested_calls() {
        let (inv,rows)=fixture("Elixir",true,&[
            ("main.ex",r#"defmodule Client do
  alias Org.Lib, warn: false, as: Util
  defmodule Helper do
    def go(), do: :ok
  end
  def nested(), do: Helper.go()
  def run(), do: Util.ping(:a)
  def zero(), do: Util.ping()
  def piped(x), do: x |> Util.ping()
end
"#),
            ("lib.ex","defmodule Org.Lib do\n def ping(), do: 0\n def ping(x) when is_atom(x), do: 1\n def ping(:b), do: 2\nend\n"),
        ]);
        assert!(rows.iter().any(|r| r.kind == "CALLS"
            && r.from_id.ends_with(":Client.nested")
            && r.to_id.ends_with("Helper.go")));
        for (name, line) in [
            (":Client.run", 3),
            (":Client.piped", 3),
            (":Client.zero", 2),
        ] {
            let to = inv.files[1]
                .symbols
                .iter()
                .find(|s| s.start_line == line)
                .unwrap();
            let targets = rows
                .iter()
                .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(name))
                .map(|r| r.to_id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(targets, [to.id.as_str()]);
        }
    }
}
