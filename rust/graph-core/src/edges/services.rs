//! External service endpoints and the internal calls implied by HTTP paths.
mod frontend_routes;
mod go;
use super::*;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};

pub(super) fn endpoint(
    s: &Symbol,
    kind: &str,
    target: &str,
    value: &str,
    confidence: f64,
    reason: &str,
    evidence: &str,
) -> Relation {
    Relation {
        from_id: s.id.clone(),
        to_id: format!("external:{target}:{value}"),
        kind: kind.into(),
        target_kind: target.into(),
        confidence,
        reason: reason.into(),
        relation_scope: "external".into(),
        resolution: "pattern".into(),
        evidence: vec![Evidence::symbol(evidence, s, value)],
        ..Default::default()
    }
}
fn enabled(s: &Symbol) -> bool {
    matches!(
        s.language.as_str(),
        "C#" | "Go" | "Java" | "JavaScript" | "PHP" | "Python" | "Ruby" | "TypeScript"
    )
}
fn http_client_re() -> &'static regex::Regex {
    re!(
        r#"(?i)(\bfetch\s*\(|\baxios\b|\brequests\s*\.|\bhttpx\b|\bhttp::\s*(get|post|put|patch|delete|head)\s*\(|\bhttp\.(get|post|put|patch|delete|head)\b|\.(get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\(|\bhttpclient\b|\bresttemplate\b|\bwebclient\b|\bgot\s*\(|\bky\s*\()"#
    )
}
fn http_verb_re() -> &'static regex::Regex {
    re!(
        r#"(?i)\b(?:http\.|http::\s*|requests\.|httpx\.|axios\.)?(get|post|put|patch|delete|head)(?:fromjson|asjson)?(?:async)?(?:<[^>]+>)?\s*\("#
    )
}
fn url_literal_re() -> &'static regex::Regex {
    re!(r#"["'](https?://[^"'\s]+|/[A-Za-z0-9_\-/{}\[\]:.]*)["']"#)
}
fn http_call_arg_re() -> &'static regex::Regex {
    re!(
        r#"(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*([^,\n)]+)"#
    )
}
fn http_call_array_join_arg_re() -> &'static regex::Regex {
    re!(
        r#"(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*(\[[^\]\n]*\]\s*\.\s*join\s*\([^\)\n]*\))"#
    )
}
fn http_call_path_join_arg_re() -> &'static regex::Regex {
    re!(
        r#"(?i)(?:\b(?:fetch|got|ky)\s*\(|\b(?:axios|requests|httpx|http)\s*\.\s*(?:get|post|put|patch|delete|head)\s*\(|\bhttp::\s*(?:get|post|put|patch|delete|head)\s*\(|\.\s*(?:get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\()\s*(path(?:\.posix)?\.join\s*\([^\)\n]*\))"#
    )
}
fn listen_call_re() -> &'static regex::Regex {
    re!(r#"(?i)\.\s*\$?(?:on|once|subscribe|addeventlistener|addlistener)\s*\(\s*["']([^"']+)["']"#)
}
fn emit_call_re() -> &'static regex::Regex {
    re!(r#"(?i)\.\s*\$?(?:emit|publish|dispatch|broadcast)\s*\(\s*["']([^"']+)["']"#)
}
fn trpc_procedure_re() -> &'static regex::Regex {
    re!(
        r#"(?m)([A-Za-z_$][\w$]*)\s*:\s*(?:publicProcedure|protectedProcedure|procedure)\s*\.\s*(query|mutation|subscription)\s*\("#
    )
}
fn graphql_operation_selection_re() -> &'static regex::Regex {
    re!(
        r#"(?is)\b(query|mutation|subscription)\b\s*(?:[A-Za-z_][A-Za-z0-9_]*)?\s*(?:\((?:[^{}]|\{[^{}]*\})*\))?\s*(?:@[A-Za-z_][A-Za-z0-9_]*(?:\([^{}]*\))?\s*)*\{"#
    )
}
pub(super) fn boundaries(s: &Symbol, block: &str, emit: &mut dyn FnMut(Relation)) {
    if s.language == "Protocol Buffers" && s.kind == "rpc" {
        emit(endpoint(
            s,
            "HANDLES_GRPC",
            "grpc",
            &s.qualified_name.replace('.', "/"),
            0.95,
            "protobuf rpc declaration defines a gRPC method",
            "grpc_rpc",
        ));
    }
    if !enabled(s) && !matches!(s.language.as_str(), "GraphQL" | "Protocol Buffers") {
        return;
    }
    if matches!(s.kind.as_str(), "graphql_schema_field" | "graphql_resolver") {
        let parts: Vec<_> = s.signature.split_whitespace().collect();
        if let ["GraphQL", _, root, field, ..] = parts.as_slice() {
            let root = root.to_ascii_lowercase();
            if matches!(root.as_str(), "query" | "mutation" | "subscription") {
                let (score, reason) = if s.kind == "graphql_resolver" {
                    (0.85, "GraphQL resolver root field detected in resolver map")
                } else {
                    (0.9, "GraphQL schema root field detected in schema document")
                };
                emit(endpoint(
                    s,
                    "HANDLES_GRAPHQL",
                    "graphql",
                    &format!("{root} {field}"),
                    score,
                    reason,
                    &s.kind,
                ));
            }
        }
    }
    if s.language == "Go" {
        go::requests(s, block, emit);
    }
    if matches!(
        s.language.as_str(),
        "JavaScript" | "TypeScript" | "Python" | "GraphQL"
    ) && block.contains('{')
        && (s.language == "GraphQL"
            || re!(r"(?i)query|mutation|subscription|gql|graphql").is_match(block))
    {
        if s.language == "GraphQL" {
            operations(s, block, true, emit)
        } else {
            let literals = re!(
                r###"(?s)""".*?"""|'''.*?'''|`(?:\\.|[^`\\])*`|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'"###
            );
            for m in literals.find_iter(block) {
                let value = m.as_str();
                let delimiter = if value.starts_with("\"\"\"") || value.starts_with("'''") {
                    3
                } else {
                    1
                };
                let tag = block[..m.start()]
                    .trim_end_matches([' ', '\t', '\r', '\n'])
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$'))
                    .next()
                    .unwrap_or_default();
                let tagged = value.starts_with('`')
                    && (tag.eq_ignore_ascii_case("gql") || tag.eq_ignore_ascii_case("graphql"));
                operations(s, &value[delimiter..value.len() - delimiter], tagged, emit);
            }
        }
    }
    if block.contains("rocedure") {
        for c in trpc_procedure_re().captures_iter(block) {
            emit(endpoint(
                s,
                "HANDLES_TRPC",
                "trpc",
                &format!("{} {}", &c[2], &c[1]),
                0.8,
                "tRPC procedure declaration detected in symbol body",
                "trpc_procedure",
            ));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ruby_outbound_literal_does_not_call_its_own_container() {
        let mut inv = Inventory::default();
        let client = Symbol {
            id: "client".into(),
            language: "Ruby".into(),
            container_id: "parent".into(),
            ..Default::default()
        };
        let parent = Symbol {
            id: "parent".into(),
            language: "Ruby".into(),
            ..Default::default()
        };
        let other = Symbol {
            id: "other".into(),
            language: "Ruby".into(),
            ..Default::default()
        };
        inv.files.push(File {
            language: "Ruby".into(),
            symbols: vec![client.clone(), parent.clone(), other.clone()],
            ..Default::default()
        });
        for explicit in [false, true] {
            let mut bridges = Bridges::default();
            http(&client, "GET", "/jobs", &mut |edge| bridges.observe(&edge));
            for symbol in [&client, &parent, &other] {
                bridges.observe(&endpoint(
                    symbol,
                    "HANDLES_ROUTE",
                    "route",
                    "/jobs",
                    0.7,
                    "route",
                    "route_literal",
                ));
            }
            if explicit {
                bridges.observe(&endpoint(
                    &parent,
                    "HANDLES_ROUTE",
                    "route",
                    "/jobs",
                    0.9,
                    "registration",
                    "route_registration",
                ));
            }
            let mut targets = vec![];
            bridges.finish(&inv, &mut |r| targets.push(r.to_id));
            assert!(targets.iter().any(|id| id == "other"));
            assert_eq!(targets.iter().any(|id| id == "parent"), explicit);
        }
    }

    #[test]
    fn graphql_respects_host_language_and_template_tag() {
        let mut rows = vec![];
        for language in ["Go", "TypeScript"] {
            let symbol = Symbol {
                language: language.into(),
                ..Default::default()
            };
            boundaries(
                &symbol,
                "const x = GQL \n `{ viewer { id } }`; const doc = `query Hello { user }`",
                &mut |r| rows.push(r),
            );
            if language == "Go" {
                assert!(rows.is_empty());
            }
        }
        assert_eq!(rows.len(), 3);
        assert!(rows[0].to_id.ends_with("query viewer"));
    }
}
pub(crate) fn http(s: &Symbol, method: &str, value: &str, emit: &mut dyn FnMut(Relation)) {
    if value.is_empty() {
        return;
    }
    let (path, score) = if let Some((_, rest)) = value.split_once("://") {
        (rest.find('/').map_or("/", |i| &rest[i..]), 0.6)
    } else {
        (value, 0.7)
    };
    let path = routes::normalize(path);
    let mut r = endpoint(
        s,
        "HTTP_CALLS",
        "route",
        &path,
        score,
        &format!("outbound HTTP client call to {method} {path}"),
        "http_call_site",
    );
    r.evidence[0].detail = format!("{method} {path}");
    emit(r)
}

pub(super) fn scan(
    s: &Symbol,
    block: &str,
    source: &str,
    offsets: &[usize],
    constants: &OnceCell<routes::Values>,
    vuex: bool,
    emit: &mut dyn FnMut(Relation),
) {
    if !enabled(s) {
        return;
    }
    if !is_type(s) && s.language != "Ruby" {
        for line in block
            .split('\n')
            .filter(|l| l.contains(['(', '\'', '"']) && http_client_re().is_match(l))
        {
            let method = http_verb_re()
                .captures(line)
                .map_or_else(|| "GET".into(), |c| c[1].to_ascii_uppercase());
            let mut add = |value: &str| http(s, &method, value, emit);
            for pattern in [
                http_call_array_join_arg_re(),
                http_call_path_join_arg_re(),
                http_call_arg_re(),
            ] {
                for c in pattern.captures_iter(line) {
                    let arg = c[1].trim();
                    if ['\'', '"']
                        .iter()
                        .any(|q| arg.starts_with(*q) && arg.ends_with(*q))
                    {
                        add(arg.trim_matches(['\'', '"']))
                    } else if let Some(path) =
                        routes::expression(arg, constants.get_or_init(|| routes::constants(source)))
                    {
                        if path.starts_with('/') {
                            add(&path)
                        }
                    }
                }
            }
            for c in url_literal_re().captures_iter(line) {
                add(&c[1])
            }
        }
    }
    if !vuex {
        for (kind, pattern) in [("EMITS", emit_call_re()), ("LISTENS_ON", listen_call_re())] {
            for c in pattern.captures_iter(block) {
                let mut r = endpoint(
                    s,
                    kind,
                    "channel",
                    &c[1],
                    0.6,
                    "event/channel name detected by emit/listen pattern",
                    "channel_call_site",
                );
                r.warning_codes.push("WEAK_PATTERN".into());
                emit(r)
            }
        }
    }
    if js(&s.language) && !is_type(s) {
        for channel in message_channels(source, offsets, s.start_line) {
            emit(endpoint(
                s,
                "LISTENS_ON",
                "channel",
                channel,
                0.7,
                "NestJS @MessagePattern/@EventPattern handler",
                "message_pattern_decorator",
            ));
        }
    }
}

fn message_channels<'a>(
    source: &'a str,
    offsets: &[usize],
    line: usize,
) -> std::collections::BTreeSet<&'a str> {
    const WINDOW: usize = 8;
    let first = line.saturating_sub(WINDOW + 1);
    let i = line.saturating_sub(1) - first;
    let mut channels = std::collections::BTreeSet::new();
    let Some(&start) = offsets.get(first) else {
        return channels;
    };
    let end = offsets
        .get(first + i + 1 + WINDOW)
        .copied()
        .unwrap_or(source.len());
    let window = &source[start..end];
    if !window.contains('@') {
        return channels;
    }
    let lines: Vec<_> = window.split('\n').map(str::trim).collect();
    if i >= lines.len() {
        return channels;
    }
    let mut scan = |lines: &mut dyn Iterator<Item = &'a str>| {
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if !line.starts_with('@') {
                break;
            }
            let Some(m) = re!(
                r"(?i)@(?:[A-Za-z_$][A-Za-z0-9_$]*\.)?(?:MessagePattern|EventPattern)\s*\((.*)\)"
            )
            .captures(line) else {
                continue;
            };
            let arg = m.get(1).unwrap().as_str().trim();
            if let Some(c) =
                re!(r#"(?i)(?:^|\bcmd\s*:\s*)(?:"([^"]*)"|'([^']*)'|`([^`]*)`)"#).captures(arg)
            {
                if let Some(value) = c.iter().skip(1).flatten().find(|m| !m.is_empty()) {
                    channels.insert(value.as_str());
                }
            }
        }
    };
    if lines[i].starts_with('@') {
        scan(&mut lines[i..].iter().copied());
    }
    scan(&mut lines[..i].iter().rev().copied());
    channels
}

