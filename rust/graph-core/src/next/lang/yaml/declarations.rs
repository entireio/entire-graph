//! Tree-sitter validates a masked copy. The provider derives YAML identities,
//! spans and fingerprints from a separate pass over the original source.
use crate::model::*;
use crate::next::pattern::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;
#[path = "resources.rs"]
mod resources;
#[path = "run_scripts.rs"]
mod run_scripts;
#[path = "services.rs"]
mod services;
#[path = "workflows.rs"]
mod workflows;

/// A YAML file holding Helm-style `{{ }}` actions, such as a chart template,
/// becomes YAML only once rendered, which the graph does not do. A file is a
/// template when it does not parse but does once its actions are blanked out:
/// then the syntax errors are the template's, and the file is skipped on
/// purpose under this code. Any other parse error is reported as before. A
/// file that parses is read as before, except that nothing is named after an
/// expression.
pub(crate) const TEMPLATE_CODE: &str = "E_TEMPLATE";
fn templated(text: &str) -> bool {
    text.contains("{{")
}

/// The source with every Helm-style action blanked, or None when it has none
/// or one is never closed. A GitHub Actions `${{ }}` expression is YAML text,
/// not an action, and is kept. An action alone on its lines, such as
/// `{{- if }}`, becomes whitespace; one inside a line becomes a plain scalar.
fn without_actions(src: &str) -> Option<String> {
    const BLANK: u8 = 0;
    let mut bytes = src.as_bytes().to_vec();
    let (mut i, mut found) = (0, false);
    while let Some(start) = src[i..].find("{{").map(|n| n + i) {
        let close = src[start + 2..].find("}}").map(|n| n + start + 4);
        if start > 0 && bytes[start - 1] == b'$' {
            let Some(close) = close else { break };
            i = close;
            continue;
        }
        let close = close?;
        for b in &mut bytes[start..close] {
            if *b != b'\n' {
                *b = BLANK;
            }
        }
        found = true;
        i = close;
    }
    if !found {
        return None;
    }
    let mut out = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let alone = line.iter().all(|&b| b == BLANK || b.is_ascii_whitespace());
        let fill = if alone { ' ' } else { 'x' };
        for chunk in line.split_inclusive(|&b| b == BLANK) {
            match chunk.split_last() {
                Some((&BLANK, text)) => {
                    out.push_str(std::str::from_utf8(text).ok()?);
                    out.push(fill);
                }
                _ => out.push_str(std::str::from_utf8(chunk).ok()?),
            }
        }
    }
    Some(out)
}

/// Relations between YAML resources and configuration. A target named with a
/// template expression identifies nothing, so it is never emitted.
pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    resources::resolve(inv, &mut |r| {
        if !templated(&r.to_id) {
            emit(r)
        }
    })
}

fn workflow(path: &str) -> bool {
    path.strip_prefix(".github/workflows/").is_some_and(|name| {
        !name.contains('/') && (name.ends_with(".yaml") || name.ends_with(".yml"))
    })
}
fn compose(path: &str) -> bool {
    matches!(
        path.rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "compose.yml" | "compose.yaml" | "docker-compose.yml" | "docker-compose.yaml"
    )
}
fn manifest(path: &str, content: &str) -> bool {
    let path = path.to_lowercase();
    ["k8s/", "kubernetes/", "manifests/"]
        .iter()
        .any(|key| path.contains(key))
        || content.lines().any(|s| s.starts_with("apiVersion:"))
            && content.lines().any(|s| s.starts_with("kind:"))
}
fn indent(line: &str) -> usize {
    line.bytes()
        .take_while(|c| matches!(c, b' ' | b'\t'))
        .map(|c| if c == b' ' { 1 } else { 2 })
        .sum()
}
fn ignored(line: &str) -> bool {
    let line = line.trim();
    matches!(line, "" | "---" | "...") || line.starts_with('#')
}
fn separator(line: &str, sep: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = 0;
    let mut escaped = false;
    for (i, c) in line.bytes().enumerate() {
        if quote != 0 {
            if quote == b'"' && c == b'\\' && !escaped {
                escaped = true;
                continue;
            }
            if c == quote && !escaped {
                quote = 0
            }
            escaped = false;
        } else if matches!(c, b'\'' | b'"') {
            quote = c
        } else if sep == b',' && matches!(c, b'[' | b'{') {
            depth += 1;
        } else if sep == b',' && matches!(c, b']' | b'}') {
            depth = depth.saturating_sub(1);
        } else if c == sep
            && depth == 0
            && (c != b'#' || i == 0 || line.as_bytes()[i - 1].is_ascii_whitespace())
        {
            return Some(i);
        }
    }
    None
}
fn unquote(v: &str) -> &str {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with(['\'', '"']) && v.as_bytes()[0] == v.as_bytes()[v.len() - 1] {
        &v[1..v.len() - 1]
    } else {
        v
    }
}
fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if ignored(line) || line.starts_with("- ") {
        return None;
    }
    let i = separator(line, b':')?;
    let key = line[..i].trim();
    if key.is_empty() || key.starts_with(['{', '[']) {
        return None;
    }
    let value = &line[i + 1..];
    Some((
        unquote(key),
        unquote(&value[..separator(value, b'#').unwrap_or(value.len())]),
    ))
}
fn mask(src: &str) -> String {
    let src = src.replace('@', "x");
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        if let Some(i) = separator(line, b':') {
            let prefix = &line[..i];
            let key = prefix.trim();
            let key = key.strip_prefix("- ").unwrap_or(key).trim();
            if key.len() != unquote(key).len() {
                let Some(start) = prefix.find(key) else {
                    out.push_str(line);
                    continue;
                };
                out.push_str(&line[..start + 1]);
                out.push_str("key");
                out.push_str(&line[start + key.len() - 1..]);
                continue;
            }
        }
        out.push_str(line)
    }
    out
}

