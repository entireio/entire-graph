//! Static module calls in grammars with file, package and alias references.
use super::*;
use crate::syntax::bash_scopes::{Base, Need};
use crate::syntax::module_sites::Import;
use std::borrow::Cow;

// The checks of sourced files under way: a file, the `source` in it (none
// for the file as a whole), what it must leave alone, and whether the file
// is itself sourced.
type Seen = HashSet<(String, Option<usize>, Need, bool)>;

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
            "Bash" | "Zsh" => relative(spec).or_else(|| local(&clean("", spec))),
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

    // A shell path in `language`. A literal path resolves beside the caller
    // or under the repository root. A path under the script's own directory
    // resolves beside the caller only, and only where it holds that
    // directory.
    pub(in crate::edges) fn shell_file(
        &self,
        f: &File,
        spec: &str,
        base: &Base,
        language: &str,
    ) -> Option<usize> {
        match base {
            Base::Unknown => None,
            Base::Caller => self.script_file(f, spec, language, true),
            Base::OwnDir { path, site } => {
                let trusted = self.trusted_sites(f).get(*site) == Some(&true);
                trusted
                    .then(|| self.script_file(f, path, language, false))
                    .flatten()
            }
        }
    }

    // Whether an import is in effect: always, unless it is a path under the
    // script's own directory that does not hold that directory.
    pub(in crate::edges) fn import_trusted(&self, f: &File, import: &Import) -> bool {
        if self.shell_hidden(f, import.runner.as_deref()) {
            return false;
        }
        match &import.base {
            Base::Unknown => false,
            Base::Caller => true,
            Base::OwnDir { site, .. } => self.trusted_sites(f).get(*site) == Some(&true),
        }
    }

    // The file an import names, through its base.
    pub(in crate::edges) fn import_file(&self, f: &File, import: &Import) -> Option<usize> {
        match &import.base {
            Base::Caller => self.module_file(f, import.target()),
            base => self.shell_file(f, &import.spec, base, &f.language),
        }
    }

    // Whether a shell function or alias named `runner`, defined in `f` or in
    // a file it sources, runs instead of that command.
    pub(in crate::edges) fn shell_hidden(&self, f: &File, runner: Option<&str>) -> bool {
        let Some(runner) = runner else {
            return false;
        };
        let slot = self
            .local
            .file(&f.path)
            .and_then(|i| self.shell_defines.get(&i));
        slot.is_some_and(|slot| {
            slot.get_or_init(|| {
                let mut names = HashSet::new();
                self.defines(f, &mut names, &mut HashSet::new());
                names
            })
            .contains(runner)
        })
    }

    // The functions and aliases `f` and every shell file it may source
    // define.
    fn defines(&self, f: &File, names: &mut HashSet<String>, seen: &mut HashSet<String>) {
        if seen.len() >= 64 || !seen.insert(f.path.clone()) {
            return;
        }
        let Some(shell) = shell(f) else {
            return;
        };
        names.extend(shell.effects.defines.iter().cloned());
        for (spec, base) in shell.sources.iter().filter_map(|s| s.target.as_ref()) {
            let found = match base {
                Base::Unknown => None,
                Base::Caller => self.script_file(f, spec, &f.language, true),
                Base::OwnDir { path, .. } => self.script_file(f, path, &f.language, false),
            };
            if let Some(i) = found {
                self.defines(&self.inv.files[i], names, seen);
            }
        }
    }

    // A script in `language` beside the caller or, with `root`, under the
    // repository root.
    fn script_file(&self, f: &File, spec: &str, language: &str, root: bool) -> Option<usize> {
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == language)
        };
        if spec.starts_with('/') || spec.is_empty() {
            return None;
        }
        local(&clean(directory(&f.path), spec))
            .or_else(|| root.then(|| local(&clean("", spec))).flatten())
    }

    // Which paths under the script's own directory in `f` hold that
    // directory, by site. Worked out once per file, then looked up.
    fn trusted_sites(&self, f: &File) -> &[bool] {
        let slot = self
            .local
            .file(&f.path)
            .and_then(|i| self.shell_sites.get(&i));
        let Some(slot) = slot else {
            return &[];
        };
        slot.get_or_init(|| {
            #[cfg(test)]
            self.shell_evaluations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let sites = shell(f).map_or(0, |s| s.sites.len());
            (0..sites)
                .map(|site| self.holds(f, site, false, &mut Seen::new(), 0))
                .collect()
        })
    }

    // Whether `site` of `f` holds the script's own directory: the file alone
    // trusts it, and each file sourced before it leaves alone what it needs.
    // `sourced`: `f` is itself sourced, so its `$0` names another script.
    fn holds(&self, f: &File, site: usize, sourced: bool, seen: &mut Seen, depth: usize) -> bool {
        let Some(site) = shell(f).and_then(|s| s.sites.get(site)) else {
            return false;
        };
        site.trusted
            && (site.guard.iter()).all(|(i, need)| self.leaves((f, sourced), *i, need, seen, depth))
    }

    // Whether the `index`th `source` of `f` leaves `need` alone: it runs a
    // shell file in the repository that changes nothing `need` names, and so
    // do the files that one sources in turn. A check already under way, as
    // in a cycle of files sourcing each other, is answered by that check.
    fn leaves(
        &self,
        (f, sourced): (&File, bool),
        index: usize,
        need: &Need,
        seen: &mut Seen,
        depth: usize,
    ) -> bool {
        const DEPTH: usize = 16;
        if depth >= DEPTH {
            return false;
        }
        if !seen.insert((f.path.clone(), Some(index), need.clone(), sourced)) {
            return true;
        }
        let Some(command) = shell(f).and_then(|s| s.sources.get(index)) else {
            return false;
        };
        let target = command
            .target
            .as_ref()
            .filter(|_| !(sourced && command.zero));
        let Some((spec, base)) = target else {
            return false;
        };
        let found = match base {
            Base::Unknown => None,
            Base::Caller => self.script_file(f, spec, &f.language, true),
            Base::OwnDir { path, site } => self
                .holds(f, *site, sourced, seen, depth + 1)
                .then(|| self.script_file(f, path, &f.language, false))
                .flatten(),
        };
        let Some(target) = found.map(|i| &self.inv.files[i]) else {
            return false;
        };
        if !seen.insert((target.path.clone(), None, need.clone(), true)) {
            return true;
        }
        let Some(shell) = shell(target) else {
            return false;
        };
        let effects = &shell.effects;
        !effects.opaque
            && !effects.redefines
            && !need
                .name
                .as_ref()
                .is_some_and(|n| effects.names.contains(n))
            && !(need.place && effects.moves)
            && (0..shell.sources.len())
                .all(|i| self.leaves((target, true), i, need, seen, depth + 1))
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
        let mut unknown_sources = Vec::new();
        let mut child_sources = Vec::new();
        if f.language == "Zsh" {
            for import in &sites.imports {
                match self.import_file(f, import) {
                    None => unknown_sources.push(&import.scope),
                    Some(i) if import.child_shell => {
                        child_sources.push((&import.scope, self.path(i)))
                    }
                    Some(_) => {}
                }
            }
        }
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
                // `python3() { ...; }` runs instead of the interpreter.
                if self.shell_hidden(f, call.runner.as_deref()) {
                    continue;
                }
                let found = match (&call.base, call.language) {
                    (Base::Caller, None) => self.module_file(f, &call.name),
                    (base, language) => {
                        self.shell_file(f, &call.name, base, language.unwrap_or(lang))
                    }
                };
                if let Some(i) = found {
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
                .filter(|i| i.scope.contains(&at) && self.import_trusted(f, i))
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
            let mut excluded = unknown_sources.iter().any(|scope| scope.contains(&at));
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
            let member = if matches!(lang, "Bash" | "Zsh") {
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
                    if let Some(target) = self.import_file(f, i) {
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
                "Bash" | "Zsh" | "Dart" => {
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
                            let Some(target) = self.import_file(owner, import) else {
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
                    // Do not recover a child-only function by name outside
                    // its shell. A local or visible import still wins.
                    if selected.is_empty() && !excluded {
                        excluded = child_sources.iter().any(|(scope, path)| {
                            !scope.contains(&at) && candidates.clone().any(|s| s.file_path == *path)
                        });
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
                    let start = if matches!(lang, "Bash" | "Zsh") {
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

// The own-directory analysis of a shell file.
fn shell(f: &File) -> Option<&crate::syntax::bash_scopes::Shell> {
    f.module_sites.as_deref().and_then(|s| s.shell.as_ref())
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
                language: match path.rsplit('.').next() {
                    Some("yaml") => "YAML",
                    Some("py") => "Python",
                    Some("js") => "JavaScript",
                    Some("rb") => "Ruby",
                    _ => language,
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
    fn sourced_shell_functions_prefer_the_sibling_in_both_shells() {
        for (language, ext) in [("Bash", "sh"), ("Zsh", "zsh")] {
            let local = format!("bin/lib.{ext}");
            let other = format!("lib.{ext}");
            for command in ["source", "."] {
                let source = format!("run() {{ {command} './{other}'; ping; }}\n");
                for full in [false, true] {
                    let (inv, edges) = fixture(
                        language,
                        full,
                        &[
                            ("bin/main", &source),
                            (&local, "ping() { true; }\n"),
                            (&other, "ping() { false; }\n"),
                        ],
                    );
                    let [caller, sibling, decoy] = inv.files.as_slice() else {
                        unreachable!()
                    };
                    for (kind, from, to) in [
                        ("IMPORTS", &caller.id, &sibling.id),
                        ("CALLS", &caller.symbols[0].id, &sibling.symbols[0].id),
                    ] {
                        assert!(
                            edges.iter().any(|e| e.kind == kind
                                && e.from_id == *from
                                && e.to_id == *to
                                && e.resolution == "import_resolved"
                                && e.confidence == 0.9),
                            "{language} {source} {edges:#?}"
                        );
                    }
                    assert!(!edges.iter().any(|e| {
                        e.to_id == decoy.id || e.kind == "CALLS" && e.to_id == decoy.symbols[0].id
                    }));
                }
            }
        }
    }

    #[test]
    fn zsh_source_requires_a_static_unshadowed_command() {
        for source in [
            "# source ./lib.zsh\necho '. ./lib.zsh'\n",
            "source \"$file\"\n. \"$dir/lib.zsh\"\n",
            "source \"$(dirname \"${BASH_SOURCE[0]}\")/lib.zsh\"\n",
            "source() { echo ignored; }\nsource ./lib.zsh\n",
            "alias source=echo\nsource ./lib.zsh\n",
            "./lib.zsh\nbash lib.zsh\n",
        ] {
            let (_, edges) = fixture(
                "Zsh",
                true,
                &[("main.zsh", source), ("lib.zsh", "ping() { true; }\n")],
            );
            assert!(
                !edges
                    .iter()
                    .any(|e| e.kind == "IMPORTS" || e.resolution == "import_resolved"),
                "{source} {edges:#?}"
            );
        }
    }

    #[test]
    fn quoted_shell_sources_keep_each_path_component() {
        for (language, ext) in [("Zsh", "zsh"), ("Bash", "sh")] {
            for (argument, expected) in [
                (r#""$here/lib.EXT""#, Some("bin/lib")),
                (r#""$here/sub"/lib.EXT"#, Some("bin/sub/lib")),
                (r#""${here}/sub/lib.EXT""#, Some("bin/sub/lib")),
                (r#""$(dirname "$0")/sub/lib.EXT""#, Some("bin/sub/lib")),
                (r#""$here""/sub"/lib.EXT"#, Some("bin/sub/lib")),
                (r#""$here/missing"/lib.EXT"#, None),
                (r#""prefix$here"/lib.EXT"#, None),
                (r#""$here/$part"/lib.EXT"#, None),
                (r#""$(dirname "$0/other")"/lib.EXT"#, None),
            ] {
                let argument = argument.replace("EXT", ext);
                check_shell_source(
                    language,
                    ext,
                    "here=$(dirname \"$0\")\n",
                    &argument,
                    "",
                    expected,
                );
            }
        }
    }

    #[test]
    fn unresolved_zsh_sources_do_not_select_a_unique_decoy() {
        for command in ["source", "."] {
            for (overwrite, argument) in [
                ("here=$(dirname \"$BASH_SOURCE\")\n", r#""$here"/lib.zsh"#),
                ("", r#""$here/missing"/lib.zsh"#),
                ("", r#""$here/$part"/lib.zsh"#),
            ] {
                let script =
                    format!("here=$(dirname \"$0\")\n{overwrite}{command} {argument}\nhelper\n");
                for full in [false, true] {
                    let (_, edges) = fixture(
                        "Zsh",
                        full,
                        &[
                            ("bin/main.zsh", &script),
                            ("bin/lib.zsh", "helper() { true; }\n"),
                        ],
                    );
                    assert!(
                        !edges
                            .iter()
                            .any(|e| matches!(e.kind.as_str(), "IMPORTS" | "CALLS")),
                        "{script} {edges:#?}"
                    );
                }
            }
            let script = format!(
                "local_fn() {{ true; }}\n{command} \"$unknown\"\n{command} ./lib.zsh\nhelper\nlocal_fn\n"
            );
            let (inv, edges) = fixture(
                "Zsh",
                true,
                &[
                    ("bin/main.zsh", &script),
                    ("bin/lib.zsh", "helper() { true; }\n"),
                ],
            );
            for (file, resolution) in [(0, "exact"), (1, "import_resolved")] {
                assert!(
                    edges.iter().any(|e| e.kind == "CALLS"
                        && e.to_id == inv.files[file].symbols[0].id
                        && e.resolution == resolution),
                    "{script} {edges:#?}"
                );
            }
        }
    }

    #[test]
    fn shell_directory_depends_on_where_zero_is_evaluated() {
        let zero = r#"here=$(dirname "$0")"#;
        for (language, ext) in [("Zsh", "zsh"), ("Bash", "sh")] {
            let lib = format!("bin/lib.{ext}");
            for cmd in ["source", "."] {
                let direct = format!(r#"{cmd} "$(dirname "$0")/lib.{ext}""#);
                let read = format!(r#"{cmd} "$here/lib.{ext}""#);
                for (outer, body, top_level) in [
                    ("", direct, false),
                    ("", format!("{zero}; {read}"), false),
                    (zero, read.clone(), true),
                    (zero, format!("if test x; then {zero}; fi; {read}"), false),
                ] {
                    let script = format!("{outer}\nrun() {{ {body}; helper; }}\nrun\n");
                    for full in [false, true] {
                        let (inv, edges) = fixture(
                            language,
                            full,
                            &[("bin/main", &script), (&lib, "helper() { true; }\n")],
                        );
                        let target = &inv.files[1];
                        for (kind, id) in
                            [("IMPORTS", &target.id), ("CALLS", &target.symbols[0].id)]
                        {
                            let mut found =
                                edges.iter().filter(|e| e.kind == kind && e.to_id == *id);
                            if language == "Bash" || top_level {
                                assert!(
                                    found
                                        .next()
                                        .is_some_and(|e| e.resolution == "import_resolved"
                                            && e.confidence == 0.9),
                                    "{language} {script} {edges:#?}"
                                );
                            }
                            assert!(found.next().is_none(), "{language} {script} {edges:#?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn shell_unresolved_sources_preserve_only_supported_matches() {
        for (language, ext) in [("Zsh", "zsh"), ("Bash", "sh")] {
            let lib = format!("bin/lib.{ext}");
            let missing = format!("./missing.{ext}");
            for cmd in ["source", "."] {
                for arg in [missing.as_str(), r#""$file""#, "$file", r#""$file"; true"#] {
                    let script = format!("{cmd} {arg}; helper\n");
                    for full in [false, true] {
                        let (inv, edges) = fixture(
                            language,
                            full,
                            &[("bin/main", &script), (&lib, "helper() { true; }\n")],
                        );
                        let mut imports = edges.iter().filter(|e| e.kind == "IMPORTS");
                        if arg == missing {
                            assert!(
                                imports.next().is_some_and(
                                    |e| e.to_id == format!("external:import:{missing}")
                                ),
                                "{language} {script} {edges:#?}"
                            );
                        }
                        assert!(imports.next().is_none(), "{language} {script} {edges:#?}");
                        let mut calls = edges.iter().filter(|e| e.kind == "CALLS");
                        // Bash retains its generic fallback for unmasked commands.
                        if language == "Bash" && full && arg != r#""$file""# {
                            assert!(
                                calls
                                    .next()
                                    .is_some_and(|e| e.to_id == inv.files[1].symbols[0].id
                                        && e.resolution == "name_only"
                                        && e.confidence == 0.68),
                                "{language} {script} {edges:#?}"
                            );
                        }
                        assert!(calls.next().is_none(), "{language} {script} {edges:#?}");
                    }
                }
            }
        }
    }

    #[test]
    fn shell_local_call_confidence_is_independent_of_sources() {
        for (language, ext) in [("Zsh", "zsh"), ("Bash", "sh")] {
            let lib = format!("lib.{ext}");
            for prefix in [
                String::new(),
                format!("source ./{lib}\n"),
                format!(". ./{lib}\n"),
            ] {
                let script = format!("local_fn() {{ true; }}\n{prefix}local_fn\n");
                for full in [false, true] {
                    let (inv, edges) = fixture(
                        language,
                        full,
                        &[("main", &script), (&lib, "helper() { true; }\n")],
                    );
                    let main = &inv.files[0];
                    let mut calls = edges.iter().filter(|e| e.kind == "CALLS");
                    assert!(
                        calls.next().is_some_and(|e| e.from_id == main.id
                            && e.to_id == main.symbols[0].id
                            && e.resolution == "exact"
                            && e.confidence == 0.92)
                            && calls.next().is_none(),
                        "{language} {script} {edges:#?}"
                    );
                }
            }
        }
    }

    #[test]
    fn zsh_checks_zero_at_directory_evaluation() {
        let direct = r#""$(dirname "$0")/lib.zsh""#;
        let read = r#""$here/lib.zsh""#;
        let here = "here=$(dirname \"$0\")\n";
        for write in [
            "0=other/main.zsh\n",
            "0=\"other/main.zsh\"\n",
            "0=$other\n",
            "if test x; then 0=other/main.zsh; fi\n",
        ] {
            check_shell_source("Zsh", "zsh", write, direct, "", None);
            check_shell_source("Zsh", "zsh", &format!("{write}{here}"), read, "", None);
            check_shell_source(
                "Zsh",
                "zsh",
                &format!("{here}{write}"),
                read,
                "",
                Some("bin/lib"),
            );
        }
        for before in ["( 0=other/main.zsh )\n", "echo 0=other/main.zsh\n"] {
            check_shell_source("Zsh", "zsh", before, direct, "", Some("bin/lib"));
        }
        check_shell_source(
            "Bash",
            "sh",
            "0=other/main.sh\n",
            r#""$(dirname "$0")/lib.sh""#,
            "",
            Some("bin/lib"),
        );
    }

    #[test]
    fn zsh_sourced_functions_stay_in_the_child_shell() {
        for cmd in ["source", "."] {
            let load = format!("{cmd} ./lib.zsh");
            for (script, visible) in [
                (format!("( {load} )\nhelper"), false),
                (format!("( {load}; helper )"), true),
                (format!("( {load} <<< input )\nhelper"), false),
                (format!("( {load} <<< input\nhelper )"), true),
                (format!("( {load} <<EOF\ninput\nEOF\n)\nhelper"), false),
                (format!("( {load} <<EOF\ninput\nEOF\nhelper )"), true),
                (format!("{load} 0<<< input | cat\nhelper"), false),
                (format!("true | {load} <<< input\nhelper"), true),
                (format!("{load}\n( {load} <<< input )\nhelper"), true),
                (format!("( {load} )\n( helper )"), false),
                (format!("helper\n( {load} )"), false),
                (format!("( ( {load} ); helper )"), false),
                (format!("value=$({load})\nhelper"), false),
                (format!("value=$({load}; helper)"), true),
                (format!("cat <({load})\nhelper"), false),
                (format!("cat <({load}; helper)"), true),
                (format!("{load} &\nhelper"), false),
                (format!("{load} | cat\nhelper"), false),
                (format!("true | {load}\nhelper"), true),
                (format!("{{ {load}; }}\nhelper"), true),
                (format!("{load}\n( {load} )\nhelper"), true),
            ] {
                check_zsh_visibility(&script, "lib.zsh", true, visible);
            }

            // An ordinary function can load definitions into the calling shell.
            let script = format!("load() {{ {load}; }}\nload\nhelper\n");
            let (inv, edges) = fixture(
                "Zsh",
                true,
                &[("main.zsh", &script), ("lib.zsh", "helper() { true; }\n")],
            );
            assert!(
                edges.iter().any(|e| e.kind == "CALLS"
                    && e.to_id == inv.files[1].symbols[0].id
                    && e.resolution == "name_only"),
                "{script} {edges:#?}"
            );
        }
    }

    #[test]
    fn zsh_process_substitutions_are_not_source_filenames() {
        for cmd in ["source", "."] {
            let script = |arg: &str| format!("emit() {{ echo generated; }}\n{cmd} {arg}\nhelper\n");
            for arg in ["<(emit)", ">(emit)", "=(emit)", "<(emit)/lib.zsh"] {
                check_zsh_visibility(&script(arg), arg, false, false);
            }
            check_zsh_visibility(&script("<(emit)"), "lib.zsh", false, false);
            check_zsh_visibility(&script("lib.zsh<(emit)"), "lib.zsh", false, false);
            for literal in ["'<(emit)'", "\"<(emit)\""] {
                check_zsh_visibility(&script(literal), "<(emit)", true, true);
            }
        }
    }

    fn check_zsh_visibility(script: &str, path: &str, imported: bool, visible: bool) {
        for full in [false, true] {
            let (inv, edges) = fixture(
                "Zsh",
                full,
                &[("main.zsh", script), (path, "helper() { echo sibling; }\n")],
            );
            let lib = &inv.files[1];
            for (kind, target, expected) in [
                ("IMPORTS", &lib.id, imported),
                ("CALLS", &lib.symbols[0].id, visible),
            ] {
                let mut found = edges
                    .iter()
                    .filter(|e| e.kind == kind && (kind == "IMPORTS" || e.to_id == *target));
                if expected {
                    assert!(
                        found.next().is_some_and(|e| e.from_id == inv.files[0].id
                            && e.to_id == *target
                            && e.resolution == "import_resolved"
                            && e.confidence == 0.9),
                        "{script} {edges:#?}"
                    );
                }
                assert!(found.next().is_none(), "{script} {edges:#?}");
            }
        }
    }

    #[test]
    fn zsh_sources_require_the_reaching_script_directory() {
        let zero = "here=$(dirname \"$0\")\n";
        let foreign = "here=$(dirname \"$BASH_SOURCE\")\n";
        let overwritten = format!("{zero}{foreign}");
        let restored = format!("{foreign}{zero}");
        let conditional = format!("{zero}if test -n \"$flag\"; then {foreign}fi\n");
        for (before, after, expected) in [
            (foreign, zero, None),
            (&overwritten, "", None),
            (&conditional, "", None),
            (&restored, "", Some("bin/lib")),
            (zero, foreign, Some("bin/lib")),
        ] {
            check_shell_source("Zsh", "zsh", before, r#""$here"/lib.zsh"#, after, expected);
            check_shell_source(
                "Bash",
                "sh",
                before,
                r#""$here"/lib.sh"#,
                after,
                Some("bin/lib"),
            );
        }
    }

    fn check_shell_source(
        language: &str,
        ext: &str,
        before: &str,
        argument: &str,
        after: &str,
        expected: Option<&str>,
    ) {
        let sibling = format!("bin/lib.{ext}");
        let nested = format!("bin/sub/lib.{ext}");
        for command in ["source", "."] {
            let script = format!("{before}{command} {argument}\n{after}helper\n");
            for full in [false, true] {
                let (inv, edges) = fixture(
                    language,
                    full,
                    &[
                        ("bin/main", &script),
                        (&sibling, "helper() { echo sibling; }\n"),
                        (&nested, "helper() { echo nested; }\n"),
                    ],
                );
                for kind in ["IMPORTS", "CALLS"] {
                    let matches: Vec<_> = edges
                        .iter()
                        .filter(|e| {
                            e.kind == kind
                                && e.from_id == inv.files[0].id
                                && (kind == "IMPORTS"
                                    || inv.files[1..].iter().any(|f| e.to_id == f.symbols[0].id))
                        })
                        .collect();
                    if let Some(stem) = expected {
                        let path = format!("{stem}.{ext}");
                        let target = inv
                            .files
                            .iter()
                            .find(|f| f.path == path)
                            .expect("fixture target");
                        let id = if kind == "IMPORTS" {
                            &target.id
                        } else {
                            &target.symbols[0].id
                        };
                        assert!(
                            matches!(matches.as_slice(), [edge] if edge.to_id == *id
                                && edge.resolution == "import_resolved" && edge.confidence == 0.9),
                            "{language} {script} {kind} {edges:#?}"
                        );
                    } else {
                        assert!(matches.is_empty(), "{language} {script} {edges:#?}");
                    }
                }
            }
        }
    }

    #[test]
    fn scripts_under_their_own_directory_and_through_interpreters() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/c.sh", "ping() { true; }\n"),
            ("scripts/tool.py", "print('tool')\n"),
            ("scripts/app.js", "console.log('app')\n"),
            ("scripts/task.rb", "puts 'task'\n"),
            // Only at the root: a path under the script's directory misses it.
            ("root.sh", "echo root\n"),
            ("c.sh", "ping() { false; }\n"),
        ];
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            ("\"$(dirname \"$0\")/b.sh\"\n", &[("CALLS", "scripts/b.sh")]),
            (
                "SCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" &>/dev/null && pwd -P)\"\n\"${SCRIPT_DIR}/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // An unquoted path splits on a space in the directory or on any
            // `IFS`; an unquoted command name may also split before its `/`,
            // as `$launcher/x` with `launcher='eval here=/tmp #'` runs `eval`.
            ("here=$(dirname -- \"$BASH_SOURCE\")\nbash $here/b.sh\n", &[]),
            ("here=$(dirname -- \"$BASH_SOURCE\")\n$here/b.sh\n", &[]),
            // `BASH_ARGV0` changes what `$0` is.
            ("BASH_ARGV0=/tmp/other/a.sh\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("export BASH_ARGV0=/tmp/x\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("read -r CDPATH < x\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            ("printf -v BASH_ARGV0 /tmp/x\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            // So do a bare script path and a bare `cd` operand.
            ("here=$(dirname $0)\n\"$here/b.sh\"\n", &[]),
            ("here=$(cd $(dirname \"$0\") && pwd)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nl='eval here=/tmp #'\n$l/x\n\"$here/b.sh\"\n", &[]),
            // A computed option of `printf` or `wait` may name a variable.
            ("here=$(dirname \"$0\")\nopt=-v\nprintf \"$opt\" here /tmp\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nopt=-p\nwait \"$opt\" here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\no=v\nprintf \"-$o\" here /tmp\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\no=p\nwait -\"$o\" here\n\"$here/b.sh\"\n", &[]),
            // An integer evaluates its values as arithmetic.
            ("here=$(dirname \"$0\")\ndeclare -i n='here=0'\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nf() { local -i n; n='here=0'; }\n\"$here/b.sh\"\n", &[]),
            // `mapfile -C` runs its text as code.
            ("here=$(dirname \"$0\")\nmapfile -c 1 -C 'here=/tmp; :' rows <<< row\n\"$here/b.sh\"\n", &[]),
            (
                "here=$(dirname \"$0\")\nsource \"$here/c.sh\"\nrun() { ping; }\n",
                &[("IMPORTS", "scripts/c.sh")],
            ),
            (
                ". \"$(dirname \"${BASH_SOURCE[0]}\")\"/c.sh\n",
                &[("IMPORTS", "scripts/c.sh")],
            ),
            (
                "python3 tool.py\nnode app.js\nruby task.rb\n",
                &[
                    ("CALLS", "scripts/tool.py"),
                    ("CALLS", "scripts/app.js"),
                    ("CALLS", "scripts/task.rb"),
                ],
            ),
            (
                "here=$(dirname \"$0\")\npython3 \"$here/tool.py\"\nbash \"$here/b.sh\"\n",
                &[("CALLS", "scripts/tool.py"), ("CALLS", "scripts/b.sh")],
            ),
            // A function may run from its definition on, before the
            // assignment that follows it.
            ("run() { \"$here/b.sh\"; }\nhere=$(dirname \"$0\")\nrun\n", &[]),
            (
                "SCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\nsource \"${SCRIPT_DIR}/c.sh\"\n",
                &[("IMPORTS", "scripts/c.sh")],
            ),
            (". \"$(dirname \"$0\")/c.sh\"\n", &[("IMPORTS", "scripts/c.sh")]),
            // A `local` declared apart from its assignment.
            (
                "f() { local here; here=$(dirname \"$0\"); \"$here/b.sh\"; }\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // A capture in a child shell is a write.
            ("(here=$(dirname \"$0\"); \"$here/b.sh\")\n\"$here/c.sh\"\n", &[]),
            // Declarations that keep the directory, in their own scope.
            (
                "readonly here=$(dirname \"$0\")\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "declare here=$(dirname \"$0\")\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "f() { local here=$(dirname \"$0\"); \"$here/b.sh\"; }\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "f() { typeset here; here=$(dirname \"$0\"); \"$here/b.sh\"; }\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // A `local` holding the same directory hides nothing.
            (
                "here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\nmain() { local here=$(dirname \"$0\"); run; }\nmain\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // A branch's own read sees its write.
            (
                "if true; then here=$(dirname \"$0\"); \"$here/b.sh\"; fi\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "if here=$(dirname \"$0\"); then \"$here/b.sh\"; fi\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // Comparisons, prompts and arithmetic on other names.
            (
                "here=$(dirname \"$0\")\n[ \"$1\" = --help ] && exit 0\n[[ $x = y ]]\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nread -r -p \"Enter $x: \" ans\nwait \"$pid\"\nprintf \"%s\\n\" \"$x\"\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nfor ((i = 0; i < 2; i++)); do \"$here/b.sh\"; done\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // Long options, interpolated trap text and prose that spell the name.
            (
                "root=$(cd \"$(dirname \"$0\")\" && pwd)\ntmp=$(mktemp)\ntrap \"rm -f $tmp\" EXIT\n\"$root/b.sh\" --root /tmp --root=x -DSRC=1\necho \"$x root\" \"$tmp root\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // Text that only looks like the name is no mention of it.
            (
                "here=$(dirname \"$0\")\necho \"here we go\" 'here, again'\n\"$here/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            // Any other variable, or one that is not the directory everywhere:
            // every mention that is neither a read nor an own-directory
            // assignment, whatever command makes it.
            ("here=$(dirname \"$0\")\nread -r here\n\"$here/b.sh\"\n", &[]),
            // Writes through `let` and `eval`, and a global write or a `local`
            // seen by a function its function calls.
            ("here=$(dirname \"$0\")\nlet here=1\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\neval \"here=/opt\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nf() { declare -g here=/opt; }\nf\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\nmain() { local here=/opt; run; }\nmain\n", &[]),
            ("here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\nmain() { local here; run; }\nmain\n", &[]),
            // Every other command that names the variable.
            ("here=$(dirname \"$0\")\nprintf -v here x\n\"$here/b.sh\"\n", &[]),
            ("declare -g here=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nmapfile -t here < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ngetopts ab here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nselect here in a; do break; done\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare -n ref=here\nref=/opt\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( here = 1 ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=$(( here + 1 ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nhere+=/x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n: \"${here:=/opt}\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nlet \"here=1\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'here=/opt' DEBUG\n\"$here/b.sh\"\n", &[]),
            // `eval` or a computed target: no variable holds the directory.
            ("here=$(dirname \"$0\")\neval \"x=1\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncommand eval \"$cmd\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare \"$name=/opt\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare -n ref=\"$name\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nprintf -v \"$name\" x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nread -r \"$name\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nlet \"$name=1\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nunset \"$name\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( $name = 1 ))\n\"$here/b.sh\"\n", &[]),
            // A write in a branch does not reach a read outside it.
            ("if true; then here=$(dirname \"$0\"); fi\n\"$here/b.sh\"\n", &[]),
            ("if true; then here=$(dirname \"$0\"); else \"$here/b.sh\"; fi\n", &[]),
            ("if a; then :; elif b; then here=$(dirname \"$0\"); fi\n\"$here/b.sh\"\n", &[]),
            ("case x in a) here=$(dirname \"$0\");; esac\n\"$here/b.sh\"\n", &[]),
            ("while a; do here=$(dirname \"$0\"); done\n\"$here/b.sh\"\n", &[]),
            ("until a; do here=$(dirname \"$0\"); done\n\"$here/b.sh\"\n", &[]),
            ("for f in a; do here=$(dirname \"$0\"); done\n\"$here/b.sh\"\n", &[]),
            ("[ -n \"$x\" ] && here=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("[ -n \"$x\" ] || here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\n", &[]),
            // Names hidden by quoting, attached options, arithmetic text,
            // `builtin` or `command`, a here-document, a comment or `&`.
            ("here=$(dirname \"$0\")\nread -r h\\ere < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nunset \\here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n\\eval \"her\"\"e=/opt\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n$'eval' $'here=/opt'\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nprintf -vhere /opt\n\"$here/b.sh\"\n", &[]),
            // A destination's subscript is arithmetic, which may assign.
            ("here=$(dirname \"$0\")\nprintf -v 'arr[here=0]' x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nread -r 'arr[here=0]' < x\n\"$here/b.sh\"\n", &[]),
            // `CDPATH` moves the form's own `cd`.
            ("CDPATH=/opt\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            ("export CDPATH=/opt\n\"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"\n", &[]),
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\nIFS=/\nbash $here/b.sh\n", &[]),
            ("here=$(dirname \"$0\")\nIFS=/\nbash $(dirname \"$0\")/b.sh\n", &[]),
            // A non-empty or computed prefix on the form's `cd`, and an
            // option of `command` that is quoted.
            ("here=$(CDPATH=sandbox cd \"$(dirname \"$0\")\" >/dev/null && pwd)\n\"$here/b.sh\"\n", &[]),
            ("here=$(CDPATH=$x cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncommand \"-p\" eval 'here=/tmp'\n\"$here/b.sh\"\n", &[]),
            // After a `source`, a quoted path keeps its edge.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/c.sh\"\nbash $here/b.sh\n",
                &[("IMPORTS", "scripts/c.sh")],
            ),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/c.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/c.sh"), ("CALLS", "scripts/b.sh")],
            ),
            ("here=$(dirname \"$0\")\nread -ahere < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nprintf -v\"$n\" /opt\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nwait -p \"$n\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nlet x=here=1\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nlet 'x = here = 1'\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ne='here = 1'\n: $((e))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nbuiltin read -r \"${v}e\" <<< /opt\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncommand printf -v \"${v}e\" /opt\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nbuiltin declare -n r=\"${v}e\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap \"$c\" RETURN\n\"$here/b.sh\"\n", &[]),
            // The literal `/dev/stdin` stays an external import.
            (
                "here=$(dirname \"$0\")\n. /dev/stdin <<'EOF'\nhere=/opt\nEOF\n\"$here/b.sh\"\n",
                &[("IMPORTS", "external:import:/dev/stdin")],
            ),
            (
                "here=$(dirname \"$0\")\nsource /dev/stdin <<< \"$cmd\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "external:import:/dev/stdin")],
            ),
            ("[ -n \"$x\" ] && # set the directory\n  here=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\") &\nwait\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nwait -np \"$n\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nread -r $'\\x68ere' < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nread -r $'h\\145re' < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nlet --here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx='--here'\n: $((x))\n\"$here/b.sh\"\n", &[]),
            // Writes that never reach the shell that reads them.
            ("here=$(dirname \"$0\") ./setup.sh\n\"$here/b.sh\"\n", &[]),
            ("echo | here=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("x=$(here=$(dirname \"$0\"))\n\"$here/b.sh\"\n", &[]),
            ("init() { here=$(dirname \"$0\"); }\n\"$here/b.sh\"\n", &[]),
            (
                "f() { local here; here=$(dirname \"$0\"); }\n\"$here/b.sh\"\n",
                &[],
            ),
            // A length or an operator is not the script's path.
            ("here=$(dirname \"${#0}\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nfor here in a; do \"$here/b.sh\"; done\n", &[]),
            ("other=/tmp\n\"$other/b.sh\"\n\"$HOME/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nhere=/tmp\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nunset here\n\"$here/b.sh\"\n", &[]),
            ("\"$here/b.sh\"\nhere=$(dirname \"$0\")\n", &[]),
            ("here=$(dirname \"$1\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n\"${here:-.}/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n\"$here/$name.sh\"\n", &[]),
            ("here=$(cd \"$(dirname \"$0\")/..\" && pwd)\n\"$here/b.sh\"\n", &[]),
            (
                "f() { local here=$(dirname \"$0\"); }\ng() { \"$here/b.sh\"; }\n",
                &[],
            ),
            (
                "here=$(dirname \"$0\")\nf() { local here; \"$here/b.sh\"; }\n",
                &[],
            ),
            // Missing files, including one that exists only at the root.
            (
                "here=$(dirname \"$0\")\n\"$here/missing.sh\"\nsource \"$here/missing.sh\"\n\"$here/root.sh\"\nsource \"$here/root.sh\"\npython3 missing.py\n",
                &[],
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    // Each script as `scripts/a.sh` beside `targets`: the files it calls or
    // imports, or the external imports it leaves, in both profiles.
    fn own_dir_cases(targets: &[(&str, &str)], cases: &[(&str, &[(&str, &str)])]) {
        for full in [false, true] {
            for (source, expected) in cases {
                let mut files = vec![("scripts/a.sh", *source)];
                files.extend(targets);
                let (inv, edges) = fixture("Bash", full, &files);
                let caller = &inv.files[0];
                let mut found: Vec<_> = edges
                    .iter()
                    .filter(|e| {
                        let inside = e.from_id == caller.id
                            || caller.symbols.iter().any(|s| s.id == e.from_id);
                        // External imports too: a missing file must leave none.
                        let target =
                            e.to_id.starts_with("file:") || e.to_id.starts_with("external:import:");
                        inside && e.kind != "DEFINES" && target
                    })
                    .map(|e| (e.kind.as_str(), e.to_id.as_str()))
                    .collect();
                found.sort_unstable();
                let mut want: Vec<_> = expected
                    .iter()
                    .map(|&(kind, path)| match path.strip_prefix("external:") {
                        Some(_) => (kind, path.to_string()),
                        None => (kind, format!("file:{path}")),
                    })
                    .collect();
                want.sort_unstable();
                let want: Vec<_> = want.iter().map(|(k, p)| (*k, p.as_str())).collect();
                assert_eq!(found, want, "{source}");
                if source.contains("run() { ping; }") {
                    // The sourced file's functions resolve through it.
                    assert!(
                        edges.iter().any(|e| e.kind == "CALLS"
                            && e.from_id.ends_with(":run")
                            && e.to_id.contains("scripts/c.sh")),
                        "{edges:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn declarations_and_prose_keep_the_own_directory() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/tool.py", "print('tool')\n"),
            ("scripts/lib.sh", "log() { echo \"$*\" >&2; }\n"),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            // Usage text, strict mode and option parsing.
            (
                "#!/usr/bin/env bash\nset -euo pipefail\nhere=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\nusage() { echo \"usage: $0 [-v] target\" >&2; exit 1; }\nverbose=0\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -v|--verbose) verbose=1 ;;\n    -h|--help) usage ;;\n    *) break ;;\n  esac\n  shift\ndone\n\"$here/b.sh\" \"$@\"\n",
                b,
            ),
            // A cleanup trap and a move into the absolute directory.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\ntmp=$(mktemp -d)\ncleanup() { rm -rf \"$tmp\"; }\ntrap cleanup EXIT\ncd \"$here\"\n\"$here/b.sh\" \"$tmp\"\n",
                b,
            ),
            // A log function that prints the variable.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nlog() { echo \"[$(date +%T)] $*\" >&2; }\nlog \"running from $here\"\nlog \"here=$here\"\n\"$here/b.sh\"\n",
                b,
            ),
            // A main function.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nmain() {\n  local target=\"${1:-all}\"\n  \"$here/b.sh\" \"$target\"\n}\nmain \"$@\"\n",
                b,
            ),
            // Option parsing after sourcing a library that leaves it alone.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/lib.sh\"\nwhile getopts \"vh\" opt; do\n  case $opt in\n    v) set -x ;;\n    h) log usage; exit 0 ;;\n  esac\ndone\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/lib.sh"), ("CALLS", "scripts/b.sh")],
            ),
            // A local path built from it.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nbuild() {\n  local out=\"$here/out\"\n  mkdir -p \"$out\"\n  \"$here/b.sh\" \"$out\"\n}\nbuild\n",
                b,
            ),
            ("here=$(dirname \"$0\")\necho \"here: $here\"\n\"$here/b.sh\"\n", b),
            // A visit to the absolute directory and back.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\npushd \"$here\" >/dev/null\npython3 \"$here/tool.py\"\npopd >/dev/null\n",
                &[("CALLS", "scripts/tool.py")],
            ),
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\nexport here\n\"$here/b.sh\"\n", b),
            (
                "SCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\necho \"SCRIPT_DIR=$SCRIPT_DIR\"\n\"$SCRIPT_DIR/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
            (
                "export SCRIPT_DIR=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\n\"$SCRIPT_DIR/b.sh\"\n",
                b,
            ),
            // Declarations that keep the value, with or without one.
            ("here=$(dirname \"$0\")\nexport here\n\"$here/b.sh\"\n", b),
            ("export here=$(dirname \"$0\")\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ndeclare -x here\n\"$here/b.sh\"\n", b),
            ("declare -r here=$(dirname \"$0\")\n\"$here/b.sh\"\n", b),
            ("typeset -x here=$(dirname \"$0\")\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nf() { export here; \"$here/b.sh\"; }\nf\n", b),
            ("f() { local -r here=$(dirname \"$0\"); \"$here/b.sh\"; }\n", b),
            // Text that spells an assignment in an argument assigns nothing.
            ("here=$(dirname \"$0\")\nprintf \"here=%s\\n\" \"$here\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nenv here=/opt ./setup\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nlogger -t x \"here=$here\" 'here+=1'\n\"$here/b.sh\"\n", b),
            // A prefix sets `CDPATH` or `IFS` for its command only, and a
            // quoted path does not split.
            ("here=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nwhile IFS= read -r l; do :; done < x\nbash \"$here/b.sh\"\n", b),
            ("IFS=$'\\n\\t'\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", b),
            // A declaration without a value in a function starts an empty
            // variable there, and other options change the value.
            ("here=$(dirname \"$0\")\nf() { declare -r here; \"$here/b.sh\"; }\nf\n", &[]),
            ("here=$(dirname \"$0\")\nf() { local -r here; \"$here/b.sh\"; }\nf\n", &[]),
            ("here=$(dirname \"$0\")\nf() { typeset -x here; }\ng() { \"$here/b.sh\"; }\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare -l here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nexport -n here\n\"$here/b.sh\"\n", &[]),
            ("export -n here=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nexport here=/opt\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nreadonly here+=/x\n\"$here/b.sh\"\n", &[]),
            // Builtins that evaluate their arguments still assign.
            ("here=$(dirname \"$0\")\nalias go='here=/opt'\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nbuiltin export \"here=/opt\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n$cmd \"here=/opt\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nmsg=\"here=1\"\n: $((msg))\n\"$here/b.sh\"\n", &[]),
            // A valueless `readonly` or `declare -r` makes any later
            // assignment fail, so it counts as a write.
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\nreadonly here\n\"$here/b.sh\"\n", &[]),
            ("readonly here=$(dirname \"$0\")\nreadonly here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare -r here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntypeset -rx here\n\"$here/b.sh\"\n", &[]),
            ("readonly here\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("declare -r here\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("typeset -rx here\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("f() { readonly here; }\nf\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nreadonly here\ng() { here=$(dirname \"$0\"); }\n\"$here/b.sh\"\n", &[]),
            ("export here\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", b),
        ];
        own_dir_cases(&targets, cases);
    }

    #[test]
    fn sourced_files_that_write_the_variable() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/c.sh", "echo c\n"),
            ("scripts/sub/b.sh", "echo sub\n"),
            ("scripts/lib.sh", "ping() { true; }\n"),
            (
                "scripts/sub/common.sh",
                "here=$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\n",
            ),
            // A chain that writes the variable in its last file, and one
            // that never does.
            (
                "scripts/s1.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/s2.sh\"\n",
            ),
            (
                "scripts/s2.sh",
                ". \"$(dirname \"${BASH_SOURCE[0]}\")/s3.sh\"\n",
            ),
            ("scripts/s3.sh", "here=/opt\n"),
            (
                "scripts/t1.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/t2.sh\"\n",
            ),
            (
                "scripts/t2.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/t3.sh\"\n",
            ),
            ("scripts/t3.sh", "pong() { echo \"$here\"; }\n"),
            // Two files that source each other.
            (
                "scripts/y1.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/y2.sh\"\n",
            ),
            (
                "scripts/y2.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/y1.sh\"\n",
            ),
            (
                "scripts/w1.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/w2.sh\"\n",
            ),
            (
                "scripts/w2.sh",
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/w1.sh\"\nhere=/opt\n",
            ),
            // Sources a file named by a variable.
            ("scripts/v.sh", "source \"$CONFIG\"\n"),
            // In a sourced file `$0` names the script that sourced it, so the
            // engine cannot know which `clean.sh` this runs.
            (
                "scripts/sub/z.sh",
                "source \"$(dirname \"$0\")/clean.sh\"\n",
            ),
            ("scripts/sub/clean.sh", "true\n"),
            // Files that move the shell, or redefine what computes the
            // directory.
            ("scripts/mv.sh", "cd /tmp\n"),
            ("scripts/mvf.sh", "go() { cd /tmp; }\n"),
            ("scripts/redef.sh", "dirname() { echo /opt; }\n"),
            // A file in another language, which never names the variable.
            ("scripts/settings.yaml", "name: x\n"),
        ];
        let lib: &[(&str, &str)] = &[("IMPORTS", "scripts/lib.sh"), ("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            // Text from a process substitution, then a library that sets the
            // same name to its own directory.
            (
                "here=$(dirname \"$0\")\nsource <(cat \"$(dirname \"$0\")/conf\")\n\"$here/b.sh\"\n",
                &[],
            ),
            ("here=$(dirname \"$0\")\nsource <(cat \"$cfg\")\n\"$here/b.sh\"\n", &[]),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/sub/common.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/sub/common.sh")],
            ),
            // A library that never names it.
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/lib.sh\"\n\"$here/b.sh\"\n", lib),
            ("here=$(dirname \"$0\")\n. \"$here/lib.sh\"\nrun() { \"$here/b.sh\"; }\nrun\n", lib),
            // Chains of sourced files.
            (
                "here=$(dirname \"$0\")\nsource \"$here/s1.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/s1.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/t1.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/t1.sh"), ("CALLS", "scripts/b.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/y1.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/y1.sh"), ("CALLS", "scripts/b.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/w1.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/w1.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/v.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/v.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/sub/z.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/sub/z.sh")],
            ),
            // A sourced file that moves the shell changes a relative
            // directory, not an absolute one.
            (
                "here=$(dirname \"$0\")\nsource \"$here/mv.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/mv.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/mvf.sh\"\ngo\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/mvf.sh")],
            ),
            (
                "source \"$(dirname \"$0\")/mv.sh\"\n\"$(dirname \"$0\")/b.sh\"\n",
                &[("IMPORTS", "scripts/mv.sh")],
            ),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nsource \"$here/mv.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/mv.sh"), ("CALLS", "scripts/b.sh")],
            ),
            ("source \"$(dirname \"$0\")/lib.sh\"\n\"$(dirname \"$0\")/b.sh\"\n", lib),
            // A sourced file that redefines `dirname`.
            (
                "source \"$(dirname \"$0\")/redef.sh\"\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/redef.sh")],
            ),
            // A `source` later in a loop runs before the read's next pass.
            (
                "here=$(dirname \"$0\")\nfor t in x y; do\n  \"$here/b.sh\"\n  source \"$CONFIG\"\ndone\n",
                &[],
            ),
            // A file outside the repository: the read before it keeps its
            // edge; the one after it, and a later import, do not.
            (
                "here=$(dirname \"$0\")\n\"$here/b.sh\"\n. /etc/profile\n\"$here/c.sh\"\nsource \"$here/lib.sh\"\n",
                &[("CALLS", "scripts/b.sh"), ("IMPORTS", "external:import:/etc/profile")],
            ),
            // A file that is not a shell script, or names no file.
            ("here=$(dirname \"$0\")\nsource \"$here/settings.yaml\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nsource \"$CONFIG\"\n\"$here/b.sh\"\n", &[]),
            // In a function or a branch it counts from its first possible
            // run: for every later read and every read in a function.
            ("here=$(dirname \"$0\")\nload() { source \"$CONFIG\"; }\nrun() { \"$here/b.sh\"; }\n", &[]),
            (
                "here=$(dirname \"$0\")\nif [ -f x ]; then source \"$CONFIG\"; fi\n\"$here/b.sh\"\n",
                &[],
            ),
            ("here=$(dirname \"$0\")\n\"$here/b.sh\"\nload() { source \"$CONFIG\"; }\n", &[("CALLS", "scripts/b.sh")]),
        ];
        own_dir_cases(&targets, cases);
    }

    #[test]
    fn relative_own_directory_after_cd() {
        let targets = [("scripts/b.sh", "echo b\n"), ("scripts/c.sh", "echo c\n")];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("here=$(dirname \"$0\")\ncd /tmp\n\"$here/b.sh\"\n", &[]),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\ncd /tmp\n\"$here/b.sh\"\n",
                b,
            ),
            ("cd /tmp\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            (
                "\"$(dirname \"$0\")/b.sh\"\ncd /tmp\n\"$(dirname \"$0\")/c.sh\"\n",
                b,
            ),
            (
                "here=$(dirname \"$0\")\n\"$here/b.sh\"\ncd /tmp\n\"$here/c.sh\"\n",
                b,
            ),
            ("here=$(dirname \"$0\")\npushd /tmp\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\npopd\n\"$here/b.sh\"\n", &[]),
            (
                "here=$(dirname \"$0\")\nbuiltin cd /tmp\n\"$here/b.sh\"\n",
                &[],
            ),
            // A move in a child shell counts too.
            ("here=$(dirname \"$0\")\n(cd /tmp; make)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(cd /tmp; \"$here/b.sh\")\n", &[]),
            ("here=$(dirname \"$0\")\nx=$(cd /tmp && ls)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncd /tmp | true\n\"$here/b.sh\"\n", &[]),
            // A move in a function, and a read in one, may run at any point
            // from its definition on.
            (
                "here=$(dirname \"$0\")\n\"$here/b.sh\"\ngo() { cd /tmp; }\n",
                b,
            ),
            (
                "here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\ncd /tmp\n",
                &[],
            ),
            ("run() { \"$(dirname \"$0\")/b.sh\"; }\ncd /tmp\nrun\n", &[]),
            // A move later in a loop runs before the read's next pass.
            ("here=$(dirname \"$0\")\nfor t in x y; do\n  \"$here/b.sh\"\n  cd sub\ndone\n", &[]),
            ("while read -r t; do\n  \"$(dirname \"$0\")/b.sh\"\n  pushd sub\ndone\n", &[]),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nfor t in x y; do\n  \"$here/b.sh\"\n  cd sub\ndone\n",
                b,
            ),
            // A redefined `dirname` computes something else.
            ("dirname() { echo /opt; }\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("pwd() { echo /opt; }\n\"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"\n", &[]),
        ];
        own_dir_cases(&targets, cases);
    }

    #[test]
    fn direct_and_captured_forms_pass_the_same_checks() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("sandbox/scripts/b.sh", "echo sandbox\n"),
            ("scripts/lib.sh", "ping() { true; }\n"),
            ("scripts/mv.sh", "cd /tmp\n"),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            // `eval` and a redefined `dirname` stop the direct form too.
            ("eval \"cd sandbox\"\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            (
                "eval \"dirname() { echo sandbox/scripts; }\"\n\"$(dirname \"$0\")/b.sh\"\n",
                &[],
            ),
            ("here=$(dirname \"$0\")\neval \"x=1\"\n\"$here/b.sh\"\n", &[]),
            ("dirname() { echo /opt; }\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("x=1\ncommand eval \"$x\"\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            // A sourced file the engine cannot see, or one that moves.
            ("source <(cat \"$cfg\")\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            (
                "source \"$(dirname \"$0\")/mv.sh\"\n\"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"\n",
                &[("IMPORTS", "scripts/mv.sh")],
            ),
            // A move before the form is evaluated, whatever the form.
            ("cd sandbox\n\"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"\n", &[]),
            ("cd sandbox\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            (
                "source \"$(dirname \"$0\")/mv.sh\"\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/mv.sh")],
            ),
            // A function may move from its definition on, called or not.
            ("go() { cd sandbox; }\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            ("go() { cd sandbox; }\ngo\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            // An absolute directory captured before the move keeps it.
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\ncd sandbox\n\"$here/b.sh\"\n", b),
            // The form's own `cd` is no move before it, in a loop or a function.
            ("for t in a b; do\n  \"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"\ndone\n", b),
            ("run() { \"$(cd \"$(dirname \"$0\")\" && pwd)/b.sh\"; }\nrun\n", b),
            // A command named by a variable may be `eval`; one with a `/` is a file.
            ("here=$(dirname \"$0\")\n$CC -o x\n\"$here/b.sh\"\n", &[]),
            ("\"$tool\" --version\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n\"$HOME/bin/tool\"\n\"$here/b.sh\"\n", b),
            // An element of the array the name also is.
            ("here=$(dirname \"$0\")\nhere[0]=/opt\n\"$here/b.sh\"\n", &[]),
            // Only a node that refers to the variable mentions it: a bare word
            // argument of any other command does not, and `eval` counts only
            // as a command name.
            ("root=$(cd \"$(dirname \"$0\")\" && pwd)\nchown root x\n\"$root/b.sh\"\n", b),
            (
                "root=$(cd \"$(dirname \"$0\")\" && pwd)\ndocker run --user root img\n\"$root/b.sh\"\n",
                b,
            ),
            ("here=$(dirname \"$0\")\necho eval\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nprintf \"%s\" here\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ngit config user.name here\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nfrobnicate here\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nread here\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nprintf -v here x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nwait -p here\n\"$here/b.sh\"\n", &[]),
            // Trap code runs at unknown points; code at exit runs last.
            ("trap 'cd /tmp' ERR\nfalse\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("trap 'eval \"$x\"' DEBUG\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n", &[]),
            ("trap 'dirname() { echo /opt; }' DEBUG\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("trap 'cd /tmp' EXIT\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("trap - INT\ntrap '' TERM\n\"$(dirname \"$0\")/b.sh\"\n", &[("CALLS", "scripts/b.sh")]),
            ("shopt -s lastpipe\necho | cd /tmp\n\"$(dirname \"$0\")/b.sh\"\n", &[]),
            ("shopt -s nullglob\n\"$(dirname \"$0\")/b.sh\"\n", &[("CALLS", "scripts/b.sh")]),
            ("here=$(dirname \"$0\")\nprintf \"-v\" here x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nwait \"-p$n\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nprintf -- \"-v\" here\n\"$here/b.sh\"\n", &[("CALLS", "scripts/b.sh")]),
            ("here=$(dirname \"$0\")\nreadarray -t here < x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nbuiltin unset here\n\"$here/b.sh\"\n", &[]),
            // A library sourced through the direct form leaves it alone.
            (
                "source \"$(dirname \"$0\")/lib.sh\"\n\"$(dirname \"$0\")/b.sh\"\n",
                &[("IMPORTS", "scripts/lib.sh"), ("CALLS", "scripts/b.sh")],
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    // Scripts written the way projects write them: each runs a sibling.
    #[test]
    fn realistic_scripts_keep_their_own_directory() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/lib.sh", "log() { echo \"$*\" >&2; }\n"),
            ("scripts/tool.py", "print('tool')\n"),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let lib: &[(&str, &str)] = &[("IMPORTS", "scripts/lib.sh"), ("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            // A build step that switches into the script's directory.
            (
                "#!/usr/bin/env bash\nset -euo pipefail\nROOT=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\ncd \"$ROOT\"\nif [[ ! -d build ]]; then\n  mkdir -p build\nfi\n\"$ROOT/b.sh\" --out build\n",
                b,
            ),
            // Environment checks and a version read into another variable.
            (
                "#!/bin/sh\nhere=$(dirname \"$0\")\ncommand -v git >/dev/null 2>&1 || { echo 'git missing' >&2; exit 1; }\nversion=$(git describe --tags 2>/dev/null || echo dev)\nread -r major rest <<< \"$version\"\n\"$here/b.sh\" \"$major\"\n",
                b,
            ),
            // Arguments collected into an array, then handed on.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nargs=()\nfor a in \"$@\"; do\n  case $a in\n    --fast) args+=(--jobs 8) ;;\n    *) args+=(\"$a\") ;;\n  esac\ndone\n\"$here/b.sh\" \"${args[@]}\"\n",
                b,
            ),
            // A retry loop with arithmetic on a counter.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\ntries=0\nuntil \"$here/b.sh\"; do\n  tries=$((tries + 1))\n  (( tries > 3 )) && exit 1\n  sleep 1\ndone\n",
                b,
            ),
            // A shared library, then a Python helper beside the script.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\n. \"$here/lib.sh\"\nlog starting\npython3 \"$here/tool.py\" --check\n\"$here/b.sh\"\n",
                &[
                    ("IMPORTS", "scripts/lib.sh"),
                    ("CALLS", "scripts/tool.py"),
                    ("CALLS", "scripts/b.sh"),
                ],
            ),
            // Options read with getopts into their own names.
            (
                "SCRIPT_DIR=$(dirname \"$(readlink -f \"$0\")\")\nhere=$(dirname \"$0\")\nwhile getopts \"o:v\" flag; do\n  case $flag in\n    o) out=$OPTARG ;;\n    v) verbose=1 ;;\n  esac\ndone\nsource \"$here/lib.sh\"\n\"$here/b.sh\" \"${out:-.}\"\n",
                lib,
            ),
            // A temporary directory cleaned up on exit, with work in a subshell.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nwork=$(mktemp -d)\ntrap 'rm -rf \"$work\"' EXIT\n(cd \"$work\" && tar xf archive.tar)\n\"$here/b.sh\" \"$work\"\n",
                b,
            ),
            // The step to run is computed: no file is known.
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\nstep=${1:-b}\n\"$here/$step.sh\"\n",
                &[],
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    // Arithmetic may assign every name in it: `(( ))`, `$(( ))`, `let`, a
    // subscript, the offsets of `${x:off:len}` and the operands `[[ ]]`
    // compares as numbers.
    #[test]
    fn names_in_arithmetic_are_written() {
        let targets = [("scripts/b.sh", "echo b\n")];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("here=$(dirname \"$0\")\n(( here++ ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( here-- ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( ++here ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( n = here ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n(( $name++ ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=$(( $here + 1 ))\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=${arr[here]}\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=${arr[$here]}\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\narr[here]=1\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=${y:here:2}\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nx=${y:1:here}\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n[[ here -lt 3 ]]\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\n[[ $here -gt 1 ]]\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nfor (( i = 0; i < here; i++ )); do :; done\n\"$here/b.sh\"\n", &[]),
            // Arithmetic on other names, and tests that compare text.
            ("here=$(dirname \"$0\")\n(( count++ ))\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nx=${arr[i]}\narr[i]=1\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nx=${y:1:n}\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n[[ $n -lt 3 ]]\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n[[ -d $here && $here != / ]]\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n[ \"$here\" -lt 3 ]\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nx=${here:-.}\n\"$here/b.sh\"\n", b),
        ];
        own_dir_cases(&targets, cases);
    }

    // Only a command that runs its operand may run `eval`: a lookup runs
    // nothing.
    #[test]
    fn commands_that_only_look_a_name_up() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            (
                "scripts/need.sh",
                "require() { command -v \"$1\" >/dev/null; }\n",
            ),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\nsource \"$here/need.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/need.sh"), ("CALLS", "scripts/b.sh")],
            ),
            ("here=$(dirname \"$0\")\nneed() { command -v \"$1\" >/dev/null || exit 1; }\nneed git\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ncommand -V \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ncommand -pv \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ntype \"$x\"\nhash \"$x\"\nwhich \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n[[ -x \"$x\" ]]\ntest -x \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nenv \"$HOME/bin/tool\"\nnohup \"$HOME/bin/tool\" &\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ntime make\nenv FOO=1 make\n\"$here/b.sh\"\n", b),
            // A computed command another process runs cannot change this
            // shell.
            ("here=$(dirname \"$0\")\nexec \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nenv FOO=1 \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nnohup \"$x\" &\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nsudo -u root \"$x\"\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nxargs -n 1 \"$x\" < list\n\"$here/b.sh\"\n", b),
            // Commands that run a computed operand in this shell, or move
            // through `time`; `declare -f` takes a computed word.
            ("here=$(dirname \"$0\")\ncommand \"$x\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncommand -p \"$x\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nbuiltin \"$x\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntime \"$x\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ndeclare -f \"$x\"\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntime cd /tmp\n\"$here/b.sh\"\n", &[]),
        ];
        own_dir_cases(&targets, cases);
    }

    // A function body may run at any point from its definition on, whether
    // and wherever the script calls it.
    #[test]
    fn function_bodies_run_from_their_definition_on() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/callgo.sh", "go\n"),
            ("scripts/hooks.sh", "run_hooks() { go; }\n"),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            // An absolute directory captured before the function, a function
            // defined after the read, and one that never moves.
            (
                "ROOT=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\nbuild() {\n  pushd \"$ROOT/build\" >/dev/null\n  make\n  popd >/dev/null\n}\nbuild\n\"$ROOT/b.sh\"\n",
                b,
            ),
            ("here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\ngo() { cd /tmp; }\ngo\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n\"$here/b.sh\"\ngo() { cd /tmp; }\ngo\n", b),
            ("here=$(dirname \"$0\")\nr() { r; }\nr\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\ntrap run ERR\n", b),
            (
                "here=$(cd \"$(dirname \"$0\")\" && pwd)\ngo() { cd /tmp; }\nsource \"$here/callgo.sh\"\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/callgo.sh"), ("CALLS", "scripts/b.sh")],
            ),
            // A move or a write in a function defined before the read, called
            // before it, after it, or not at all.
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\ngo\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\n\"$here/b.sh\"\ngo\n", &[]),
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\nprep() { go; }\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\n(go; make)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\n\"$here/b.sh\"\ntrap go INT\n", &[]),
            ("here=$(dirname \"$0\")\nreset() { here=/opt; }\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nr() { cd x; r; }\n\"$here/b.sh\"\nr\n", &[]),
            (
                "here=$(dirname \"$0\")\nsource \"$here/callgo.sh\"\ngo() { cd /tmp; }\n\"$here/b.sh\"\n",
                &[("IMPORTS", "scripts/callgo.sh")],
            ),
            (
                "here=$(dirname \"$0\")\nsource \"$here/hooks.sh\"\ngo() { cd /tmp; }\n\"$here/b.sh\"\nrun_hooks\n",
                &[("IMPORTS", "scripts/hooks.sh")],
            ),
            // The `source` path itself is read after the move may have run.
            (
                "here=$(dirname \"$0\")\ngo() { cd /tmp; }\nsource \"$here/callgo.sh\"\n\"$here/b.sh\"\n",
                &[],
            ),
            // `eval` anywhere, even in a function never called.
            ("here=$(dirname \"$0\")\nrun() { eval \"$1\"; }\n\"$here/b.sh\"\n", &[]),
            // A read in a function defined before its capture.
            ("run() { \"$here/b.sh\"; }\nrun\nhere=$(dirname \"$0\")\n", &[]),
            ("run() { \"$here/b.sh\"; }\nhere=$(dirname \"$0\")\nrun\n", &[]),
            ("run() { \"$here/b.sh\"; }\ntrap run ERR\nfalse\nhere=$(dirname \"$0\")\n", &[]),
        ];
        own_dir_cases(&targets, cases);
    }

    // An `alias` anywhere in a file runs text the engine does not follow:
    // no path under the script's own directory holds it.
    #[test]
    fn aliases_leave_the_own_directory_unknown() {
        let targets = [("scripts/b.sh", "echo b\n")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("here=$(dirname \"$0\")\n\"$here/b.sh\"\nalias g='cd /tmp'\n", &[]),
            ("here=$(dirname \"$0\")\nalias ll='ls -l'\nll\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\nalias g=\"cd $d\"\ng\n\"$here/b.sh\"\n", &[]),
            (
                "shopt -s expand_aliases\nalias dirname='echo /tmp; true'\nhere=$(dirname \"$0\")\n\"$here/b.sh\"\n",
                &[],
            ),
            (
                "shopt -s expand_aliases\nhere=$(dirname \"$0\")\nalias into='cd /tmp &&'\ninto true\n\"$here/b.sh\"\n",
                &[],
            ),
            // So do `bind`, `complete` and `compgen`.
            ("here=$(dirname \"$0\")\nbind -x '\"\\C-t\": cd /tmp'\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncomplete -C 'cd /tmp' x\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ncompgen -W \"$(cd /tmp)\" x\n\"$here/b.sh\"\n", &[]),
            // An alias that only lists does neither.
            ("here=$(dirname \"$0\")\nalias ll\n\"$here/b.sh\"\n", &[("CALLS", "scripts/b.sh")]),
        ];
        own_dir_cases(&targets, cases);
    }

    // Trap code is parsed and may run at any point from its `trap` on; code
    // for `EXIT` alone that is computed runs after every top-level path.
    #[test]
    fn trap_code_runs_from_its_trap_on() {
        let targets = [("scripts/b.sh", "echo b\n")];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\ncleanup() { rm -f /tmp/lock.$$; }\ntrap cleanup EXIT INT TERM\n\"$here/b.sh\"\n",
                b,
            ),
            (
                "set -eEuo pipefail\nhere=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\ntrap 'echo \"error on line $LINENO\" >&2' ERR\n\"$here/b.sh\"\n",
                b,
            ),
            ("here=$(dirname \"$0\")\ncleanup() { rm -f x; }\ntrap cleanup INT\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\ntrap 'rm -f \"$tmp\"; exit 1' INT TERM\n\"$here/b.sh\"\n", b),
            // Computed code for `EXIT` alone runs after every top-level
            // read, but may call a function that reads.
            ("here=$(dirname \"$0\")\ntrap \"rm -f $tmp; cd /tmp\" EXIT\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\ntrap \"here=$x; run\" EXIT\n", &[]),
            ("here=$(dirname \"$0\")\nrun() { \"$here/b.sh\"; }\ntrap 'here=/tmp; run' EXIT\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'cd /tmp' EXIT\n\"$here/b.sh\"\n", &[]),
            ("here=$(cd \"$(dirname \"$0\")\" && pwd)\ntrap 'cd /tmp' ERR\n\"$here/b.sh\"\n", b),
            ("here=$(dirname \"$0\")\n\"$here/b.sh\"\ntrap 'cd /tmp' ERR\n", b),
            // Code that moves, assigns, runs unknown code, or is computed
            // or does not parse.
            ("here=$(dirname \"$0\")\ntrap 'cd /tmp' ERR\n\"$here/b.sh\"\n", &[]),
            (
                "here=$(dirname \"$0\")\nfor i in 1 2; do\n  \"$here/b.sh\"\n  trap 'cd /tmp' ERR\n  false\ndone\n",
                &[],
            ),
            ("trap 'cd /tmp' INT\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ngo() { cd /tmp; }\ntrap 'go; exit 1' INT\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'here=/opt' INT\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'eval \"$x\"' TERM\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap \"rm -f $tmp\" INT\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'if' INT\n\"$here/b.sh\"\n", &[]),
            ("here=$(dirname \"$0\")\ntrap 'source \"$CONFIG\"' HUP\n\"$here/b.sh\"\n", &[]),
        ];
        own_dir_cases(&targets, cases);
    }

    // A function or alias of the command's name, anywhere in the file or a
    // file it sources, may run instead of the interpreter, `bash`, `sh`,
    // `source` or `.`.
    #[test]
    fn functions_that_replace_the_runner() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/c.sh", "ping() { true; }\n"),
            ("scripts/tool.py", "print('tool')\n"),
            ("scripts/app.js", "console.log('app')\n"),
            ("scripts/py.sh", "python3() { echo \"$1\"; }\n"),
        ];
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("python3() { echo \"$1\"; }\npython3 tool.py\n", &[]),
            ("alias python3=python3.12\npython3 tool.py\n", &[]),
            ("bash() { :; }\nbash \"$(dirname \"$0\")/b.sh\"\n", &[]),
            // Also when it is defined after the command: the file is not
            // read in order for this.
            ("bash b.sh\nbash() { :; }\n", &[]),
            ("source() { :; }\nsource c.sh\n", &[]),
            (
                "source \"$(dirname \"$0\")/py.sh\"\npython3 tool.py\n",
                &[("IMPORTS", "scripts/py.sh")],
            ),
            // Other commands keep their files.
            (
                "python3() { echo \"$1\"; }\nnode app.js\nsource c.sh\n",
                &[("CALLS", "scripts/app.js"), ("IMPORTS", "scripts/c.sh")],
            ),
            (
                "python() { :; }\npython3 tool.py\n",
                &[("CALLS", "scripts/tool.py")],
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    // A name the shell itself assigns never holds the directory.
    #[test]
    fn names_the_shell_assigns() {
        let targets = [("scripts/b.sh", "echo b\n")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                "REPLY=$(dirname \"$0\")\nread -r <<< /tmp\n\"$REPLY/b.sh\"\n",
                &[],
            ),
            (
                "REPLY=$(dirname \"$0\")\nselect x in a; do break; done\n\"$REPLY/b.sh\"\n",
                &[],
            ),
            ("REPLY=$(dirname \"$0\")\n\"$REPLY/b.sh\"\n", &[]),
            ("OPTARG=$(dirname \"$0\")\n\"$OPTARG/b.sh\"\n", &[]),
            (
                "PWD=$(cd \"$(dirname \"$0\")\" && pwd)\n\"$PWD/b.sh\"\n",
                &[],
            ),
            ("BASH_DIR=$(dirname \"$0\")\n\"$BASH_DIR/b.sh\"\n", &[]),
            ("_=$(dirname \"$0\")\n\"$_/b.sh\"\n", &[]),
            (
                "REPLY_DIR=$(dirname \"$0\")\nread -r <<< /tmp\n\"$REPLY_DIR/b.sh\"\n",
                &[("CALLS", "scripts/b.sh")],
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    // Twenty-one scripts written the way projects write them, each of which
    // a real `bash` runs to its sibling.
    #[test]
    fn twenty_one_realistic_scripts_keep_their_edge() {
        let targets = [
            ("scripts/b.sh", "echo b\n"),
            ("scripts/tool.py", "print('tool')\n"),
            (
                "scripts/lib.sh",
                "log() { echo \"[$(date +%T)] $*\" >&2; }\ndie() { log \"$*\"; exit 1; }\nrequire() { command -v \"$1\" >/dev/null || die \"missing $1\"; }\n",
            ),
        ];
        let b: &[(&str, &str)] = &[("CALLS", "scripts/b.sh")];
        let lib: &[(&str, &str)] = &[("IMPORTS", "scripts/lib.sh"), ("CALLS", "scripts/b.sh")];
        let cases: &[(&str, &[(&str, &str)])] = &[
            (
                r#"#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-/usr/local}"
usage() { echo "usage: $0 [--prefix DIR]" >&2; exit 1; }
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    -h|--help) usage ;;
    *) usage ;;
  esac
done
"$SCRIPT_DIR/b.sh" "$PREFIX"
"#,
                b,
            ),
            (
                r#"#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
require() { command -v "$1" >/dev/null 2>&1 || { echo "missing $1" >&2; exit 1; }; }
require git
require bash
"$here/b.sh" ci
"#,
                b,
            ),
            (
                r#"#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
main() {
  local mode="${1:-build}"
  "$ROOT/b.sh" "$mode"
}
main "$@"
"#,
                b,
            ),
            (
                r#"here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT INT TERM
"$here/b.sh" "$tmp"
"#,
                b,
            ),
            (
                r#"set -eEuo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
trap 'echo "failed at line $LINENO" >&2' ERR
"$here/b.sh"
"#,
                b,
            ),
            (
                r#"ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
build() {
  pushd "$ROOT" >/dev/null
  ls >/dev/null
  popd >/dev/null
}
build
"$ROOT/b.sh"
"#,
                b,
            ),
            (
                r#"here="$(cd "$(dirname "$0")" && pwd)"
source "$here/lib.sh"
require bash
log "starting"
"$here/b.sh"
"#,
                lib,
            ),
            (
                r#"#!/bin/bash
DIR=$(dirname "$0")
. "$DIR/lib.sh"
log "building"
bash "$DIR/b.sh"
"#,
                lib,
            ),
            (
                r#"here=$(cd "$(dirname "$0")" && pwd)
verbose=0
while getopts "vo:" opt; do
  case $opt in
    v) verbose=1 ;;
    o) out=$OPTARG ;;
    *) exit 2 ;;
  esac
done
shift $((OPTIND - 1))
"$here/b.sh" "${out:-.}" "$verbose"
"#,
                b,
            ),
            (
                r#"here=$(cd "$(dirname "$0")" && pwd)
attempts=0
until "$here/b.sh"; do
  (( attempts++ )) || true
  if (( attempts >= 3 )); then exit 1; fi
  sleep 0
done
"#,
                b,
            ),
            (
                r#"set -o errexit -o nounset
export SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PATH="$SCRIPT_DIR/bin:$PATH"
"$SCRIPT_DIR/b.sh"
"#,
                b,
            ),
            (
                r#"here="$(cd "$(dirname "$0")" && pwd)"
if ! command -v python3 >/dev/null; then echo "python3 required" >&2; exit 1; fi
python3 "$here/tool.py" --check
"$here/b.sh"
"#,
                &[("CALLS", "scripts/tool.py"), ("CALLS", "scripts/b.sh")],
            ),
            (
                r#"readonly HERE="$(cd "$(dirname "$0")" && pwd)"
log() { printf '%s\n' "$*" >&2; }
log "running from $HERE"
"$HERE/b.sh"
"#,
                b,
            ),
            (
                r#"set -e
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT"
for step in lint test; do
  echo "== $step"
done
"$ROOT/b.sh"
"#,
                b,
            ),
            (
                r#"here="$(cd "$(dirname "$0")" && pwd)"
trap 'kill $(jobs -p) 2>/dev/null' INT TERM
"$here/b.sh" &
wait
"#,
                b,
            ),
            (
                r#"here=$(dirname "${BASH_SOURCE[0]}")
os="$(uname -s)"
case "$os" in
  Darwin) ext=dylib ;;
  Linux) ext=so ;;
  *) ext=dll ;;
esac
"$here/b.sh" "$ext"
"#,
                b,
            ),
            (
                r#"SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
run_all() {
  local -a args=("$@")
  local i
  for (( i = 0; i < ${#args[@]}; i++ )); do
    echo "arg $i: ${args[i]}"
  done
  "$SCRIPT_DIR/b.sh" "${args[@]}"
}
run_all one two
"#,
                b,
            ),
            (
                r#"set -u
here="$(cd "$(dirname "$0")" && pwd)"
die() { echo "error: $*" >&2; exit 1; }
[[ -x "$here/b.sh" ]] || die "b.sh missing"
[[ -z "${CI:-}" ]] && echo "local run"
"$here/b.sh"
"#,
                b,
            ),
            (
                r#"here=$(cd "$(dirname "$0")" && pwd)
while IFS= read -r line; do
  echo "line: $line"
done < "$here/b.sh"
"$here/b.sh"
"#,
                b,
            ),
            (
                r#"#!/usr/bin/env bash
set -euo pipefail
readonly ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cleanup() { popd >/dev/null 2>&1 || true; }
trap cleanup EXIT
setup() { pushd "$ROOT" >/dev/null; }
main() {
  setup
  "$ROOT/b.sh" "$@"
}
main "$@"
"#,
                b,
            ),
            (
                r#"#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp)"
trap "rm -f $tmp" EXIT
"$here/b.sh" "$tmp"
"#,
                b,
            ),
        ];
        own_dir_cases(&targets, cases);
    }

    #[test]
    fn own_directory_evidence_shows_the_source_text() {
        let files = [
            (
                "scripts/a.sh",
                "SCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd)\"\nsource \"${SCRIPT_DIR}/lib.sh\"\n\"${SCRIPT_DIR}/b.sh\"\n",
            ),
            ("scripts/b.sh", "echo b\n"),
            ("scripts/lib.sh", "ping() { true; }\n"),
        ];
        let (_, edges) = fixture("Bash", true, &files);
        let shown = |to: &str| {
            let edge = edges
                .iter()
                .find(|e| e.from_id == "file:scripts/a.sh" && e.to_id == to)
                .unwrap_or_else(|| panic!("no edge to {to}: {edges:?}"));
            edge.evidence[0].detail.clone()
        };
        assert_eq!(shown("file:scripts/b.sh"), "\"${SCRIPT_DIR}/b.sh\"");
        assert_eq!(shown("file:scripts/lib.sh"), "\"${SCRIPT_DIR}/lib.sh\"");
    }

    // Resolving calls and imports only looks up each file's trusted sites:
    // the evaluator runs once per script, however many calls and sourced
    // files it has.
    #[test]
    fn own_directory_sites_are_evaluated_once_per_script() {
        let mut script = String::from("here=$(cd \"$(dirname \"$0\")\" && pwd)\n");
        let mut files = vec![];
        for i in 0..8 {
            script.push_str(&format!("source \"$here/lib{i}.sh\"\n"));
            files.push((
                format!("scripts/lib{i}.sh"),
                format!("f{i}() {{ true; }}\n"),
            ));
        }
        for i in 0..40 {
            script.push_str(&format!("f{}\n\"$here/b.sh\"\n", i % 8));
        }
        files.push(("scripts/b.sh".into(), "echo b\n".into()));
        let mut all = vec![("scripts/a.sh", script.as_str())];
        all.extend(files.iter().map(|(p, c)| (p.as_str(), c.as_str())));
        let (inv, _) = fixture("Bash", true, &all);
        let global = index(inv.files.iter().flat_map(|f| f.symbols.iter()));
        let modules = Modules::new(&inv);
        let a = &inv.files[0];
        let source = std::str::from_utf8(&a.content).unwrap();
        let mut calls = 0;
        for _ in 0..3 {
            modules.module_calls(
                a,
                &global,
                source,
                &mut |r| calls += usize::from(r.kind == "CALLS"),
                None,
            );
            let (_, specs) = super::super::imports::declarations(a, source, &modules, false);
            super::super::imports::emit_specs(a, &modules, specs, &mut |_| {});
        }
        // Each pass resolves all 40 script calls and 40 function calls.
        assert_eq!(calls, 3 * 80);
        assert_eq!(
            modules
                .shell_evaluations
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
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
    fn luau_instance_imports_follow_static_paths_only() {
        let lib = "local M = {}\nfunction M.ping() end\nreturn M";
        for full in [false, true] {
            for (caller, expr, target) in [
                ("app/main.luau", "script.Parent.Rates", "app/Rates.luau"),
                ("app/main.luau", "script.Parent.Parent.Rates", "Rates.luau"),
                (
                    "app/main.luau",
                    "script.Parent.Tax.Rates",
                    "app/Tax/Rates.luau",
                ),
                ("app/init.luau", "script.Rates", "app/Rates.luau"),
                ("app/init.luau", "script.Parent.Rates", "Rates.luau"),
                ("app/init.server.luau", "script.Rates", "app/Rates.luau"),
                ("app/init.server.luau", "script.Parent.Rates", "Rates.luau"),
                ("app/init.client.luau", "script.Rates", "app/Rates.luau"),
                ("app/init.client.luau", "script.Parent.Rates", "Rates.luau"),
                (
                    "app/init.extra.luau",
                    "script.Rates",
                    "app/init.extra/Rates.luau",
                ),
            ] {
                let source = format!("local r = require({expr})\nfunction run() r.ping() end");
                let (_, rows) = fixture(
                    "Lua",
                    full,
                    &[
                        (caller, &source),
                        ("app/init/Rates.luau", lib),
                        ("app/init.server/Rates.luau", lib),
                        ("app/init.client/Rates.luau", lib),
                        ("app/init.extra/Rates.luau", lib),
                        ("app/Tax/Rates.luau", lib),
                        ("Rates.luau", lib),
                        ("app/Rates.luau", lib),
                    ],
                );
                for (kind, expected) in [
                    ("IMPORTS", format!("file:{target}")),
                    ("CALLS", format!("local/test:Lua:{target}:function:M.ping")),
                ] {
                    let got = rows
                        .iter()
                        .filter(|e| e.kind == kind)
                        .map(|e| e.to_id.as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(got, [expected], "{caller}: {expr}: {rows:?}");
                }
            }
            let (_, rows) = fixture(
                "Lua",
                full,
                &[
                    ("main.luau", "local r = require(script.Parent.Tax.Rates)"),
                    ("Rates.luau", lib),
                ],
            );
            assert!(
                rows.iter()
                    .any(|e| e.kind == "IMPORTS" && e.to_id == "external:import:Rates"),
                "{rows:?}"
            );
            for (path, src) in [
                ("main.lua", "local r = require(script.Parent.Rates)"),
                ("main.luau", "local r = require(other.Parent.Rates)"),
                ("main.luau", "local r = require(script.Parent[key].Rates)"),
                ("main.luau", "local r = require(script.Parent.Rates, extra)"),
                ("main.luau", "local r = require(script.Parent.Rates())"),
                (
                    "main.luau",
                    "local script = {}\nlocal r = require(script.Parent.Rates)",
                ),
                (
                    "main.luau",
                    "function f(require) return require(script.Parent.Rates) end",
                ),
                (
                    "main.luau",
                    "function f(script) return require(script.Parent.Rates) end",
                ),
            ] {
                let (_, rows) = fixture("Lua", full, &[(path, src), ("Rates.luau", lib)]);
                assert!(
                    !rows.iter().any(|e| e.kind == "IMPORTS"),
                    "{path}: {src}: {rows:?}"
                );
            }
        }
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
    fn lua_require_selects_the_returned_subtable() {
        for (tail, expected) in [
            ("return M.sub", Some("M.sub.ping")),
            ("local a = M.sub; return a", Some("M.sub.ping")),
            ("return (M)['sub']", Some("M.sub.ping")),
            ("return setmetatable(M.sub, {})", Some("M.sub.ping")),
            ("return M.other, M.sub", Some("M.other.ping")),
            ("local a = M.sub; M.sub = {}; return a", Some("M.sub.ping")),
            ("local a = M.sub; a.ping = nil; return M.sub", None),
            ("return M[key]", None),
            ("return M.missing", None),
            (
                "local a = M.sub; if flag then return M.sub end; return a",
                Some("M.sub.ping"),
            ),
            ("if flag then return M.sub end; return M.other", None),
            ("local a = M; if flag then a = {} end; return a.sub", None),
        ] {
            let source = format!(
                "local M = {{ sub = {{}}, other = {{}} }}; function M.ping() end; \
                 function M.sub.ping() end; function M.other.ping() end; {tail}"
            );
            assert_lua_require("ping", &[(&source, expected)]);
        }
    }

    #[test]
    fn lua_field_alias_writes_follow_the_selected_binding() {
        for ty in ["", ": any"] {
            for (body, expected) in [
                (
                    "local h = { api = M }; h.api.ping = replace",
                    Some("replace"),
                ),
                ("local h = {}; h.api = M; h.api.ping = nil", None),
                ("local h = { api = setmetatable(M, mt) }; h.api.ping = nil", None),
                ("local setmetatable = unknown; local h = { api = setmetatable(M, mt) }; h.api.ping = nil", Some("send")),
                (
                    "local h = { box = { api = M } }; h.box['api'].ping = nil",
                    None,
                ),
                (
                    "local h = { api = M }; h.api = {}; h.api.ping = nil",
                    Some("send"),
                ),
                ("local h = { api = M }; h.api.other = nil", Some("send")),
                ("local h = { api = M }; h.api[key] = nil", None),
                ("local h = { [key] = M }; h.api.ping = nil", None),
                ("local h = {}; h[key] = M; h.api.ping = nil", None),
                (
                    "local h = {}; h[key] = M; h.api = {}; h.api.ping = nil",
                    Some("send"),
                ),
                (
                    "local h = {api = {}}; while c do h.api.ping = nil; h.api = M end",
                    None,
                ),
                (
                    "local h = {}; local a = h; if c then a = {} end; a.api = M; h.api.ping = nil",
                    None,
                ),
                (
                    "local h = {}; if c then h.api = M end; function h.api.ping() end",
                    None,
                ),
                (
                    "local h = {}; if c then h.api = M end; h.api.ping = nil",
                    None,
                ),
                (
                    "local h = { api = M }; if c then h.api = {} end; h.api.ping = nil",
                    None,
                ),
                (
                    "local h = { api = M }; h.api, h.api.ping = {}, replace",
                    Some("replace"),
                ),
            ] {
                let source = format!(
                    "local function send() end; local function replace() end; \
                     local M{ty} = {{ping = send}}; {body}; return M"
                );
                assert_lua_require("ping", &[(&source, expected)]);
            }
        }
    }

    #[test]
    fn lua_array_slots_track_table_mutations_without_exporting_indices() {
        for ty in ["", ": any"] {
            for (body, expected) in [
                ("local h = {M}; h[1].ping = nil", None),
                ("local h = {M}; local a = h[1]; a.ping = nil", None),
                ("local h = {[1] = M}; h[1].ping = nil", None),
                ("local h = {[1] = {}, M}; h[1].ping = nil", None),
                ("local h = {M, [1] = {}}; h[1].ping = nil", None),
                (
                    "local h = {M}; if flag then h[1] = {} end; h[1].ping = nil",
                    None,
                ),
                ("local h = {}; h[1] = M; h[1].ping = nil", None),
                ("local h = {{}, name = M, M}; h[2].ping = nil", None),
                ("local h = {M, {}}; h[2].ping = nil", Some("M.ping")),
                ("local h = {M}; h[1].other = nil", Some("M.ping")),
                ("local h = {M}; h['1'].ping = nil", Some("M.ping")),
                ("local h = {['1'] = M}; h[1].ping = nil", Some("M.ping")),
                ("local h = {['1'] = M}; h['1'].ping = nil", None),
                ("local h = {['x.y'] = M}; h['x.y'].ping = nil", None),
                ("local h = {[true] = M}; h[true].ping = nil", None),
                (
                    "local h = {[true] = M}; h[false].ping = nil",
                    Some("M.ping"),
                ),
                ("M[9007199254740993] = nil", Some("M.ping")),
                ("local h = {M}; h[-1].ping = nil", Some("M.ping")),
                ("local h = {[-1] = M}; h[-1].ping = nil", None),
                ("local h = {M}; h[1] = {}; h[1].ping = nil", Some("M.ping")),
                (
                    "local h = {M}; local a = h[1]; h[1] = {}; a.ping = nil",
                    None,
                ),
                ("local h = {{api = M}}; h[1].api.ping = nil", None),
                ("local h = {M}; h[k].ping = nil", None),
                ("local h = {M}; h[1], h[1].ping = {}, nil", None),
                ("if flag then local h = {M}; h[1].ping = nil end", None),
                (
                    "local h = {}; while flag do h[1].ping = nil; h = {M} end",
                    None,
                ),
                ("local h = {M}; h[0x1].ping = nil", None),
                ("local h = {M}; h[1.0].ping = nil", None),
                (
                    "local h = {M}; h[1].ping = replacement",
                    Some("replacement"),
                ),
            ] {
                let source = format!(
                    "local function replacement() end; \
                     local M{ty} = {{ping = function() end, keep = function() end}}; {body}; return M"
                );
                assert_lua_require("ping", &[(&source, expected)]);
                assert_lua_require("keep", &[(&source, Some("M.keep"))]);
            }
        }
    }

    #[test]
    fn lua_conditional_constructors_keep_possible_table_aliases() {
        for ty in ["", ": any"] {
            for (body, changed) in [
                (
                    "if flag then local h = {api = M}; h.api.ping = nil end",
                    true,
                ),
                (
                    "if flag then local h = {api = M}; h.api.other = nil end",
                    false,
                ),
                (
                    "if flag then local h = {api = {}}; h.api.ping = nil end",
                    false,
                ),
                (
                    "if flag then local h = {slot = {api = M}}; h.slot.api.ping = nil end",
                    true,
                ),
                (
                    "if flag then local h = {['api'] = M}; h[key].ping = nil end",
                    true,
                ),
                (
                    "if flag then local h = {[key] = M}; h.api.ping = nil end",
                    true,
                ),
                (
                    "if flag then local h = {[key] = {api = M}}; h.slot.api.ping = nil end",
                    true,
                ),
                (
                    "local h = {}; if flag then h[key] = {api = M} end; h.slot.api.ping = nil",
                    true,
                ),
                (
                    "local h = {}; if flag then h.slot = setmetatable({api=M}, mt) end; h.slot.api.ping = nil",
                    true,
                ),
                (
                    "if flag then local h = {slot=setmetatable({api=M}, mt)}; h.slot.api.ping = nil end",
                    true,
                ),
                (
                    "local setmetatable = unknown; if flag then local h = {slot=setmetatable({api=M}, mt)}; h.slot.api.ping = nil end",
                    false,
                ),
                (
                    "local h = {}; if flag then h = {api = M} end; h.api.ping = nil",
                    true,
                ),
                (
                    "local h = {}; if flag then h.slot = {api = M} end; h.slot.api.ping = nil",
                    true,
                ),
                (
                    "while flag do local h = {api = M}; h.api.ping = nil end",
                    true,
                ),
                (
                    "local h = {}; while flag do h.api.ping = nil; h = {api = M} end",
                    true,
                ),
                (
                    "if flag then local M = {}; local h = {api = M}; h.api.ping = nil end",
                    false,
                ),
            ] {
                let source = format!(
                    "local M{ty} = {{ping = function() end, keep = function() end}}; {body}; return M"
                );
                assert_lua_require("ping", &[(&source, (!changed).then_some("M.ping"))]);
                assert_lua_require("keep", &[(&source, Some("M.keep"))]);
            }
        }
    }

    #[test]
    fn lua_shared_table_fields_bound_expansion_and_keep_unrelated_calls() {
        for ty in ["", ": any"] {
            let mut source = format!("local M{ty} = {{}}; function M.ping() end; M.self = M; ");
            source.push_str("local h = {a = M, b = M}; M.back = h; return h");
            for member in ["a.ping", "b.ping"] {
                assert_lua_require(member, &[(&source, Some("M.ping"))]);
            }
            let mut aliases =
                format!("local M{ty} = {{}}; function M.ping() end; local h = {{}}; ");
            for i in 0..80 {
                aliases.push_str(&format!("h.slot{i} = M; "));
            }
            aliases.push_str("return h");
            assert_lua_require("slot79.ping", &[(&aliases, Some("M.ping"))]);
            let late = format!(
                "local M{ty} = {{}}; if c then return M end; function M.sub.ping() end; return M"
            );
            assert_lua_require("sub.ping", &[(&late, None)]);
            let mut graph = format!("local M{ty} = {{}}; function M.ping() end; local t = M; ");
            for _ in 0..32 {
                graph.push_str("t = {a = t, b = t}; ");
            }
            graph.push_str("return {root = t, ping = M.ping}");
            assert_lua_require("ping", &[(&graph, Some("M.ping"))]);
        }
    }

    #[test]
    fn lua_forwarded_members_copy_the_original_function() {
        for ty in ["", ": any"] {
            for (body, expected) in [
                ("return {ping = B.ping}", Some("B.ping")),
                ("local M = {}; M.ping = B.ping; return M", Some("B.ping")),
                (
                    "local M = {ping = (B)['ping']}; B.ping = nil; return M",
                    Some("B.ping"),
                ),
                (
                    "local M = {}; B.ping, M.ping = nil, B.ping; return M",
                    Some("B.ping"),
                ),
                (
                    "local M; B.ping, M = nil, {ping = B.ping}; return M",
                    Some("B.ping"),
                ),
                (
                    "local M = {child = {}}; M.child.ping = B.ping; return M.child",
                    Some("B.ping"),
                ),
                ("local f = B.ping; return {ping = f}", Some("B.ping")),
                ("return {ping = B[which]}", None),
                ("return {ping = B.other}", None),
                ("if c then B.ping = nil end; return {ping = B.ping}", None),
            ] {
                let source = format!("local B{ty} = {{}}; function B.ping() end; {body}");
                assert_lua_require("ping", &[(&source, expected)]);
            }
        }
    }

    #[test]
    fn lua_separate_table_initialization_keeps_imported_calls() {
        for decl in ["local Invoice", "local Invoice: any"] {
            let source =
                format!("{decl}\nInvoice = {{}}\nfunction Invoice.ping() end\nreturn Invoice");
            assert_lua_require("ping", &[(&source, Some("Invoice.ping"))]);
        }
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
    fn lua_unconditional_blocks_keep_table_bindings() {
        for (body, expected) in [
            ("do M = {}; function M.ping() end end", Some("M.ping")),
            (
                "do do M = {} end end; function M.ping() end",
                Some("M.ping"),
            ),
            ("do M = { ping = function() end } end", Some("M.ping")),
            (
                "do local a = {}; function a.ping() end; M = a end",
                Some("a.ping"),
            ),
            ("do M = make(); M.ping = function() end end", Some("M.ping")),
            ("do function M.ping() end end", None),
            ("do local M = {}; function M.ping() end end", None),
            (
                "if flag then do M = {}; function M.ping() end end end",
                None,
            ),
            ("while flag do M = {}; function M.ping() end end", None),
            ("do M = {}; function M.ping() end end; M.ping = nil", None),
        ] {
            let source = format!("local M; {body}; return M");
            assert_lua_require("ping", &[(&source, expected)]);
        }
        assert_lua_require(
            "ping",
            &[
                ("do function M.ping() end end; return M", Some("M.ping")),
                ("do M.ping = function() end end; return M", Some("M.ping")),
                (
                    "if flag then do function M.ping() end end end; return M",
                    None,
                ),
            ],
        );
    }

    #[test]
    fn lua_conditional_exports_require_one_declaration_on_every_path() {
        let prefix = "local M = {}; local function fast() end; local f = fast;";
        for (branches, expected) in [
            (
                "if jit then M.fast = fast else M.fast = f end",
                Some("fast"),
            ),
            (
                "local a = M; if jit then a.fast = f elseif alt then M['fast'] = fast \
                 else do M.fast = f end end",
                Some("fast"),
            ),
            (
                "if jit then if alt then M.fast = f else M.fast = fast end else M.fast = f end",
                Some("fast"),
            ),
            ("M.fast = fast; if jit then M.fast = f end", Some("fast")),
            (
                "M.fast = {}; if jit then M.fast = f else M.fast = fast end",
                Some("fast"),
            ),
            (
                "if jit then M.fast = f; return M else M.fast = fast end",
                Some("fast"),
            ),
            (
                "if jit then M.fast = f else M.fast = fast; return M end",
                Some("fast"),
            ),
            ("if jit then return M else M.fast = fast end", None),
            (
                "if jit then M.fast = f else if alt then return M end; M.fast = fast end",
                None,
            ),
            (
                "M.fast = f; local a = { slot = M }; \
                 if jit then a.slot = f else a.slot.fast = nil end",
                None,
            ),
            ("if jit then M.fast = fast end", None),
            (
                "if jit then M.fast = f; M.fast = f else M.other = fast end",
                None,
            ),
            (
                "if jit then M.fast = f elseif alt then M.other = f else M.fast = f end",
                None,
            ),
            (
                "if jit then M.fast = f else local M = {}; M.fast = f end",
                None,
            ),
            (
                "if jit then M.fast = f else M.fast = f; M[key] = nil end",
                None,
            ),
            (
                "if jit then M.fast = f else M.fast = f end; M.fast = nil",
                None,
            ),
            ("if jit then M.fast = f else M.fast = unknown() end", None),
            (
                "local function slow() end; if jit then M.fast = fast else M.fast = slow end",
                None,
            ),
            (
                "while ok do if jit then M.fast = f else M.fast = fast end end",
                None,
            ),
        ] {
            let source = format!("{prefix} {branches}; return M");
            assert_lua_require("fast", &[(&source, expected)]);
        }
        assert_lua_require(
            "fast",
            &[
                // Two declarations have distinct source identities, even on one line.
                (
                    "local M = {}; if jit then function M.fast() end else function M.fast() end end; return M",
                    None,
                ),
                ("local M = {}; if jit then function M.fast() end end; return M", None),
                (
                    "local M = {}; function M.fast() end; if jit then M.fast = M.fast end; return M",
                    Some("M.fast"),
                ),
                (
                    "local M = {}; function M.fast() end; if jit then M.fast = nil end; return M",
                    None,
                ),
                (
                    "local M: any = {}; local function run(n: number): number return n end; \
                     if jit then M.fast = run else M['fast'] = run end; return M",
                    Some("run"),
                ),
            ],
        );
    }

    #[test]
    fn lua_exports_agree_at_returns_and_on_fallthrough() {
        for ty in ["", ": any"] {
            let prefix = format!(
                "local function ping() end; local function other() end; \
                 local M{ty} = {{}}; local a = M; local f = ping;"
            );
            for (body, expected) in [
                // An exit captures the field at the return, not at the end of the file.
                ("if c then M.ping = ping; return M end; M.ping = ping", Some("ping")),
                ("if c then M.ping = ping; return M else M.ping = ping; M.count = 1 end", Some("ping")),
                ("M.ping = ping; if c then return M end; M.count = 1", Some("ping")),
                ("M.ping = ping; if c then M.ping = nil; M.ping = ping end", Some("ping")),
                ("M.ping = ping; if c then M.ping = nil; M.ping = ping else M.count = 1 end", Some("ping")),
                ("if c then a['ping'] = f; return a elseif d then M.ping = ping; return M end; \
                  do a.ping = ping end", Some("ping")),
                ("M.ping = ping; if c then a.ping = other; a.ping = f; return a end; \
                  if d then return M end; M.ping = nil; M.ping = ping", Some("ping")),
                ("M.ping = ping; if c then M[k] = nil; a.ping = f end", Some("ping")),
                ("M.ping = ping; local saved = a.ping; if c then M.ping = nil; \
                  a.ping = saved; return M end", Some("ping")),
                ("if c then do a.ping = f; return M end; a.ping = nil end; M.ping = f", Some("ping")),
                ("if c then M.ping = ping; return M else a.ping = f; return a end; \
                  M.ping = nil", Some("ping")),
                ("if c then if d then M.ping = ping; return a end; M.ping = f \
                  else M.ping = ping end", Some("ping")),
                // A terminating arm cannot change bindings on the continuing path.
                ("if c then M.ping = ping; a = {}; return M end; a.ping = f", Some("ping")),
                ("if c then a = M end; a.ping = f", Some("ping")),
                ("if c then f = ping end; M.ping = f", Some("ping")),
                ("local g; if c then g = f else g = ping end; a.ping = g", Some("ping")),
                ("if c then f = other; M.ping = ping; return M end; M.ping = f", Some("ping")),
                ("M.ping = ping; if c then a.count = 2; return a end; M.count = 3", Some("ping")),
                ("local box = { x = {} }; M.ping = f; if c then box[k] = a; return M end; \
                  box.x.ping = nil", Some("ping")),
                ("local box = {}; M.ping = f; if c then box[k] = a; return M end; \
                  if box.x then box.x.ping = nil end", Some("ping")),
                // An absent field, another declaration or a different returned
                // table on even one exit makes the target uncertain.
                ("local N = { ping = f }; M.ping = f; if c then return N end", None),
                ("if c then a = {} end; a.ping = f", None),
                ("if c then f = other end; M.ping = f", None),
                ("M.ping = f; local box = { x = {} }; if c then box[k] = a end; box.x.ping = nil", None),
                ("M.ping = f; local box = {}; box[k] = a; if c then box.x = {} end; box.x.ping = nil", None),
                ("if c then M.ping = ping; return M end; M.ping = other", None),
                ("if c then return a end; M.ping = ping", None),
                ("M.ping = ping; if c then return a end; M.ping = nil", None),
                ("M.ping = ping; if c then M.ping = nil; return a end; M.ping = ping", None),
                ("M.ping = ping; if c then M[k] = nil; return M end; a.ping = ping", None),
                ("M.ping = ping; if c then return a end; a[k] = nil", None),
                ("if c then M.ping = ping; return a elseif d then return M end; a.ping = f", None),
                ("if c then M.ping = ping; return M end; local function ping() end; M.ping = ping", None),
                ("M.ping = ping; if c then M.ping = nil; M.ping = other end", None),
            ] {
                let source = format!("{prefix} {body}; return M");
                assert_lua_require("ping", &[(&source, expected)]);
            }
            // An implicit file exit contributes no table.
            let partial = format!("{prefix} a.ping = f; if c then return M end");
            assert_lua_require("ping", &[(&partial, None)]);
            let source = format!(
                "{prefix} M.sub = {{}}; local child = M.sub; \
                 if c then child.ping = f; return a end; M.sub.ping = ping"
            );
            assert_lua_require(
                "sub.ping",
                &[
                    (
                        &format!("{source}; child.count = 1; return M"),
                        Some("ping"),
                    ),
                    (&format!("{source}; M.sub = {{}}; return M"), None),
                    (&format!("{source}; child.ping = other; return M"), None),
                ],
            );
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