#[derive(Default)]
pub(crate) struct Bridges {
    calls: BTreeMap<String, BTreeMap<String, f64>>,
    // True only for inferred route literals, never for a registered route.
    handlers: HashMap<String, BTreeMap<String, bool>>,
}
impl Bridges {
    pub(crate) fn observe(&mut self, r: &Relation) {
        let Some(route) = r.to_id.strip_prefix("external:route:") else {
            return;
        };
        if r.kind == "HTTP_CALLS" {
            self.calls
                .entry(route.into())
                .or_default()
                .insert(r.from_id.clone(), r.confidence);
        } else if r.kind == "HANDLES_ROUTE"
            && !r
                .warning_codes
                .iter()
                .any(|c| c == "ROUTE_PREFIX_UNRESOLVED")
        {
            let literal =
                !r.evidence.is_empty() && r.evidence.iter().all(|e| e.kind == "route_literal");
            self.handlers
                .entry(route.into())
                .or_default()
                .entry(r.from_id.clone())
                .and_modify(|only_literals| *only_literals &= literal)
                .or_insert(literal);
        }
    }
    pub(crate) fn finish(mut self, inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
        // File-based routes can be declarations without a registration edge.
        for route in inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .filter(|s| s.kind == "route")
        {
            self.handlers
                .entry(route.name.clone())
                .or_default()
                .insert(route.id.clone(), false);
        }
        let frontend = frontend_routes::resolve(
            inv,
            self.handlers
                .iter()
                .flat_map(|(path, ids)| ids.keys().map(move |id| (path.as_str(), id.as_str()))),
        );
        let mut paths: HashMap<_, _> = self
            .handlers
            .values()
            .flat_map(|m| m.keys())
            .map(|id| (id.as_str(), ""))
            .collect();
        paths.extend(frontend.edges.iter().map(|(_, id, _)| (id.as_str(), "")));
        let mut roots = HashMap::new();
        for f in &inv.files {
            if f.language != "GraphQL" {
                continue;
            }
            let text = String::from_utf8_lossy(&f.content);
            for schema in re!(r"(?s)\bschema\s*\{([^}]*)\}").captures_iter(&text) {
                for m in re!(r"(query|mutation|subscription)\s*:\s*([A-Za-z_]\w*)")
                    .captures_iter(&schema[1])
                {
                    roots.insert(m[2].to_lowercase(), m[1].to_owned());
                }
            }
        }
        let mut schema = BTreeMap::<String, BTreeMap<&str, &Symbol>>::new();
        let mut resolvers = HashMap::<String, BTreeMap<&str, &Symbol>>::new();
        let mut ruby_parents = HashMap::new();
        for symbol in inv.files.iter().flat_map(|f| &f.symbols) {
            if let Some(path) = paths.get_mut(symbol.id.as_str()) {
                if symbol.language == "Ruby" && !symbol.container_id.is_empty() {
                    ruby_parents.insert(symbol.id.as_str(), symbol.container_id.as_str());
                }
                *path = &symbol.file_path
            }
            if matches!(
                symbol.kind.as_str(),
                "graphql_schema_field" | "graphql_resolver"
            ) {
                let parts: Vec<_> = symbol.signature.split_whitespace().collect();
                if let ["GraphQL", _, root, name, ..] = parts.as_slice() {
                    let root = root.to_lowercase();
                    let key = format!("{} {name}", roots.get(&root).unwrap_or(&root));
                    let target = if symbol.kind == "graphql_schema_field" {
                        schema.entry(key).or_default()
                    } else {
                        resolvers.entry(key).or_default()
                    };
                    target.insert(&symbol.id, symbol);
                }
            }
        }
        let mut joined = HashSet::new();
        for (path, callers) in self.calls {
            let Some(handlers) = self.handlers.get(&path) else {
                continue;
            };
            for (caller, confidence) in callers {
                for (id, &literal) in handlers {
                    let file = paths[id.as_str()];
                    // An outbound Ruby verb can look like a route in both
                    // the method and its container. That repeated literal
                    // is not independent evidence of a local handler.
                    if caller == *id
                        || (literal
                            && handlers.get(&caller) == Some(&true)
                            && ruby_parents.get(caller.as_str()) == Some(&id.as_str()))
                    {
                        continue;
                    }
                    joined.insert((caller.clone(), id.clone()));
                    emit(Relation{from_id:caller.clone(),to_id:id.clone(),kind:"CALLS".into(),confidence:confidence.min(0.72),
                        reason:"HTTP client call resolved to local route handler through shared route endpoint".into(),relation_scope:"workspace".into(),
                        resolution:"pattern".into(),target_kind:"symbol".into(),evidence:vec![Evidence::new("route_endpoint_match",file,0,0,&path)],..Default::default()});
                }
            }
        }
        for (caller, id, route) in &frontend.edges {
            if joined.contains(&(caller.clone(), id.clone())) {
                continue;
            }
            let file = paths[id.as_str()];
            emit(Relation {
                from_id: caller.clone(),
                to_id: id.clone(),
                kind: "CALLS".into(),
                confidence: 0.72,
                reason: "frontend HTTP call resolved to the one local route handler of its method and path".into(),
                relation_scope: "workspace".into(),
                resolution: "pattern".into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new("frontend_route_match", file, 0, 0, route)],
                ..Default::default()
            });
        }
        for (endpoint, fields) in schema {
            let Some(targets) = resolvers.get(&endpoint) else {
                continue;
            };
            for field in fields.values() {
                for resolver in targets.values() {
                    if field.id == resolver.id {
                        continue;
                    }
                    let mut r = resolved_call(
                        field,
                        resolver,
                        0.9,
                        "GraphQL schema field resolved to local resolver map field",
                        "workspace",
                        "exact",
                    );
                    r.evidence.push(Evidence::new(
                        "graphql_schema_resolver_match",
                        &resolver.file_path,
                        0,
                        0,
                        &endpoint,
                    ));
                    emit(r)
                }
            }
        }
    }
}
fn selection(text: &str) -> Option<&str> {
    let mut depth = 1;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            } else if c == '\\' {
                escaped = true
            }
        } else if matches!(c, '"' | '\'') {
            quote = Some(c)
        } else if c == '{' {
            depth += 1
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(&text[..i]);
            }
        }
    }
    None
}
fn root_fields(text: &str) -> (std::collections::BTreeSet<&str>, Vec<&str>) {
    let mut fields = std::collections::BTreeSet::new();
    let mut spreads = Vec::new();
    let mut depth = 0usize;
    let mut alias = false;
    for m in re!(r###"(?s)"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|#[^\n]*|[{}()\[\]]|(?:\.\.\.)?[A-Za-z_$][A-Za-z0-9_$]*"###).find_iter(text){
        let t=m.as_str();
        match t.as_bytes()[0]{
            b'{'|b'('|b'['=>depth+=1,
            b'}'|b')'|b']'=>depth=depth.saturating_sub(1),
            b'"'|b'\''|b'#'|b'$'=>(),
            b'.' if depth==0=>spreads.push(&t[3..]),
            _ if depth==0=>{
                if !alias&&text[m.end()..].trim_start().starts_with(':'){alias=true;continue}
                alias=false;
                if !matches!(t,"fragment"|"on")&&!text[..m.start()].ends_with('\\'){fields.insert(t);}
            }
            _=>()
        }
    }
    (fields, spreads)
}
fn operations(s: &Symbol, literal: &str, tagged: bool, emit: &mut dyn FnMut(Relation)) {
    if tagged {
        if let Some(body) = literal.trim_start().strip_prefix('{').and_then(selection) {
            for name in root_fields(body).0 {
                emit(endpoint(
                    s,
                    "HANDLES_GRAPHQL",
                    "graphql",
                    &format!("query {name}"),
                    0.78,
                    "GraphQL shorthand operation root field detected in tagged literal",
                    "graphql_operation_field",
                ))
            }
        }
    }
    let mut fragments = HashMap::new();
    for c in re!(r"(?is)\bfragment\s+([A-Za-z_][A-Za-z0-9_]*)\s+on\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:@[A-Za-z_][A-Za-z0-9_]*(?:\([^{}]*\))?\s*)*\{").captures_iter(literal){
        if let Some(body)=selection(&literal[c.get(0).unwrap().end()..]){
            fragments.insert(c.get(1).unwrap().as_str(),(c[2].to_ascii_lowercase(),root_fields(body).0));
        }
    }
    let mut selections = std::collections::BTreeSet::new();
    for c in graphql_operation_selection_re().captures_iter(literal) {
        let root = c[1].to_ascii_lowercase();
        let m = c.get(0).unwrap();
        if let Some(name) =
            re!(r"^\s+([A-Za-z_][A-Za-z0-9_]*)").captures(&literal[c.get(1).unwrap().end()..])
        {
            emit(endpoint(
                s,
                "HANDLES_GRAPHQL",
                "graphql",
                &format!("{root} {}", &name[1]),
                0.75,
                "GraphQL operation literal detected in symbol body",
                "graphql_operation",
            ));
        }
        let Some(body) = selection(&literal[m.end()..]) else {
            continue;
        };
        let (mut fields, spreads) = root_fields(body);
        for name in spreads {
            if let Some((r, extra)) = fragments.get(name) {
                if *r == root {
                    fields.extend(extra)
                }
            }
        }
        for field in fields {
            selections.insert(format!("{root} {field}"));
        }
    }
    for value in selections {
        emit(endpoint(
            s,
            "HANDLES_GRAPHQL",
            "graphql",
            &value,
            0.78,
            "GraphQL operation root field detected in operation literal",
            "graphql_operation_field",
        ))
    }
}