struct Block<'a> {
    key: &'a str,
    value: &'a str,
    start: usize,
    end: usize,
}
fn blocks<'a>(lines: &[&'a str], start: usize, end: usize, level: usize) -> Vec<Block<'a>> {
    let mut out = Vec::<Block>::new();
    for (i, &line) in lines.iter().enumerate().take(end).skip(start) {
        if indent(line) != level {
            continue;
        }
        if let Some((key, value)) = pair(line) {
            if let Some(prev) = out.last_mut() {
                prev.end = i
            }
            out.push(Block {
                key,
                value,
                start: i,
                end,
            })
        }
    }
    out
}
fn children<'a>(lines: &[&'a str], block: &Block) -> Vec<Block<'a>> {
    let min = lines[block.start + 1..block.end]
        .iter()
        .filter(|l| pair(l).is_some())
        .map(|l| indent(l))
        .filter(|&n| n > 0)
        .min();
    min.map_or_else(Vec::new, |n| blocks(lines, block.start + 1, block.end, n))
}
fn entity(
    kind: &str,
    name: &str,
    signature: &str,
    start: usize,
    end: usize,
    lines: &[&str],
) -> Entity {
    let body = lines[start..end].join("\n");
    let fingerprint = if let Some((_, tail)) = body.split_once('\n') {
        hash(&normalize(tail))
    } else {
        hash(&normalize(&signature.replace(name, "<name>")))
    };
    Entity {
        kind: kind.into(),
        name: name.into(),
        signature: normalize(signature),
        start_line: start + 1,
        end_line: end,
        body_hash: hash(&normalize(&body)),
        fingerprint,
        ..Default::default()
    }
}
// Zero-based, half-open line ranges shared by the parser and both
// relation passes. A marker inside a block scalar is indented, so it
// must not start a document. Keep a lone leading marker in the span.
fn documents(src: &str) -> Vec<(usize, usize, &str)> {
    let mut docs = Vec::new();
    let (mut start, mut offset, mut byte, mut lines) = (0, 0, 0, 0);
    for (i, line) in src.split_inclusive('\n').enumerate() {
        lines = i + 1;
        if line.strip_prefix("---").is_some_and(|tail| {
            tail.trim().is_empty()
                || (tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#'))
        }) {
            if i > start {
                docs.push((start, i, &src[offset..byte]));
            }
            start = i + 1;
            offset = byte + line.len();
        }
        byte += line.len();
    }
    lines += usize::from(src.ends_with('\n') || src.is_empty());
    if docs.is_empty() {
        docs.push((0, lines, src));
    } else if start < lines {
        docs.push((start, lines, &src[offset..]));
    }
    docs
}

fn scoped_documents<'a>(
    file: &'a File,
    src: &'a str,
) -> impl Iterator<Item = (&'a [Symbol], &'a str)> {
    // YAML symbols are emitted in start-line order. Advance once through
    // them, even for generated manifests with thousands of documents.
    let mut remaining = file.symbols.as_slice();
    documents(src).into_iter().map(move |(_, end, text)| {
        let (here, rest) = remaining.split_at(remaining.partition_point(|s| s.start_line <= end));
        remaining = rest;
        (here, text)
    })
}

