use super::*;

fn path(s: &str, values: &Values) -> Option<String> {
    expression(s, values).filter(|s| s.starts_with('/'))
}

fn groups(src: &str, values: &Values) -> HashMap<String, String> {
    let mut groups = HashMap::<String, String>::new();
    let definitions = re!(r"\b(?:var|[A-Za-z_][A-Za-z0-9_<>,.?]*)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*\.\s*MapGroup\s*\(\s*([^,\n)]+)\s*\)").captures_iter(src).collect::<Vec<_>>();
    for _ in 0..5 {
        let mut changed = false;
        for c in &definitions {
            let Some(mut prefix) = path(&c[3], values) else {
                continue;
            };
            if let Some(parent) = groups.get(&c[2]) {
                prefix = join(parent, &prefix);
            }
            if groups.get(&c[1]) != Some(&prefix) {
                groups.insert(c[1].to_owned(), prefix);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    groups
}

pub(crate) fn direct(inv: &Inventory) -> Vec<Relation> {
    let mut rows = vec![];
    for file in inv.files.iter().filter(|f| f.language == "C#") {
        let src = String::from_utf8_lossy(&file.content);
        if !src.contains("Map") {
            continue;
        }
        let mut names = HashMap::new();
        for s in file.symbols.iter().filter(|s| !is_type(s)) {
            names.entry(s.name.as_str()).or_insert(s);
            names.entry(s.qualified_name.as_str()).or_insert(s);
            // A registration can name just the declaring type and method
            // (Handler.Get), however deeply the type is nested.
            if let Some((dot, _)) = s.qualified_name.rmatch_indices('.').nth(1) {
                names.entry(&s.qualified_name[dot + 1..]).or_insert(s);
            }
        }
        let values = constants(&src);
        let groups = groups(&src, &values);
        let registration = re!(
            r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\.\s*(?:MapGroup\s*\(\s*([^,\n)]+)\s*\)\s*\.\s*)?Map(?i:Get|Post|Put|Patch|Delete|Head|Options)\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)\b"
        );
        for c in registration.captures_iter(&src) {
            let (Some(handler), Some(mut route)) = (names.get(&c[4]), path(&c[3], &values)) else {
                continue;
            };
            if let Some(group) = c.get(2) {
                let Some(prefix) = path(group.as_str(), &values) else {
                    continue;
                };
                route = join(&prefix, &route);
            } else if let Some(prefix) = groups.get(&c[1]) {
                route = join(prefix, &route);
            }
            rows.push(Relation {
                from_id: handler.id.clone(),
                to_id: format!("external:route:{route}"),
                kind: "HANDLES_ROUTE".into(),
                confidence: 0.82,
                reason: "C# minimal API route registration resolved to local handler".into(),
                relation_scope: "external".into(),
                resolution: "exact".into(),
                target_kind: "route".into(),
                evidence: vec![Evidence::symbol(
                    "csharp_minimal_api_route",
                    handler,
                    &format!("{route} -> {}", &c[4]),
                )],
                ..Default::default()
            });
        }
    }
    ordered(rows)
}

fn attributes(src: &str, offsets: &[usize], s: &Symbol, token: Option<&str>) -> BTreeSet<String> {
    let mut routes = BTreeSet::new();
    // A shared Route supplies the template for bare verbs. A sibling
    // HTTP verb with its own template exposes a separate endpoint.
    let mut shared_route = false;
    let mut bare_verb = false;
    annotation_lines(src, offsets, s, '[', |line| {
        for c in re!(r#"\[(?i:(Route|HttpGet|HttpPost|HttpPut|HttpPatch|HttpDelete|HttpHead|HttpOptions)(?:Attribute)?)\b\s*(?:\(\s*(?:"([^"]*)"|'([^']*)'))?"#).captures_iter(line) {
            let Some(template) = c.get(2).or_else(||c.get(3)) else {
                bare_verb |= !c[1].eq_ignore_ascii_case("Route");
                continue;
            };
            shared_route |= c[1].eq_ignore_ascii_case("Route");
            let mut route = format!("/{}",template.as_str().trim().trim_matches('/'));
            if let Some(token) = token {
                route = route.replace("[controller]",token).replace("[Controller]",token).replace("[CONTROLLER]",token);
            }
            routes.insert(route);
        }
    });
    if bare_verb && !shared_route {
        routes.insert("/".into());
    }
    routes
}

pub(super) fn annotations(
    src: &str,
    s: &Symbol,
    symbols: &[Symbol],
    offsets: &[usize],
) -> Option<BTreeSet<String>> {
    if is_type(s) {
        return Some(BTreeSet::new());
    }
    if !matches!(s.kind.as_str(), "function" | "method") {
        return None;
    }
    let paths = attributes(src, offsets, s, None);
    if paths.is_empty() {
        return None;
    }
    if !s.container_id.is_empty() {
        if let Some(owner) = symbols
            .iter()
            .find(|t| t.id == s.container_id && is_type(t))
        {
            let token = owner
                .name
                .strip_suffix("Controller")
                .unwrap_or(&owner.name)
                .to_lowercase();
            let prefixes = attributes(src, offsets, owner, Some(&token));
            if !prefixes.is_empty() {
                return Some(
                    prefixes
                        .iter()
                        .flat_map(|p| paths.iter().map(move |v| join(p, v)))
                        .collect(),
                );
            }
        }
    }
    Some(paths)
}
