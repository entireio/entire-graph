//! Resolve template references within their language and target kind.
//! An ambiguous path, component, type or overload stays unresolved.
use super::*;
use crate::fallback::templates::{foreach_scopes, member_code, scan, Site};

#[path = "../lang/dotnet/razor_owners.rs"]
mod razor_owners;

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

// Hide balanced type arguments only at an invocation. Keep byte offsets
// stable for the lexical scopes and leave comparisons in the method body
// alone. Member strings and comments have already been masked.
fn invocation_code(code: String) -> String {
    if !code.contains('<') {
        return code;
    }
    let mut opens = Vec::new();
    let mut ranges = Vec::new();
    for (pos, c) in code.char_indices() {
        match c {
            '<' => opens.push(pos),
            '>' => {
                if let Some(start) = opens.pop() {
                    if code[pos + 1..].trim_start().starts_with('(') {
                        ranges.push(start..pos + 1);
                    }
                }
            }
            '_' | '.' | ',' | '?' | '[' | ']' | '@' | ':' => {}
            _ if c.is_alphanumeric() || c.is_whitespace() => {}
            _ => opens.clear(),
        }
    }
    let mut bytes = code.into_bytes();
    for range in ranges {
        bytes[range].fill(b' ');
    }
    String::from_utf8(bytes).unwrap_or_else(|error| " ".repeat(error.as_bytes().len()))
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
                    let namespaces = (file.language == "C#")
                        .then(|| modules::csharp_namespaces(&source))
                        .unwrap_or_default();
                    for s in &file.symbols {
                        if s.kind == "document"
                            && extension(&file.path).eq_ignore_ascii_case("razor")
                        {
                            index.add(format!("razor/{}", s.name), s);
                        } else if file.language == "C#" && is_type(s) {
                            index.add(format!("type/{}", s.name), s);
                            let end =
                                namespaces.partition_point(|(pos, _)| *pos <= s.source_start_byte);
                            if let Some((_, ns)) =
                                namespaces[..end].last().filter(|(_, ns)| !ns.is_empty())
                            {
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
                        let name = path.rsplit('/').next().unwrap_or_default();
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
                        if relative(path, "snippets/").is_some()
                            || relative(path, "sections/").is_some()
                        {
                            index.add(format!("liquid/{path}"), template);
                        }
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

    fn ty(&self, name: &str, namespaces: &HashSet<&str>) -> Option<&'a Symbol> {
        // Every C# type is also indexed by its short name. Only a
        // collision requires namespace disambiguation.
        let direct = *self.targets.get(&format!("type/{name}"))?;
        if direct.is_some() || name.contains('.') {
            return direct;
        }
        let mut found = None;
        for ns in namespaces {
            if let Some(candidate) = self.targets.get(&format!("type/{ns}.{name}")) {
                if found.is_some() || candidate.is_none() {
                    return None;
                }
                found = *candidate;
            }
        }
        found
    }

    pub(super) fn resolve(&self, f: &File, text: &str, full: bool, emit: &mut dyn FnMut(Relation)) {
        let Some(page) = f.symbols.first() else {
            return;
        };
        let lines: Vec<_> = text.match_indices('\n').map(|(i, _)| i).collect();
        let mut receivers = HashMap::new();
        // Directives apply to the entire page, even before the @using.
        let mut namespaces = HashSet::new();
        if full && f.language == "Razor" && text.contains("@using") {
            scan(&f.language, text, |_, site| {
                if let Site::Using(namespace) = site {
                    namespaces.insert(namespace);
                }
            });
        }
        scan(&f.language, text, |offset, site| {
            let mut kind = "CALLS";
            let mut resolution = "import_resolved";
            let (name, to) = match site {
                Site::Code(_) | Site::Using(_) => return,
                Site::PageMethod(name) => {
                    if f.language != "Razor" {
                        return;
                    }
                    let Some(Some(method)) = self.members.get(&(&page.id, name)) else {
                        return;
                    };
                    if !method
                        .signature
                        .strip_suffix("()")
                        .is_some_and(|prefix| prefix.trim_end().ends_with(name))
                    {
                        return;
                    }
                    let mut edge = resolved_call(
                        page,
                        method,
                        0.85,
                        "Razor markup invokes a method declared on this page",
                        "file",
                        "exact",
                    );
                    let line = 1 + lines.partition_point(|&i| i < offset);
                    edge.evidence
                        .push(Evidence::new("call_site", &f.path, line, line, name));
                    emit(edge);
                    return;
                }
                Site::Type(name, alias) => {
                    if !full {
                        return;
                    }
                    kind = "USES_TYPE";
                    resolution = "name_only";
                    let ty = self.ty(name, &namespaces);
                    receivers.insert(alias, ty);
                    (name, ty)
                }
                Site::Component(name) if f.language == "Razor" => {
                    resolution = "name_only";
                    (
                        name,
                        self.get(&format!(
                            "razor/{}",
                            name.rsplit('.').next().unwrap_or_default()
                        )),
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
                Site::View(name) => (
                    name,
                    self.get(&crate::fallback::templates::blade_view_key(name)),
                ),
                Site::Snippet(name) | Site::Section(name) => {
                    let folder = if matches!(site, Site::Section(_)) {
                        "sections"
                    } else {
                        "snippets"
                    };
                    let key = format!("{folder}/{name}");
                    let local = { crate::fallback::templates::liquid_theme_key(&f.path, &key) };
                    (
                        name,
                        local
                            .as_deref()
                            .and_then(|path| self.targets.get(path))
                            .or_else(|| self.targets.get(&key))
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
        let nested = razor_owners::Nested::new(f);
        for from in f.symbols.iter().filter(|s| s.kind == "method") {
            let declaring = nested.declaring(page, from);
            let Some(body) = text.get(from.source_start_byte..from.source_end_byte) else {
                continue;
            };
            // Only the body can invoke the method. Scanning its declaration
            // would create a self edge for every non-recursive member.
            let code = member_code(body);
            let mut depth = 0usize;
            let Some(start) = re!(r"[()\[\]{]|=>").find_iter(&code).find(|token| {
                match token.as_str() {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth = depth.saturating_sub(1),
                    _ => return depth == 0,
                }
                false
            }) else {
                continue;
            };
            let masked = invocation_code(code[start.end()..].to_owned());
            // An unqualified method or receiver can be shadowed by a local
            // until its block closes. An explicit this qualifier bypasses locals.
            let mut bindings =
                re!(r"[{}]|(@?\b[\w.]+)(?:<[^;{}()<>]*>)?(?:\[\])?\??\s+@?(\w+)\s*(?:=|;|,)")
                    .captures_iter(&masked)
                    // 'return Store;' uses the receiver. Only declarations
                    // can shadow an injected binding.
                    .filter(|m| {
                        !matches!(
                            m.get(1).map(|t| t.as_str()),
                            Some(
                                "return"
                                    | "throw"
                                    | "await"
                                    | "else"
                                    | "yield"
                                    | "case"
                                    | "goto"
                                    | "ref"
                                    | "out"
                                    | "in"
                                    | "as"
                                    | "new"
                            )
                        )
                    })
                    .peekable();
            let loops: Vec<_> = foreach_scopes(&masked).collect();
            // Skip the syntax walk when no local function body can start.
            // The grammar distinguishes declarations from patterns, typed
            // lambdas, guards, and LINQ clauses, even on cached pages.
            let mut functions = HashMap::<usize, Vec<&str>>::new();
            if re!(r"\)\s*(?:\{|=>|where\b)").is_match(&masked) {
                crate::syntax::razor_local_functions(body, |block, name| {
                    if let Some(offset) = block.checked_sub(start.end()) {
                        functions.entry(offset).or_default().push(name);
                    }
                });
            }
            let mut locals = functions.remove(&0).unwrap_or_default();
            let mut scopes = Vec::new();
            for call in re!(
                r"\b(?:(this)\s*\??\.\s*@?)?(?:([A-Za-z_]\w*)\s*\??\.\s*@?)?([A-Za-z_]\w*)\s*\("
            )
            .captures_iter(&masked)
            {
                let Some(call_whole) = call.get(0) else {
                    continue;
                };
                let pos = call_whole.start();
                if masked[..pos].trim_end().ends_with(['.', '?'])
                    || re!(r"\bnew\s+@?$").is_match(&masked[..pos])
                {
                    continue;
                }
                let explicit = call.get(1).is_some();
                let receiver = call.get(2).map(|m| m.as_str());
                let method = &call[3];
                let mut instance = None;
                if !explicit {
                    let name = receiver.unwrap_or(method);
                    while let Some(binding) =
                        bindings.next_if(|b| b.get(0).is_some_and(|whole| whole.start() < pos))
                    {
                        let Some(whole) = binding.get(0) else {
                            continue;
                        };
                        match &binding[0] {
                            "{" => {
                                scopes.push(locals.len());
                                if let Some(names) = functions.remove(&whole.end()) {
                                    locals.extend(names);
                                }
                            }
                            "}" => locals.truncate(scopes.pop().unwrap_or(0)),
                            _ => locals.extend(binding.get(2).map(|m| m.as_str())),
                        }
                    }
                    if locals.contains(&name) {
                        instance = receiver
                            .filter(|_| full)
                            .and_then(|name| nested.fresh(declaring, &masked[..pos], name));
                        if instance.is_none() {
                            continue;
                        }
                    }
                    if loops
                        .iter()
                        .any(|(var, range)| *var == name && range.contains(&pos))
                        || from.parameter_names.as_deref().is_some_and(|args| {
                            args.iter().any(|arg| arg.trim_start_matches('@') == name)
                        })
                    {
                        continue;
                    }
                }
                let owner = match receiver {
                    None => declaring,
                    Some(name) if full && explicit => {
                        let Some(Some(ty)) = receivers.get(name) else {
                            continue;
                        };
                        *ty
                    }
                    Some(name) if full => {
                        let Some(ty) = instance
                            .map(Some)
                            .or_else(|| receivers.get(name).copied())
                            .or_else(|| nested.lookup(declaring, name))
                            .unwrap_or_else(|| self.ty(name, &namespaces))
                        else {
                            continue;
                        };
                        ty
                    }
                    _ => continue,
                };
                let Some(Some(to)) = self.members.get(&(&owner.id, method)) else {
                    continue;
                };
                if let Some(name) = receiver {
                    let is_static = to.signature.split_whitespace().any(|word| word == "static");
                    if instance.is_some() && is_static
                        || instance.is_none() && !receivers.contains_key(name) && !is_static
                    {
                        continue;
                    }
                }
                let local = owner.file_path == page.file_path;
                let mut r = resolved_call(
                    from,
                    to,
                    0.85,
                    "Razor member invokes a method on a known type",
                    if local { "file" } else { "module" },
                    if local { "exact" } else { "type_inferred" },
                );
                r.evidence.push(Evidence::symbol("call_site", from, method));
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
    fn liquid_block_end_tags_take_priority_over_literal_openers() {
        let (inv, edges) = snapshot(&[
            (
                "templates/home.liquid",
                "Liquid",
                r#"{% raw %}{{{% endraw %}{% render 'card' %}{{ product.title }}
{%- comment -%}{{ {% render 'ghost' %} {%- endcomment -%}{% include 'panel' %}{{ title }}
{%- raw -%}{% {%- endraw -%}{% section 'hero' %}
{{ "{% render 'ghost' %}" }}"#,
            ),
            ("snippets/card.liquid", "Liquid", ""),
            ("snippets/panel.liquid", "Liquid", ""),
            ("sections/hero.liquid", "Liquid", ""),
            ("snippets/ghost.liquid", "Liquid", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 3, "{edges:?}");
        for (i, edge) in edges.iter().enumerate() {
            assert_eq!(edge.from_id, inv.files[0].symbols[0].id);
            assert_eq!(edge.to_id, inv.files[i + 1].symbols[0].id);
            assert_eq!(edge.evidence[0].start_line, i + 1);
        }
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
    fn razor_markup_text_is_not_csharp_trivia() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@if (show) { <p>See http://x.io</p> <Card /> }
@{ <div>"unmatched quote /* } <Other /> @if (show) { var x="<Ghost />"; <Nested /> }
else if (ready) { var sample = "<Ghost />"; <Branch /> }
else { var sample = "<Ghost />"; <Default /> }</div> }
<After />"#,
            ),
            ("Card.razor", "Razor", ""),
            ("Other.razor", "Razor", ""),
            ("Nested.razor", "Razor", ""),
            ("Branch.razor", "Razor", ""),
            ("Default.razor", "Razor", ""),
            ("After.razor", "Razor", ""),
            ("Ghost.razor", "Razor", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 6, "{edges:?}");
        for (edge, file) in edges.iter().zip(&inv.files[1..]) {
            assert_eq!(edge.to_id, file.symbols[0].id);
        }
    }

    #[test]
    fn razor_controls_exclude_literals_and_end_loop_bindings() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@inject Ledger Store
@if (show) { var sample = "<Ghost />"; <div>@Model.OfType<Ghost>()</div><Card /> }
else if (ready) { /* <Ghost /> */ <Real /> }
else { var text = @"<Ghost />"; }
@code {
    void Loop() { foreach (var Store in stores) { Store.Add(); } Store.Add(); }
    void Simple() { foreach (Ledger Store in stores) Store.Add(); Store.Add(); }
}"#,
            ),
            ("Card.razor", "Razor", ""),
            ("Real.razor", "Razor", ""),
            ("Ghost.razor", "Razor", ""),
            ("Ledger.cs", "C#", "class Ledger { public void Add() {} }"),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert_eq!(calls[0].to_id, inv.files[1].symbols[0].id);
        assert_eq!(calls[1].to_id, inv.files[2].symbols[0].id);
        for call in &calls[2..] {
            assert!(call.to_id.ends_with(":Ledger.Add"));
        }
    }

    #[test]
    fn razor_generic_calls_keep_receivers_and_profile_boundaries() {
        let (mut inv, full) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@inject Ledger Store
@model Ledger
@code {
    void Load<T>() {}
    void Local() => Load<int>();
    void Qualified() => this.Load<System.Collections.Generic.List<string>>();
    void Simple() => Store.Add<int>();
    void Nested() => Store.Add<Dictionary<string, List<int?[]>>>();
    void Conditional() => Store?.Add<string>();
    void Save() { this.Store.Add<int>(); }
    void Injected(Other Store) => this.Store?.Add<int>();
    void Bound() { var Model = new Other(); this.Model.Add<int>(); }
    void Chained() => Other.Store.Add<int>();
    void Missing() => this.Ledger.Static();
    void Hidden(Ledger Store) => Store.Add<int>();
    bool Compare(int Load, int a, int b) => Load < a && a > (b);
    void String() { var s = "Store.Add<int>()"; }
}"#,
            ),
            (
                "Ledger.cs",
                "C#",
                "class Ledger { public void Add<T>() {}\n public static void Static() {} }",
            ),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        for (edges, cross_file) in [(fast, false), (full, true)] {
            let calls: Vec<_> = edges
                .iter()
                .filter(|e| e.kind == "CALLS")
                .map(|e| {
                    (
                        e.from_id.rsplit('.').next().unwrap(),
                        e.to_id.rsplit(':').next().unwrap(),
                    )
                })
                .collect();
            let mut expected = vec![("Local", "Page.Load"), ("Qualified", "Page.Load")];
            if cross_file {
                expected.extend([
                    ("Simple", "Ledger.Add"),
                    ("Nested", "Ledger.Add"),
                    ("Conditional", "Ledger.Add"),
                    ("Save", "Ledger.Add"),
                    ("Injected", "Ledger.Add"),
                    ("Bound", "Ledger.Add"),
                ]);
            }
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn razor_bare_calls_respect_scoped_delegates_in_both_profiles() {
        let (mut inv, full) = snapshot(&[(
            "Page.razor",
            "Razor",
            r#"@code {
    void Load() {}
    void Run(System.Action Load) { Load(); }
    void Escaped(System.Action @Load) => Load();
    void Local() { System.Action Load = () => {}; Load(); }
    void Loop(System.Action[] actions) { foreach (var Load in actions) Load(); }
    void Explicit(System.Action Load) { this.Load(); }
    void Nested() { { var Load = () => {}; Load(); } Load(); }
    void Plain() { Load(); }
}"#,
        )]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        for edges in [full, fast] {
            let calls: Vec<_> = edges
                .iter()
                .filter(|e| e.kind == "CALLS")
                .map(|e| {
                    assert!(e.to_id.ends_with(":Page.Load"), "{e:?}");
                    e.from_id.rsplit('.').next().unwrap()
                })
                .collect();
            assert_eq!(calls, ["Explicit", "Nested", "Plain"]);
        }
    }

    #[test]
    fn razor_recursive_patterns_do_not_hide_static_receivers() {
        let (inv, edges) = snapshot(&[
            (
                "Ledger.cs",
                "C#",
                "class Ledger { public static void Add() {} }",
            ),
            (
                "Page.razor",
                "Razor",
                r#"@code {
    void Run(object value) {
        if (value is Ledger(var n) { Active: true }) { }
        Ledger.Add();
    }
}"#,
            ),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(
            edges.iter().any(|edge| edge.kind == "CALLS"
                && edge.from_id.ends_with(":Page.Run")
                && edge.to_id.ends_with("Ledger.Add")),
            "{edges:?}"
        );
    }

    #[test]
    fn razor_typed_lambda_return_types_do_not_shadow_static_receivers() {
        let (inv, edges) = snapshot(&[
            (
                "Ledger.cs",
                "C#",
                "class Ledger { public static void Add() {} }",
            ),
            (
                "Page.razor",
                "Razor",
                r#"@code {
    void Run() {
        var factory = static Ledger () => new Ledger();
        Ledger.Add();
    }
}"#,
            ),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(
            edges.iter().any(|edge| edge.kind == "CALLS"
                && edge.from_id.ends_with(":Page.Run")
                && edge.to_id.ends_with("Ledger.Add")),
            "{edges:?}"
        );
    }

    #[test]
    fn razor_query_sources_and_switch_guards_are_calls() {
        let (mut inv, full) = snapshot(&[(
            "Page.razor",
            "Razor",
            r#"@code {
    int[] Items(int a) => new int[] { a };
    bool Check(int n) => n > 0;
    void Query() {
        Items(0);
        var q = from x in Items(1) where x > 0 select x;
        Items(2);
    }
    int Guard(object value) => value switch {
        int n when Check(n) => 1,
        _ => 0
    };
}"#,
        )]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        for edges in [full, fast] {
            let calls: Vec<_> = edges
                .iter()
                .filter(|e| e.kind == "CALLS")
                .map(|e| {
                    (
                        e.from_id.rsplit('.').next().unwrap(),
                        e.to_id.rsplit('.').next().unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                calls,
                [
                    ("Query", "Items"),
                    ("Query", "Items"),
                    ("Query", "Items"),
                    ("Guard", "Check")
                ]
            );
        }
    }

    #[test]
    fn razor_local_functions_shadow_page_members_for_their_entire_block() {
        let (mut inv, full) = snapshot(&[(
            "Page.razor",
            "Razor",
            r#"@code {
    void Load() {}
    void Header() { void Load() {} }
    void Run() { void Load() {} Load(); }
    void Before() { Load(); void Load() {} }
    void Nested() { { Load(); void Load() {} Load(); } }
    void Expression() { static int Load(int x = default(int)) => x; Load(1); }
    void Generic() { Load<int>(); void Load<T>() where T : struct {} }
    void Tuple() { (int, int) Load() => (1, 2); Load(); }
    void Escaped() { void @Load() {} @Load(); }
    void Explicit() { void Load() {} this.Load(); }
    void Restored() { { void Load() {} } Load(); }
    void Sibling() { { void Load() {} } { Load(); } }
    void Constructor() { var item = new Load() {}; Load(); }
    void Plain() { /* void Load() {} */ Load(); }
    void Comment() { @* ; void Load() {} *@ ; if (true) {} Load(); }
    void Markup() { RenderFragment f = @<p> ; void Load() {} </p>; if (true) {} Load(); }
    void Real() { RenderFragment f = @<p>你好</p>; void Load() {} Load(); }
}"#,
        )]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        for edges in [full, fast] {
            let calls: Vec<_> = edges
                .iter()
                .filter(|e| e.kind == "CALLS")
                .map(|e| {
                    assert!(e.to_id.ends_with(":Page.Load"), "{e:?}");
                    e.from_id.rsplit('.').next().unwrap()
                })
                .collect();
            assert_eq!(
                calls,
                [
                    "Explicit",
                    "Restored",
                    "Sibling",
                    "Constructor",
                    "Plain",
                    "Comment",
                    "Markup"
                ]
            );
        }
    }

    #[test]
    fn razor_interpolation_keeps_following_members_and_markup() {
        let (mut inv, full) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@code {
    string Text() => $"{string.Concat("}")}";
    string Nested() => $@"{{escaped}} {string.Concat($"{string.Concat("} Load()")}")}";
    void Run() { Load(); }
    void Load() {}
}
@{ var sample = @$"{string.Concat("} <Ghost />")}"; <Card /> }
@(string.Concat($"{string.Concat(") <Ghost />")}"))
@{ var sample = $$"""raw { text {{string.Concat("""} <Ghost />""")}}"""; }
@{ var sample = $"{new[] { string.Concat('}', /* } */ @"} <Ghost />") }[0]}"; }
<Footer />"#,
            ),
            ("Card.razor", "Razor", ""),
            ("Footer.razor", "Razor", ""),
            ("Ghost.razor", "Razor", ""),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let methods: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| (s.name.as_str(), s.start_line))
            .collect();
        assert_eq!(
            methods,
            [("Text", 2), ("Nested", 3), ("Run", 4), ("Load", 5)]
        );
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        assert_eq!(fast.len(), 1, "{fast:?}");
        assert_eq!(full.len(), 3, "{full:?}");
        for file in &inv.files[1..3] {
            assert!(full.iter().any(|e| e.to_id == file.symbols[0].id));
        }
        for edges in [full, fast] {
            assert!(edges
                .iter()
                .any(|e| e.from_id.ends_with(":Page.Run") && e.to_id.ends_with(":Page.Load")));
        }
    }

    #[test]
    fn razor_shadowing_and_multiline_strings_do_not_create_calls() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@inject Ledger Store
@code {
    void Load() { }
    void Local() { var Store = new Other(); Store.Add(); }
    void Explicit() { Other Store = new Other(); Store.Add(); }
    void Nested() { { var Store = new Other(); Store.Add(); } Store.Add(); }
    void String() {
        var s = @"text ""quoted""
            Load();
            Store.Add();
        ";
    }
}"#,
            ),
            ("Ledger.cs", "C#", "class Ledger { public void Add() {} }"),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].from_id.ends_with(":Page.Nested"));
        assert!(calls[0].to_id.ends_with(":Ledger.Add"));
    }

    #[test]
    fn razor_code_block_enters_markup_without_indexing_csharp_literals() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@{ <Card /> var z = Model.OfType<Ghost>(); }
@{ <div><br><input value="ok"><img src="x"></div> var v = new List<Ghost>(); }
@{ <hr> var g = Model.OfType<Ghost>(); }
@{
    var x = "<Ghost />";
    var y = Model.OfType<Ghost>();
    /* <Ghost /> */
    if (ready) { <div><Other /></div> }
}"#,
            ),
            ("Card.razor", "Razor", ""),
            ("Other.razor", "Razor", ""),
            ("Ghost.razor", "Razor", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, file) in edges.iter().zip(&inv.files[1..]) {
            assert_eq!(edge.to_id, file.symbols[0].id);
        }
    }

    #[test]
    fn razor_markup_and_generics_preserve_real_component_and_method_calls() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@inherits Base<Card>
@implements IService<Card>
@typeparam T where T : Base<Card>
@foreach (var c in Model.OfType<Card>()) { <Real /> }
@Model.OfType<Card>()
@{ <p>Don't</p> }
@code {
    RenderFragment F => @<p>Don't</p>;
    void Load() { var close = '}'; }
}
@functions { void Run() { Load(); } }"#,
            ),
            ("Card.razor", "Razor", ""),
            ("Real.razor", "Razor", ""),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert_eq!(edges[0].to_id, inv.files[2].symbols[0].id);
        assert!(edges[1].from_id.ends_with(":Page.Run"));
        assert!(edges[1].to_id.ends_with(":Page.Load"));
    }

    #[test]
    fn razor_methods_distinguish_recursive_calls_from_headers_and_constructors() {
        let (mut inv, full) = snapshot(&[(
            "Page.razor",
            "Razor",
            r#"@code {
    int Fact(int x) => x == 0 ? 1 : x * Fact(x - 1);
    void Loop() { this.Loop(); }
    [Example(new int[] { 1 })] void Widget() {}
    void Make() { var x = new Widget(); var y = new Widget<int>(); }
    void Invoke() { Widget(); }
}"#,
        )]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv.full = false;
        let mut fast = vec![];
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        for edges in [full, fast] {
            let calls: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| {
                    (
                        r.from_id.rsplit('.').next().unwrap(),
                        r.to_id.rsplit('.').next().unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                calls,
                [("Fact", "Fact"), ("Loop", "Loop"), ("Invoke", "Widget")]
            );
        }
    }

    #[test]
    fn razor_directives_and_members_follow_unique_page_imports() {
        for (using, ty, expected) in [
            ("@using A", "Cart", Some("A.cs")),
            ("@using B\n@using B", "Cart", Some("B.cs")),
            ("@using A\n@using B", "Cart", None),
            ("@using Missing", "Cart", None),
            ("@using B", "A.Cart", Some("A.cs")),
        ] {
            let page =
                format!("@inject {ty} Store\n{using}\n@code {{ void Go() {{ Store.Save(); }} }}");
            let (inv, edges) = snapshot(&[
                (
                    "A.cs",
                    "C#",
                    "namespace A { class Cart { public void Save() {} } }",
                ),
                (
                    "B.cs",
                    "C#",
                    "namespace B { class Cart { public void Save() {} } }",
                ),
                ("Page.razor", "Razor", &page),
            ]);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            for kind in ["USES_TYPE", "CALLS"] {
                let hits: Vec<_> = edges
                    .iter()
                    .filter(|r| r.kind == kind && r.from_id.contains("Page.razor"))
                    .collect();
                assert_eq!(
                    hits.len(),
                    usize::from(expected.is_some()),
                    "{page} {kind}: {edges:?}"
                );
                if let Some(path) = expected {
                    assert!(hits[0].to_id.contains(path), "{page}: {hits:?}");
                }
            }
        }
    }

    #[test]
    fn razor_qualified_types_follow_each_namespace() {
        let (inv, edges) = snapshot(&[
            ("One.cs", "C#", "namespace A { class Item {} } namespace B { class Cart {} namespace Nested { class Store {} } }"),
            ("Page.cshtml", "Razor", "@model B.Cart\n@inject A.Item Thing\n@inject B.Nested.Store Store\n@inject B.Item Missing"),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let types: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "USES_TYPE")
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect();
        assert_eq!(
            types,
            ["Cart", "Item", "Store"],
            "{:?}",
            inv.files[0].symbols
        );
    }

    #[test]
    fn razor_qualified_types_do_not_leak_across_namespaces() {
        let (inv, edges) = snapshot(&[
            (
                "One.cs",
                "C#",
                "namespace A { class Item {} } namespace B { class Cart {} }",
            ),
            ("Page.cshtml", "Razor", "@model A.Cart"),
        ]);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn razor_comments_do_not_end_blocks_or_add_calls() {
        let (inv, edges) = snapshot(&[(
            "Home.razor",
            "Razor",
            r#"@code { @* } *@ void Load() {} }
@functions {
    @* { void Fake() {} *@
    void Run() {
        @* }
            Ignored(); *@
        var literal = "@*"; Load();
    }
    void Ignored() { }
}"#,
        )]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let methods: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| (s.name.as_str(), s.start_line))
            .collect();
        assert_eq!(methods, [("Load", 1), ("Run", 4), ("Ignored", 9)]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":Home.Run"));
        assert!(edges[0].to_id.ends_with(":Home.Load"));
    }

    #[test]
    fn blade_directives_still_execute_in_html_comments_and_scripts() {
        let (inv, edges) = snapshot(&[
            (
                "views/home.blade.php",
                "Blade",
                r#"<script>@include('scripts') const x = "<x-no />";</script>
<!-- @include('part') <x-no/> -->
<style>@@include('no') {{-- @include('no') --}} @verbatim @include('no') @endverbatim </style>
@php $s = "@include('no') <x-no />"; @endphp <x-real />"#,
            ),
            ("views/scripts.blade.php", "Blade", ""),
            ("views/part.blade.php", "Blade", ""),
            ("views/components/real.blade.php", "Blade", ""),
            ("views/components/no.blade.php", "Blade", ""),
            ("views/no.blade.php", "Blade", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 3, "{edges:?}");
        for (r, (to, line)) in edges.iter().zip([(1, 1), (2, 2), (3, 4)]) {
            assert_eq!(r.kind, "CALLS");
            assert_eq!(r.to_id, inv.files[to].symbols[0].id);
            assert_eq!(r.evidence[0].start_line, line);
        }
    }

    #[test]
    fn blade_arguments_do_not_turn_php_literals_into_views_or_components() {
        let (inv, edges) = snapshot(&[
            (
                "views/home.blade.php",
                "Blade",
                r#"@include('card', ['label' => "@include('ghost')"])
@component("panel", ['arg' => f(g(')'), /* ) */ "x \" ) @include('ghost') <x-ghost/>")])
@include($name, ['value' => "@include('ghost')"])
@if (matches(") @include('ghost')")) @endif
@php($example = "@include('ghost')")
@php $desc = "@include('ghost')"; @endphp
@include('tail')
{{ "quoted" }} {!! "echo" !!}
<?php $x = "?> @include('ghost')"; ?>
@include('more', ['text' => <<<'LABEL'
) @include('ghost')
LABEL
])
@include('final')"#,
            ),
            ("views/card.blade.php", "Blade", ""),
            ("views/panel.blade.php", "Blade", ""),
            ("views/tail.blade.php", "Blade", ""),
            ("views/more.blade.php", "Blade", ""),
            ("views/final.blade.php", "Blade", ""),
            ("views/ghost.blade.php", "Blade", ""),
            ("views/components/ghost.blade.php", "Blade", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 5, "{edges:?}");
        for (r, (to, line)) in edges.iter().zip([(1, 1), (2, 2), (3, 7), (4, 10), (5, 14)]) {
            assert_eq!(r.to_id, inv.files[to].symbols[0].id);
            assert_eq!(r.evidence[0].start_line, line);
        }
    }

    #[test]
    fn blade_php_close_tag_ends_line_comments_only() {
        let (inv, edges) = snapshot(&[
            (
                "views/home.blade.php",
                "Blade",
                r#"<?php // note ?> @include('x')
<?php # note ?> @include('y')
<?php /* ?> @include('ghost') */ ?> @include('z')"#,
            ),
            ("views/x.blade.php", "Blade", ""),
            ("views/y.blade.php", "Blade", ""),
            ("views/z.blade.php", "Blade", ""),
            ("views/ghost.blade.php", "Blade", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 3, "{edges:?}");
        for (edge, file) in edges.iter().zip(&inv.files[1..]) {
            assert_eq!(edge.to_id, file.symbols[0].id);
        }
    }

    #[test]
    fn blade_raw_regions_end_at_literal_delimiters() {
        let (inv, edges) = snapshot(&[
            (
                "views/home.blade.php",
                "Blade",
                r#"@php $d = "@endphp @include('x')"; @endphp
{{ "}} @include('y')" }} {!! "!!} <x-card />" !!}"#,
            ),
            ("views/x.blade.php", "Blade", ""),
            ("views/y.blade.php", "Blade", ""),
            ("views/components/card.blade.php", "Blade", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 3, "{edges:?}");
        for (r, file) in edges.iter().zip(&inv.files[1..]) {
            assert_eq!(r.to_id, file.symbols[0].id);
        }
    }

    #[test]
    fn blade_opening_tags_keep_directives_but_not_component_text_in_attributes() {
        let (inv, edges) = snapshot(&[
            (
                "views/home.blade.php",
                "Blade",
                r#"<input @include('attrs')>
<x-box @include('data', ['n' => f(1)]) title="<x-ghost />" class="@include('style')" />
<input @@include('ghost', ['n' => "@include('ghost')"]) {{-- @include('ghost') --}}>
<x-next /><SCRIPT>const fake = '<x-ghost />';</SCRIPT>"#,
            ),
            ("views/attrs.blade.php", "Blade", ""),
            ("views/components/box.blade.php", "Blade", ""),
            ("views/data.blade.php", "Blade", ""),
            ("views/style.blade.php", "Blade", ""),
            ("views/components/next.blade.php", "Blade", ""),
            ("views/ghost.blade.php", "Blade", ""),
            ("views/components/ghost.blade.php", "Blade", ""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 5, "{edges:?}");
        for (r, (to, line)) in edges.iter().zip([(1, 1), (2, 2), (3, 2), (4, 2), (5, 4)]) {
            assert_eq!(r.to_id, inv.files[to].symbols[0].id);
            assert_eq!(r.evidence[0].start_line, line);
        }
    }

    #[test]
    fn namespace_mentions_are_not_namespace_declarations() {
        let (inv, edges) = snapshot(&[
            (
                "App.cs",
                "C#",
                r#"/*
namespace Pretend {
*/
namespace App {
    /// The namespace of the store.
    class Cart {
        string @namespace = "namespace Fake {";
    }
    class Ledger { }
}"#,
            ),
            (
                "Page.cshtml",
                "Razor",
                "@using App\n@model App.Cart\n@inject App.Ledger Store\n",
            ),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(edges.len(), 3, "{edges:?}");
        assert_eq!(edges[0].kind, "IMPORTS");
        assert_eq!(edges[0].to_id, inv.files[0].id);
        assert!(edges[1].to_id.ends_with(":class:Cart"));
        assert!(edges[2].to_id.ends_with(":class:Ledger"));
    }

    #[test]
    fn statement_keywords_do_not_shadow_injected_receivers() {
        let (inv, edges) = snapshot(&[
            (
                "Page.razor",
                "Razor",
                r#"@inject Ledger Store
@code {
    Ledger Read(bool ready) { if (ready) return Store; Store.Add(); return Store; }
    void Check(bool ready) { if (!ready) throw Store; Store.Add(); }
    async Task Fetch() { await Store; Store.Add(); }
    IEnumerable<Ledger> All() { yield return Store; Store.Add(); }
    void Assign(bool active) { if (active) Start(); else Store = Get(); Store.Add(); }
}"#,
            ),
            ("Ledger.cs", "C#", "class Ledger { public void Add() {} }"),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let calls: Vec<_> = edges
            .iter()
            .filter(|e| e.kind == "CALLS")
            .map(|e| e.from_id.rsplit('.').next().unwrap())
            .collect();
        assert_eq!(calls, ["Read", "Check", "Fetch", "All", "Assign"]);
    }

    #[test]
    fn fast_profile_keeps_imports_and_bound_views_but_skips_inferred_calls() {
        let (mut inv, full) = snapshot(&[
            ("Page.razor","Razor","@using App\n@inject Ledger Store\n<Card />\n@code { void Load() { Save(); Store.Add(); } void Save() {} }"),
            ("Card.razor","Razor",""),
            ("Ledger.cs","C#","namespace App { class Ledger { public void Add() {} } }"),
            ("home.blade.php","Blade","@include('card')"),
            ("card.blade.php","Blade",""),
            ("home.liquid","Liquid","{% render 'card' %}"),
            ("snippets/card.liquid","Liquid",""),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(full.len(), 7, "{full:?}");
        inv.full = false;
        let mut fast = Vec::new();
        crate::edges::resolve(&inv, &mut |r| fast.push(r));
        assert_eq!(fast.len(), 4, "{fast:?}");
        assert_eq!(fast[0].kind, "IMPORTS");
        assert!(fast[1].to_id.ends_with(":Page.Save"));
        assert_eq!(fast[2].to_id, inv.files[4].symbols[0].id);
        assert_eq!(fast[3].to_id, inv.files[6].symbols[0].id);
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