fn entities(path: &str, src: &str) -> Vec<Entity> {
    let lines = src.split('\n').collect::<Vec<_>>();
    let docs = documents(src);
    let top = docs
        .iter()
        .flat_map(|&(start, end, _)| blocks(&lines, start, end, 0))
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    if top.is_empty() {
        return out;
    }
    if workflow(path) {
        let base = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .rsplit_once('.')
            .map_or("", |p| p.0);
        let name = if matches!(base, "" | ".") {
            "workflow"
        } else {
            base
        };
        let title = top
            .iter()
            .find(|b| b.key == "name")
            .map(|b| b.value)
            .filter(|v| !v.is_empty())
            .unwrap_or(name);
        out.push(entity(
            "workflow",
            name,
            &format!("workflow {title}"),
            0,
            lines.len(),
            &lines,
        ));
    }
    for (start, end, text) in docs {
        let doc = blocks(&lines, start, end, 0);
        let Some(kind) = doc
            .iter()
            .find(|b| b.key == "kind")
            .map(|b| b.value)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        let name = resources::map_at(text, &["metadata"]).get("name").copied();
        if let Some(name) = name.filter(|v| !v.is_empty()) {
            let name = format!("{kind}.{name}");
            out.push(entity(
                "resource",
                &name,
                &format!("kubernetes resource {name}"),
                start,
                end,
                &lines,
            ));
        }
    }
    if compose(path) {
        if let Some(services) = top.iter().find(|b| b.key == "services") {
            for c in children(&lines, services) {
                out.push(entity(
                    "resource",
                    &format!("compose.service.{}", c.key),
                    &format!("docker compose service {}", c.key),
                    c.start,
                    c.end,
                    &lines,
                ));
            }
        }
    }
    for b in top {
        if b.key == "jobs" {
            for c in children(&lines, &b) {
                let name = format!("jobs.{}", c.key);
                out.push(entity(
                    "job",
                    &name,
                    &format!("job {name}"),
                    c.start,
                    c.end,
                    &lines,
                ));
            }
        }
        if section_key(path, b.key) {
            out.push(entity(
                "section",
                b.key,
                &format!("section {}", b.key),
                b.start,
                b.end,
                &lines,
            ));
        }
    }
    out.retain(|e| !templated(&e.name));
    out.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}
