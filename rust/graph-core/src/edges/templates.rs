//! Resolve template references within their language and target kind.
//! An ambiguous path, component, type or overload stays unresolved.
use super::*;
use crate::fallback::templates::{scan, Site};

#[derive(Default)]
pub(super) struct Index<'a> {
    targets: HashMap<String, Option<&'a Symbol>>,
    members: HashMap<(&'a str, &'a str), Option<&'a Symbol>>,
}

fn relative<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    path.strip_prefix(folder).or_else(|| {
        path.rsplit_once(&format!("/{folder}"))
            .map(|(_, tail)| tail)
    })
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        let razor = inv.files.iter().any(|f| f.language == "Razor");
        let blade = inv.files.iter().any(|f| f.language == "Blade");
        for file in inv.files.iter().filter(|f| !f.skip) {
            match file.language.as_str() {
                "Razor" | "C#" if razor => {
                    let source = String::from_utf8_lossy(&file.content);
                    let namespace = (file.language == "C#")
                        .then(|| modules::csharp_namespace(&source))
                        .flatten();
                    for s in &file.symbols {
                        if s.kind == "document"
                            && extension(&file.path).eq_ignore_ascii_case("razor")
                        {
                            index.add(format!("razor/{}", s.name), s);
                        } else if file.language == "C#" && is_type(s) {
                            index.add(format!("type/{}", s.name), s);
                            if let Some(ns) = namespace {
                                index.add(format!("type/{ns}.{}", s.name), s);
                            }
                        } else if s.kind == "method" {
                            index
                                .members
                                .entry((&s.container_id, &s.name))
                                .and_modify(|old| *old = None)
                                .or_insert(Some(s));
                        }
                    }
                }
                "PHP" if blade => {
                    // Laravel checks class-based components before anonymous views.
                    if let Some(path) = relative(stem(&file.path), "View/Components/") {
                        let name = path.rsplit('/').next().unwrap();
                        if let Some(class) = file
                            .symbols
                            .iter()
                            .find(|s| s.kind == "class" && s.name == name)
                        {
                            index.add(format!("component/{}", path.to_ascii_lowercase()), class);
                        }
                    }
                }
                "Blade" => {
                    if let Some(view) = file.symbols.first() {
                        let path = stem(stem(&file.path));
                        let key = relative(path, "views/").unwrap_or(path);
                        index.add(format!("blade/{key}"), view);
                    }
                }
                "Liquid" => {
                    if let Some(template) = file.symbols.first() {
                        let path = stem(&file.path);
                        for folder in ["snippets/", "sections/"] {
                            if let Some(name) = relative(path, folder) {
                                index.add(format!("{folder}{name}"), template);
                            }
                        }
                        if !path.contains('/') {
                            index.add(format!("flat/{path}"), template);
                        }
                    }
                }
                _ => (),
            }
        }
        index
    }

    fn add(&mut self, key: String, target: &'a Symbol) {
        self.targets
            .entry(key)
            .and_modify(|old| *old = None)
            .or_insert(Some(target));
    }

    fn get(&self, key: &str) -> Option<&'a Symbol> {
        self.targets.get(key).copied().flatten()
    }

    fn ty(&self, name: &str) -> Option<&'a Symbol> {
        self.get(&format!("type/{name}"))
    }

    pub(super) fn resolve(&self, f: &File, text: &str, full: bool, emit: &mut dyn FnMut(Relation)) {
        let Some(page) = f.symbols.first() else {
            return;
        };
        let lines: Vec<_> = text.match_indices('\n').map(|(i, _)| i).collect();
        let mut receivers = HashMap::new();
        scan(&f.language, text, |offset, site| {
            let mut kind = "CALLS";
            let mut resolution = "import_resolved";
            let (name, to) = match site {
                Site::Code(_) | Site::Using(_) => return,
                Site::Type(name, alias) => {
                    if !full {
                        return;
                    }
                    kind = "USES_TYPE";
                    resolution = "name_only";
                    let ty = self.ty(name);
                    receivers.insert(alias, ty);
                    (name, ty)
                }
                Site::Component(name) if f.language == "Razor" => {
                    resolution = "name_only";
                    (
                        name,
                        self.get(&format!("razor/{}", name.rsplit('.').next().unwrap())),
                    )
                }
                Site::Component(name) => {
                    let path = name.replace('.', "/");
                    let class = path.replace('-', "").to_ascii_lowercase();
                    let to = self
                        .targets
                        .get(&format!("component/{class}"))
                        .or_else(|| self.targets.get(&format!("blade/components/{path}")));
                    (name, to.copied().flatten())
                }
                Site::View(name) => (name, self.get(&format!("blade/{}", name.replace('.', "/")))),
                Site::Snippet(name) | Site::Section(name) => {
                    let folder = if matches!(site, Site::Section(_)) {
                        "sections"
                    } else {
                        "snippets"
                    };
                    let key = format!("{folder}/{name}");
                    (
                        name,
                        self.targets
                            .get(&key)
                            .or_else(|| self.targets.get(&format!("flat/{name}")))
                            .copied()
                            .flatten(),
                    )
                }
            };
            let Some(to) = to.filter(|to| to.id != page.id) else {
                return;
            };
            if !full && resolution == "name_only" {
                return;
            }
            let mut r = resolved_call(
                page,
                to,
                if resolution == "name_only" { 0.75 } else { 0.9 },
                if kind == "USES_TYPE" {
                    "Razor directive names a local C# type"
                } else {
                    "template references a named component or view"
                },
                "module",
                resolution,
            );
            r.kind = kind.into();
            let line = 1 + lines.partition_point(|&i| i < offset);
            r.evidence.push(Evidence::new(
                "template_reference",
                &f.path,
                line,
                line,
                name,
            ));
            emit(r);
        });
        for from in f.symbols.iter().filter(|s| s.kind == "method") {
            let Some(body) = text.get(from.source_start_byte..from.source_end_byte) else {
                continue;
            };
            let masked = resolver::masked(body);
            for call in
                re!(r"\b(?:([A-Za-z_]\w*)\s*\.\s*)?([A-Za-z_]\w*)\s*\(").captures_iter(&masked)
            {
                if masked[..call.get(0).unwrap().start()]
                    .trim_end()
                    .ends_with(['.', '?'])
                {
                    continue;
                }
                let receiver = call.get(1).map(|m| m.as_str());
                let owner = match receiver {
                    None | Some("this") => page,
                    Some(name) if full => {
                        if from
                            .parameter_names
                            .as_deref()
                            .is_some_and(|args| args.iter().any(|arg| arg == name))
                        {
                            continue;
                        }
                        let Some(ty) = receivers
                            .get(name)
                            .copied()
                            .unwrap_or_else(|| self.ty(name))
                        else {
                            continue;
                        };
                        ty
                    }
                    _ => continue,
                };
                let Some(Some(to)) = self.members.get(&(&owner.id, &call[2])) else {
                    continue;
                };
                if from.id == to.id {
                    continue;
                }
                if receiver.is_some_and(|name| name != "this" && !receivers.contains_key(name))
                    && !to.signature.split_whitespace().any(|word| word == "static")
                {
                    continue;
                }
                let local = owner.id == page.id;
                let mut r = resolved_call(
                    from,
                    to,
                    0.85,
                    "Razor member invokes a method on a known type",
                    if local { "file" } else { "module" },
                    if local { "exact" } else { "type_inferred" },
                );
                r.evidence
                    .push(Evidence::symbol("call_site", from, &call[2]));
                emit(r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(files: &[(&str, &str, &str)]) -> (Inventory, Vec<Relation>) {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|&(path, language, text)| File {
                    id: format!("file:{path}"),
                    path: path.into(),
                    language: language.into(),
                    content: text.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut edges = Vec::new();
        crate::edges::resolve(&inv, &mut |r| edges.push(r));
        (inv, edges)
    }

    #[test]
    fn razor_blocks_keep_positions_and_bind_receivers() {
        let page = r#"@using App
@inject App.Ledger Store
@model App.Account
@* <False /> @inject Wrong Wrong *@
<Card Title="<False />" />
@code {
    int Total() { /* } */ return Store.Add(); }
}
@functions {
    void Load() { var s = "}"; Total(); Model.Refresh(); }
}
<script>let test = "<False />";</script>
@{ var ignored = "<False />"; }
@("<False />")
"#;
        let (inv, edges) = snapshot(&[
            ("Home.cshtml","Razor",page),
            ("Card.razor","Razor","<div>Card</div>"),
            ("False.razor","Razor",""),
            ("Ledger.cs","C#", "namespace App {\n class Ledger { public int Add() => 42; }\n class Account { public void Refresh() {} }\n}"),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        assert_eq!(
            symbols
                .iter()
                .map(|s| (s.qualified_name.as_str(), s.start_line))
                .collect::<Vec<_>>(),
            [("Home", 1), ("Home.Total", 7), ("Home.Load", 10)]
        );
        for member in &symbols[1..] {
            assert_eq!(&*member.container_id, symbols[0].id);
            assert!(page[member.source_start_byte..member.source_end_byte].contains(&member.name));
        }
        let got: Vec<_> = edges
            .iter()
            .map(|r| {
                (
                    r.kind.as_str(),
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("IMPORTS", "Home.cshtml", "Ledger.cs"),
                ("USES_TYPE", "Home", "Ledger"),
                ("USES_TYPE", "Home", "Account"),
                ("CALLS", "Home", "Card"),
                ("CALLS", "Home.Total", "Ledger.Add"),
                ("CALLS", "Home.Load", "Home.Total"),
                ("CALLS", "Home.Load", "Account.Refresh"),
            ]
        );
        assert_eq!(edges[3].evidence[0].start_line, 5);
    }

    #[test]
    fn blade_and_liquid_resolve_only_named_views() {
        let (inv, edges) = snapshot(&[
            (
                "resources/views/home.blade.php",
                "Blade",
                r#"@extends('layouts.base')
@include("parts.card", ['name' => $name])
@component('parts.panel') @endcomponent
<x-forms.input />
{{-- @include('no') --}} @@include('no')
@verbatim <x-no/> @endverbatim
@include('no' . $suffix) @include($view)
{{ "@include('no')" }}"#,
            ),
            ("resources/views/layouts/base.blade.php", "Blade", ""),
            ("resources/views/parts/card.blade.php", "Blade", ""),
            ("resources/views/parts/panel.blade.php", "Blade", ""),
            (
                "resources/views/components/forms/input.blade.php",
                "Blade",
                "",
            ),
            ("resources/views/no.blade.php", "Blade", ""),
            ("resources/views/components/no.blade.php", "Blade", ""),
            (
                "theme/templates/home.liquid",
                "Liquid",
                r#"{%- render 'card', name: product -%}
{% include "panel" %}
{% section 'card' %}
{% raw %}{% render "no" %}{% endraw %}
{% comment %}{% render 'no' %}{% endcomment %}{% render no %}"#,
            ),
            ("theme/snippets/card.liquid", "Liquid", ""),
            ("theme/snippets/panel.liquid", "Liquid", ""),
            ("theme/sections/card.liquid", "Liquid", ""),
            ("theme/snippets/no.liquid", "Liquid", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 7, "{edges:?}");
        for (r, (from, to)) in
            edges
                .iter()
                .zip([(0, 1), (0, 2), (0, 3), (0, 4), (7, 8), (7, 9), (7, 10)])
        {
            assert_eq!(r.kind, "CALLS");
            assert_eq!(r.from_id, inv.files[from].symbols[0].id);
            assert_eq!(r.to_id, inv.files[to].symbols[0].id);
            assert_eq!(r.resolution, "import_resolved");
        }
    }

    #[test]
    fn class_components_and_qualified_types_do_not_bind_unrelated_names() {
        let (inv, edges) = snapshot(&[
            ("views/home.blade.php","Blade","<x-user-card />"),
            ("app/View/Components/UserCard.php","PHP","<?php class UserCard {}"),
            ("views/components/user-card.blade.php","Blade",""),
            ("Home.razor","Razor","@model One.Cart\n@inject Missing.Cart Nope\n@code { void Save() { Model.Update(); } }"),
            ("One.cs","C#","namespace One { class Cart { public void Update() {} } }"),
            ("Two.cs","C#","namespace Two { class Cart { public void Update() {} } }"),
            ("index.liquid","Liquid",r#"{{ "{% render 'no' %}" }}"#),
            ("snippets/no.liquid","Liquid",""),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(edges.len(), 3, "{edges:?}");
        assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
        assert_eq!(edges[1].to_id, inv.files[4].symbols[0].id);
        assert_eq!(edges[2].to_id, inv.files[4].symbols[1].id);
    }

    #[test]
    fn ambiguous_targets_are_not_guessed_and_invalid_members_are_reported() {
        let (inv, edges) = snapshot(&[
            ("Home.razor", "Razor", "<Card />\n@code { void Missing( }"),
            ("a/Card.razor", "Razor", ""),
            ("b/Card.razor", "Razor", ""),
            ("home.liquid", "Liquid", "{% render 'card' %}"),
            ("a/snippets/card.liquid", "Liquid", ""),
            ("b/snippets/card.liquid", "Liquid", ""),
            ("home.blade.php", "Blade", "@include('card')"),
            ("a/views/card.blade.php", "Blade", ""),
            ("b/views/card.blade.php", "Blade", ""),
        ]);
        assert!(edges.is_empty(), "{edges:?}");
        assert_eq!(inv.failures.len(), 1);
        assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(inv.failures[0].file_path, "Home.razor");
    }
}
