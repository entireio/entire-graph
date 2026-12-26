//! Match existing resolved imports to parsed sites before deduplication.
//! Import positions are byte offsets in the original source, including when
//! a component masks surrounding markup or a second script.
use super::{js_scopes::Scan, python_scopes, ts_node_start_point, Language, Node};
use std::{collections::BTreeMap, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub reason: &'static str,
    pub line: usize,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct Sites {
    // Python statement spans or JS module literals, keyed by the import keyword.
    pub declarations: BTreeMap<usize, Range<usize>>,
    // An eager import also needs a record so it can veto a deferred site.
    pub locations: BTreeMap<usize, Option<Site>>,
}

pub(super) fn supported(lang: Language) -> bool {
    matches!(
        lang,
        Language::Python | Language::JavaScript | Language::TypeScript | Language::Php
    )
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    if !supported(lang) {
        return None;
    }
    let mut sites = Sites::default();
    let js = matches!(lang, Language::JavaScript | Language::TypeScript);
    let mut shadows = None;
    let bindings = std::cell::OnceCell::new();
    let python = || bindings.get_or_init(|| python_scopes::import_bindings(root, src));
    let mut stack = vec![(root, None)];
    while let Some((node, scope)) = stack.pop() {
        let at = node.start();
        let import = match (lang, node.ty()) {
            (
                Language::Python,
                b"import_statement" | b"import_from_statement" | b"future_import_statement",
            ) => {
                sites.declarations.insert(at, at..node.end());
                true
            }
            (Language::Python, b"call") => python().loaders.contains(&at),
            (
                Language::Php,
                b"include_expression"
                | b"include_once_expression"
                | b"require_expression"
                | b"require_once_expression",
            ) => true,
            (_, b"import_statement") if js => {
                // Include every side-effect import, even after a semicolon.
                let source = node
                    .field(b"source")
                    .or_else(|| node.child(b"import_require_clause")?.field(b"source"));
                if let Some(source) =
                    source.filter(|s| s.ty() == b"string" && s.end() > s.start() + 1)
                {
                    sites
                        .declarations
                        .insert(at, source.start() + 1..source.end() - 1);
                }
                false
            }
            (_, b"call_expression") if js => node.field(b"function").is_some_and(|callee| {
                if callee.ty() == b"import" {
                    return true;
                }
                if callee.ty() != b"identifier" || callee.text(src) != b"require" {
                    return false;
                }
                let ranges = shadows.get_or_insert_with(|| {
                    Scan::module_facts_from_tree(root, src)
                        .bindings
                        .into_iter()
                        .filter_map(|(name, span)| (name == "require").then_some(span))
                        .collect::<Vec<_>>()
                });
                !ranges.iter().any(|r| r.contains(&at))
            }),
            _ => false,
        };
        if import {
            sites.locations.insert(
                at,
                scope.map(|reason| Site {
                    reason,
                    line: unsafe { ts_node_start_point(node).row as usize + 1 },
                }),
            );
        }
        // A guard applies only to its positive suite. Python defaults run
        // outside the function. JavaScript defaults run at invocation.
        let deferred = match node.ty() {
            b"function_definition"
            | b"function"
            | b"function_declaration"
            | b"function_expression"
            | b"generator_function"
            | b"generator_function_declaration"
            | b"method_definition"
            | b"method_declaration"
            | b"anonymous_function_creation_expression"
            | b"lambda"
            | b"arrow_function" => node.field(b"body").map(|body| (body.start(), "function")),
            b"if_statement" | b"elif_clause"
                if lang == Language::Python && scope.is_none() && python().guards.contains(&at) =>
            {
                node.field(b"consequence")
                    .map(|body| (body.start(), "TYPE_CHECKING"))
            }
            _ => None,
        };
        for child in node.children() {
            let next = if lang == Language::TypeScript && child.ty() == b"type_annotation" {
                None
            } else {
                deferred
                    .filter(|(start, _)| {
                        *start == child.start() || js && child.ty() == b"formal_parameters"
                    })
                    .map(|(_, reason)| reason)
                    .or(scope)
            };
            stack.push((child, next));
        }
    }
    Some(Box::new(sites))
}

#[cfg(test)]
mod tests {
    use crate::model::File;

    #[test]
    fn import_sites_survive_cached_declaration_recovery() {
        for (path, language, source) in [
            (
                "src.py",
                "Python",
                "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from . import item\n",
            ),
            (
                "src.js",
                "JavaScript",
                "const load = () => require('./item');",
            ),
            (
                "src.ts",
                "TypeScript",
                "function load() { return import('./item').then(pick); }",
            ),
            (
                "src.vue",
                "Vue",
                "<script setup>\nconst load = () => import('./item');\n</script>",
            ),
            (
                "src.svelte",
                "Svelte",
                "<script>\nconst load = () => import('./item');\n</script>",
            ),
            (
                "src.astro",
                "Astro",
                "---\nconst load = () => import('./item');\n---\n",
            ),
            (
                "src.php",
                "PHP",
                "<?php function get() { require_once './item.php'; }",
            ),
        ] {
            let mut file = File {
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            let cold = crate::parse(&file).import_sites;
            assert_eq!(
                cold.as_ref().unwrap().locations.values().flatten().count(),
                1,
                "{path}"
            );
            crate::syntax::call_sites::restore(&mut file, true);
            assert_eq!(cold, file.import_sites, "{path}");
        }
    }
}