pub fn parse(path: &str, _language: &str, src: &[u8]) -> Parsed {
    let original = String::from_utf8_lossy(src);
    let mut parsed = crate::syntax::validate_yaml(path, src, mask(&original).as_bytes());
    let template = parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR")
        && without_actions(&original).is_some_and(|text| {
            crate::syntax::validate_yaml(path, text.as_bytes(), mask(&text).as_bytes())
                .failures
                .is_empty()
        });
    if template {
        // The syntax errors belong to the template, not to the YAML it
        // renders. Even its keys may sit inside a conditional or a loop, so
        // nothing is read from it.
        parsed.failures.retain(|f| f.code != "E_PARSE_ERROR");
        parsed.failures.push(Diagnostic {
            code: TEMPLATE_CODE.into(),
            severity: "warning".into(),
            file_path: path.into(),
            effect_on_semantic_completeness: "file record emitted but symbol parsing skipped"
                .into(),
            effect_scope: "file".into(),
            detail: "file holds template expressions ({{ }}) and is not YAML until rendered; \
                     not analyzed"
                .into(),
            ..Default::default()
        });
        parsed.entities.clear();
        return parsed;
    }
    if !parsed.failures.iter().any(|f| f.code == "E_PARSE_TIMEOUT") {
        parsed.entities.extend(entities(path, &original));
        parsed.entities.sort_by_key(|e| e.start_line);
    }
    parsed
}
fn external(
    source: &Symbol,
    name: &str,
    confidence: f64,
    reason: &str,
    evidence_kind: &str,
    dependency: bool,
) -> Relation {
    Relation {
        record_type: "relation",
        from_id: source.id.clone(),
        to_id: format!("external:config:{name}"),
        kind: if dependency {
            "RESOURCE_DEPENDS_ON"
        } else {
            "CONFIGURES"
        }
        .into(),
        confidence,
        reason: reason.into(),
        relation_scope: "external".into(),
        resolution: "pattern".into(),
        target_kind: "config".into(),
        warning_codes: if dependency {
            vec!["WEAK_PATTERN".into()]
        } else {
            Vec::new()
        },
        evidence: vec![Evidence::symbol(
            evidence_kind,
            source,
            if dependency {
                name.strip_prefix("kubernetes/")
                    .or_else(|| name.strip_prefix("kustomize/file/"))
                    .unwrap_or(name)
            } else {
                name
            },
        )],
        provenance: "AMBIGUOUS".into(),
        ..Default::default()
    }
}
type Target = (String, f64, &'static str, &'static str);
fn resource_configs(content: &str) -> Vec<Target> {
    static IMAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?im)^\s*image:\s*["']?([^"'\s#]+)"#));
    static ENV: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^\s*-\s*name:\s*["']?([A-Za-z_][A-Za-z0-9_]*)"#));
    static PORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?im)^\s*(?:-\s*)?(?:containerPort|targetPort|nodePort|port):\s*["']?([0-9]+)"#,
        )
    });
    let mut cfg = Vec::new();
    let images = IMAGE
        .captures_iter(content)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .collect::<BTreeSet<_>>();
    for v in images {
        cfg.push((
            format!("kubernetes/image/{v}"),
            0.82,
            "Kubernetes resource references a container image",
            "kubernetes_image",
        ));
    }
    let mut env = BTreeSet::new();
    let mut level = None;
    for line in content.lines().filter(|s| !ignored(s)) {
        let n = indent(line);
        if level.is_some_and(|l| n <= l) {
            level = None;
        }
        if matches!(pair(line), Some(("env", _))) {
            level = Some(n);
            continue;
        }
        if level.is_some() {
            if let Some(c) = ENV.captures(line) {
                env.extend(c.get(1).map(|m| m.as_str()));
            }
        }
    }
    for v in env {
        cfg.push((
            format!("kubernetes/env/{v}"),
            0.78,
            "Kubernetes resource declares an environment variable",
            "kubernetes_env",
        ));
    }
    let ports = PORT
        .captures_iter(content)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .collect::<BTreeSet<_>>();
    for v in ports {
        cfg.push((
            format!("kubernetes/port/{v}"),
            0.78,
            "Kubernetes resource declares a port",
            "kubernetes_port",
        ));
    }
    cfg
}
pub fn configs(file: &File, emit: &mut dyn FnMut(Relation)) {
    if file.language != "YAML" {
        return;
    }
    let emit = &mut |r: Relation| {
        if !templated(&r.to_id) {
            emit(r)
        }
    };
    let src = String::from_utf8_lossy(&file.content);
    if compose(&file.path) {
        services::relations(file, &src, false, emit);
    }
    for (symbols, doc) in scoped_documents(file, &src) {
        let kubernetes = manifest(&file.path, doc);
        let mut targets = None;
        for s in symbols {
            if kubernetes {
                if s.kind == "resource" {
                    emit(external(
                        s,
                        &format!("kubernetes/{}", s.qualified_name.to_lowercase()),
                        0.9,
                        "YAML manifest declares a Kubernetes resource",
                        "kubernetes_resource",
                        false,
                    ));
                    let targets = targets.get_or_insert_with(|| resource_configs(doc));
                    for (target, confidence, reason, evidence) in targets.iter() {
                        emit(external(s, target, *confidence, reason, evidence, false));
                    }
                } else {
                    emit(external(
                        s,
                        &format!("kubernetes/{}", s.name),
                        0.75,
                        "YAML manifest configures a Kubernetes resource",
                        "kubernetes_yaml",
                        false,
                    ));
                }
            } else if workflow(&file.path) {
                emit(external(
                    s,
                    &format!("github-actions/{}", s.name),
                    0.85,
                    "GitHub Actions workflow/job configures automation",
                    "workflow_yaml",
                    false,
                ));
            }
        }
    }
}

// Only workflow files represent these keys through the workflow and its
// jobs. They are ordinary section names in a generic mapping.
fn section_key(path: &str, key: &str) -> bool {
    !matches!(key, "jobs" | "name") || (crate::next::use_family("YAML") && !workflow(path))
}

pub(crate) fn flow_section(path: &str, raw: &str, body: &[u8]) -> Option<Entity> {
    let name = if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).ok()?
    } else if raw.starts_with('\'') {
        unquote(raw).replace("''", "'")
    } else {
        raw.to_owned()
    };
    if name.is_empty() || templated(&name) || !section_key(path, &name) {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?;
    let lines = text.split('\n').collect::<Vec<_>>();
    Some(entity(
        "section",
        &name,
        &format!("section {name}"),
        0,
        lines.len(),
        &lines,
    ))
}
