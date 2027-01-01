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
                        if crate::next::selected("Liquid")
                            && (relative(path, "snippets/").is_some()
                                || relative(path, "sections/").is_some())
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
                    if f.language != "Razor" || !crate::next::selected("Razor") {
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
                    let local = if crate::next::selected("Liquid") {
                        crate::fallback::templates::liquid_theme_key(&f.path, &key)
                    } else {
                        None
                    };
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
