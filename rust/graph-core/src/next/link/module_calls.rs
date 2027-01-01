//! Static module calls in grammars with file, package and alias references.
use super::*;
use crate::syntax::bash_scopes::Base;
use std::borrow::Cow;
#[path = "../lang/beam/module_calls.rs"]
mod beam_module_calls;
#[path = "../lang/dart/module_calls.rs"]
mod dart_module_calls;
#[path = "../lang/scripting/module_calls.rs"]
mod scripting_module_calls;
#[path = "../lang/shell/module_calls.rs"]
mod shell_module_calls;

// Component frontends can prove a local binding while the grammar's lexical
// scopes are still available. Resolve the offsets to the final published
// identifiers only here, after overload ordinals and owners are assigned.
fn component_calls(f: &File, emit: &mut dyn FnMut(Relation)) {
    let Some(calls) = f
        .facts
        .as_ref()
        .and_then(|facts| facts.component_calls.as_deref())
    else {
        return;
    };
    let mut functions = HashMap::new();
    for s in f.symbols.iter().filter(|s| {
        matches!(s.kind.as_str(), "function" | "method")
            || (f.language == "QML" && s.kind == "event")
    }) {
        functions
            .entry(s.source_start_byte)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(s));
    }
    for &(caller, callee, line) in calls {
        let (Some(Some(from)), Some(Some(to))) = (functions.get(&caller), functions.get(&callee))
        else {
            continue;
        };
        if from.id == to.id {
            continue;
        }
        let mut edge = resolved_call(
            from,
            to,
            0.92,
            call_forms::local_reason(&f.language, to),
            "file",
            "exact",
        );
        if f.language == "QML" && to.kind == "event" {
            edge.kind = "EMITS".into();
            edge.reason = "QML signal invocation in the declaring component".into();
        }
        edge.evidence
            .push(Evidence::new("call_site", &f.path, line, line, &to.name));
        emit(edge);
    }
}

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
            "Dart" if spec.starts_with("package:") => self.dart_package(f, spec),
            "EJS" => relative(spec),
            "Dart" if !spec.contains(':') => relative(spec),
            "Bash" | "Zsh" => relative(spec).or_else(|| local(&clean("", spec))),
            "Lua" => self.lua_module(f, spec),
            _ => None,
        }
    }

    pub(in crate::edges) fn module_calls<'s>(
        &self,
        f: &File,
        global: &ByName,
        source: &'s str,
        emit: &mut dyn FnMut(Relation),
        positions: Option<&scip::Sites<'_>>,
    ) -> Cow<'s, str> {
        component_calls(f, emit);
        let Some(sites) = &f.module_sites else {
            return Cow::Borrowed(source);
        };

        let shell_sources = self.shell_sources(f, sites);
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

        let library = self.dart_part_owner(f, sites);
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
                if let Some(target) = self.script_target(f, call) {
                    let mut edge = relation();
                    edge.to_id = target.id.clone();
                    edge.target_kind = "file".into();
                    edge.reason = "shell command resolved to script".into();
                    emit(edge);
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
            let perl_sub = (lang == "Perl")
                .then(|| scripting_module_calls::qualified_sub(source, call))
                .flatten();

            let mut excluded = shell_sources.unknown_at(at);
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
                name.rsplit('.').next().unwrap_or_default()
            };
            let candidates = global
                .get(member)
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| s.language == lang && !s.local);
            let field = if lang == "Dart"
                && alias.is_none()
                && !rest.contains('.')
                && !rest.is_empty()
                && first != "super"
                && !sites.dart_fields.is_empty()
                && crate::next::selected("Dart")
            {
                self.dart_field_method(f, enclosing.last().copied(), call, global)
            } else {
                None
            };
            match lang {
                "Dart" if field.is_some() => selected.extend(field),
                "Dart" if first == "super" && !rest.contains('.') && !rest.is_empty() => {
                    selected.extend(self.dart_super_method(
                        f,
                        enclosing.last().copied(),
                        candidates,
                    ));
                }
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
                        perl_sub.unwrap_or(name).to_owned()
                    };
                    selected.extend(candidates.filter(|s| s.qualified_name == expected));

                    if lang == "Elixir" {
                        excluded = self.elixir_clauses(&mut selected, call.arity);
                    }
                }
                "Lua" => {
                    let Some(i) = alias else { continue };

                    selected.extend(self.lua_export(f, i, rest, &mut lua_exports));
                    // Never fall back to an unrelated or private short name.
                    excluded = true;
                }
                "Bash" | "Zsh" | "Dart" => {
                    let expected = if alias.is_some() { rest } else { name };
                    if lang == "Dart" && expected.starts_with('_') {
                        continue;
                    }
                    if lang == "Dart" && rest.is_empty() {
                        self.dart_methods(
                            enclosing.last().copied(),
                            candidates.clone(),
                            &mut selected,
                        );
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
                        self.dart_part_declarations(f, candidates.clone(), &mut selected);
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

                    if selected.is_empty() && !excluded {
                        excluded = shell_sources.child_only(at, candidates);
                    }
                }
                _ => continue,
            }
            selected.dedup_by_key(|s| s.id.as_str());
            // An explicit Perl package constrains the call even on a miss.
            // Dynamic receivers can still use the ordinary fallback.
            if selected.len() != 1
                && perl_sub.is_none()
                && shadow.is_none()
                && (!excluded || !selected.is_empty())
            {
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
            String::from_utf8(bytes).map_or(Cow::Borrowed(source), Cow::Owned)
        })
    }
}
