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
            "Dart" if !spec.contains(':') => relative(spec),
            "Bash" => relative(spec).or_else(|| local(&clean("", spec))),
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

    pub(in crate::edges) fn module_calls<'s>(
        &self,
        f: &File,
        global: &ByName,
        source: &'s str,
        emit: &mut dyn FnMut(Relation),
    ) -> Cow<'s, str> {
        let Some(sites) = &f.module_sites else {
            return Cow::Borrowed(source);
        };
        let mut masked = None;
        let lang = f.language.as_str();
        let mut owners = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .collect::<Vec<_>>();
        // Records on one line are ordered by name, not byte offset.
        owners.sort_by_key(|s| s.source_start_byte);
        let mut owners = owners.into_iter().peekable();
        let mut enclosing = vec![];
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
            let visible = sites.imports.iter().filter(|i| i.scope.contains(&at));
            let name = &call.name;
            let (first, rest) = name.split_once('.').unwrap_or((name, ""));
            let alias = visible.clone().rev().find(|i| i.alias == first);
            let mut selected = vec![];
            let qualified;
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
                "Perl" | "Elixir" => {
                    let expected = if let Some(i) = alias {
                        format!("{}.{rest}", i.spec)
                    } else {
                        name.to_owned()
                    };
                    qualified = true;
                    selected.extend(candidates.filter(|s| {
                        s.qualified_name == expected && !s.signature.starts_with("defp ")
                    }));
                }
                "Lua" => {
                    let Some(i) = alias else { continue };
                    qualified = true;
                    if let Some(target) = self.module_file(f, &i.spec) {
                        selected.extend(candidates.filter(|s| s.file_path == self.path(target)));
                    }
                }
                "Bash" | "Dart" => {
                    let expected = if alias.is_some() { rest } else { name };
                    if lang == "Dart" && expected.starts_with('_') {
                        continue;
                    }
                    let candidates = candidates.filter(|s| s.qualified_name == expected);
                    if alias.is_none() {
                        // A Dart default constructor and its class have the
                        // same short name. Only the class denotes construction.
                        selected.extend(candidates.clone().filter(|s| s.file_path == f.path));
                    }
                    if selected.is_empty() {
                        for import in
                            visible.filter(|i| i.alias == alias.map_or("", |i| i.alias.as_str()))
                        {
                            if let Some(target) = self.module_file(f, &import.spec) {
                                selected.extend(
                                    candidates
                                        .clone()
                                        .filter(|s| s.file_path == self.path(target)),
                                );
                            }
                        }
                    }
                    qualified = alias.is_some();
                }
                _ => continue,
            }
            selected.dedup_by_key(|s| s.id.as_str());
            if selected.is_empty() && !qualified {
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
                    if lang == "Dart"
                        && alias.is_none()
                        && directory(&to.file_path) == directory(&f.path)
                    {
                        edge.resolution = "package".into();
                        edge.reason =
                            "direct call expression resolved to same-directory symbol".into();
                    }
                }
                if to.file_path == f.path {
                    edge.confidence = 0.92;
                    edge.reason = call_forms::local_reason(lang, to).into();
                    edge.relation_scope = "file".into();
                    edge.resolution = "exact".into();
                }
                edge.to_id = to.id.clone();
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
                let mut inv = Inventory {
                    full,
                    key: "local/test".into(),
                    ..Default::default()
                };
                for (path, content) in [(caller, source), (target, definition), (decoy, other)] {
                    inv.files.push(File {
                        path: path.into(),
                        id: format!("file:{path}"),
                        language: language.into(),
                        content: content.into(),
                        ..Default::default()
                    });
                }
                crate::populate_with_options(&mut inv, 1, false);
                assert!(inv.failures.is_empty(), "{language}: {:?}", inv.failures);
                let mut edges = Vec::new();
                resolve(&inv, &mut |r| edges.push(r));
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
}
