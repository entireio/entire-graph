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
    !matches!(key, "jobs" | "name") || (!workflow(path))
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

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(path: &str, text: &str) -> File {
        let mut file = File {
            path: path.into(),
            language: "YAML".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        file.symbols = crate::symbols::records("test", &file, entities(path, text));
        file
    }

    #[test]
    fn workflow_can_use_repository_root_action() {
        for path in ["action.yml", "action.yaml"] {
            let action = fixture(path, "name: Root\nruns:\n  using: composite\n");
            let runs = action
                .symbols
                .iter()
                .find(|s| s.name == "runs")
                .unwrap()
                .id
                .clone();
            let inv = Inventory {
                files: vec![
                    fixture(
                        ".github/workflows/main.yml",
                        "jobs:\n  test:\n    steps:\n      - uses: ./\n",
                    ),
                    action,
                ],
                ..Default::default()
            };
            let mut targets = Vec::new();
            resolve(&inv, &mut |e| targets.push(e.to_id));
            assert_eq!(targets, [runs]);
        }
    }

    #[test]
    fn nested_workflow_files_do_not_declare_workflows_or_dependencies() {
        let file = fixture(".github/workflows/subdir/main.yml", "jobs:\n  build:\n    runs-on: ubuntu-latest\n  publish:\n    needs: build\n    steps:\n      - uses: ./\n");
        assert!(!file.symbols.iter().any(|s| s.kind == "workflow"));
        let inv = Inventory {
            files: vec![
                file,
                fixture("action.yaml", "name: Root\nruns:\n  using: composite\n"),
            ],
            ..Default::default()
        };
        resolve(&inv, &mut |e| panic!("unexpected dependency {e:?}"));
    }

    #[test]
    fn job_edges_use_only_direct_dependencies_and_action_keys() {
        let file = fixture(
            ".github/workflows/main.yml",
            r#"jobs:
  build:
    steps:
      - uses: ./.github/actions/setup
      - uses: ./missing
      - uses: actions/checkout@v4
      - name: setup
        uses: actions/setup-node@v4
        with:
          uses: ignore/me
      - run: |
          uses: ignore/this
  check:
    needs: 'build'
    uses: ./.github/workflows/check.yml
  deploy:
    needs: [build, "check", missing]
  notify:
    needs:
      - deploy # finish
  publish:
    needs: [
      build, # run first
      "check"
    ]
"#,
        );
        let inv = Inventory {
            files: vec![
                file,
                fixture(
                    ".github/actions/setup/action.yaml",
                    "name: Setup\nruns:\n  using: composite\n",
                ),
                fixture(".github/workflows/check.yml", "on: workflow_call\n"),
            ],
            ..Default::default()
        };
        let mut edges = vec![];
        resolve(&inv, &mut |e| {
            assert_eq!(e.kind, "RESOURCE_DEPENDS_ON");
            edges.push((
                e.from_id.rsplit(':').next().unwrap().to_owned(),
                e.to_id.rsplit(':').next().unwrap().to_owned(),
            ));
        });
        assert_eq!(
            edges,
            [
                ("jobs.build", "runs"),
                ("jobs.build", "github-actions/uses/actions/checkout@v4"),
                ("jobs.build", "github-actions/uses/actions/setup-node@v4"),
                ("jobs.check", "jobs.build"),
                ("jobs.check", "check"),
                ("jobs.deploy", "jobs.build"),
                ("jobs.deploy", "jobs.check"),
                ("jobs.notify", "jobs.deploy"),
                ("jobs.publish", "jobs.build"),
                ("jobs.publish", "jobs.check"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn manifest_edges_stay_in_their_document_and_namespace() {
        let file = fixture(
            "k8s/app.yml",
            r#"kind: Pod
metadata:
  name: client
  namespace: blue
  labels:
    app: foo
spec:
  serviceAccountName: bot
  containers:
    - name: app
      image: client:v1
--- # second document
kind: ServiceAccount
metadata: {name: bot, namespace: blue}
---
kind: Pod
metadata:
  name: other
  namespace: red
  labels:
    app: foo
spec:
  containers:
    - name: worker
      image: worker:v1
---
kind: Service
metadata:
  name: web
  namespace: blue
spec:
  selector:
    app: foo
  ports:
    - port: 80
"#,
        );
        let mut configs_by_resource = vec![];
        configs(&file, &mut |e| {
            if let Some(target) = e.to_id.strip_prefix("external:config:kubernetes/") {
                if target.starts_with("image/") || target.starts_with("port/") {
                    configs_by_resource.push((
                        e.from_id.rsplit(':').next().unwrap().to_owned(),
                        target.to_owned(),
                    ));
                }
            }
        });
        assert_eq!(
            configs_by_resource,
            [
                ("Pod.client", "image/client:v1"),
                ("Pod.other", "image/worker:v1"),
                ("Service.web", "port/80")
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        let mut edges = vec![];
        let mut accounts = vec![];
        resolve(
            &Inventory {
                files: vec![file],
                ..Default::default()
            },
            &mut |e| {
                if e.target_kind == "symbol" {
                    edges.push((
                        e.from_id.rsplit(':').next().unwrap().to_owned(),
                        e.to_id.rsplit(':').next().unwrap().to_owned(),
                    ));
                } else if e.to_id.contains("serviceaccount/") {
                    accounts.push(e.to_id);
                }
            },
        );
        assert_eq!(
            edges,
            [
                ("Pod.client", "ServiceAccount.bot"),
                ("Service.web", "Pod.client")
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        assert_eq!(
            accounts,
            [
                "external:config:kubernetes/serviceaccount/bot",
                "external:config:kubernetes/serviceaccount/blue/bot"
            ]
        );
    }

    fn local_dependencies(files: Vec<File>) -> Vec<(String, String)> {
        let mut edges = vec![];
        resolve(
            &Inventory {
                files,
                ..Default::default()
            },
            &mut |edge| {
                if edge.target_kind == "symbol" {
                    edges.push((
                        edge.from_id.rsplit(':').next().unwrap().to_owned(),
                        edge.to_id.rsplit(':').next().unwrap().to_owned(),
                    ));
                }
            },
        );
        edges
    }

    #[test]
    fn omitted_namespace_can_be_supplied_at_deployment_time() {
        let pod = "kind: Pod\nmetadata:\n  name: client\n  labels: {app: foo}\nspec:\n  serviceAccountName: bot\n";
        let targets = "kind: ServiceAccount\nmetadata: {name: bot, namespace: default}\n---\nkind: Service\nmetadata: {name: api, namespace: default}\nspec:\n  selector: {app: foo}\n";
        let expected = [
            ("Pod.client".to_owned(), "ServiceAccount.bot".to_owned()),
            ("Service.api".to_owned(), "Pod.client".to_owned()),
        ];
        assert_eq!(
            local_dependencies(vec![fixture(
                "k8s/mixed.yml",
                &format!("{pod}---\n{targets}")
            )]),
            expected
        );
        assert_eq!(
            local_dependencies(vec![
                fixture(
                    "k8s/client.yml",
                    &pod.replace("name: client", "name: client\n  namespace: blue")
                ),
                fixture(
                    "k8s/targets.yml",
                    &targets.replace(", namespace: default", "")
                ),
            ]),
            expected
        );
        let ambiguous = format!("{pod}---\n{targets}---\nkind: ServiceAccount\nmetadata: {{name: bot, namespace: blue}}\n");
        assert_eq!(
            local_dependencies(vec![fixture("k8s/ambiguous.yml", &ambiguous)]),
            expected[1..]
        );
    }

    #[test]
    fn monitor_namespace_selectors_apply_to_labels_and_expressions() {
        let services = "kind: Service\nmetadata:\n  name: api\n  namespace: blue\n  labels: {app: web}\n---\nkind: Service\nmetadata:\n  name: other\n  namespace: red\n  labels: {app: web}\n";
        for (scope, want) in [
            (
                "  namespaceSelector: {any: false, matchNames: [blue]}\n",
                vec!["Service.api"],
            ),
            (
                "  namespaceSelector: {matchNames: [red, blue], any: false}\n",
                vec!["Service.api", "Service.other"],
            ),
            (
                "  namespaceSelector: {matchNames: ['blue'], any: true}\n",
                vec!["Service.api", "Service.other"],
            ),
            ("", vec![]),
            (
                "  namespaceSelector:\n    matchNames:\n      - blue\n",
                vec!["Service.api"],
            ),
            (
                "  namespaceSelector: {matchNames: [red]}\n",
                vec!["Service.other"],
            ),
            (
                "  namespaceSelector:\n    any: true\n",
                vec!["Service.api", "Service.other"],
            ),
        ] {
            for selector in ["    matchLabels: {app: web}", "    matchExpressions:\n      - key: app\n        operator: In\n        values: [web]"] {
                let monitor = format!("kind: ServiceMonitor\nmetadata: {{name: health, namespace: ops}}\nspec:\n{scope}  selector:\n{selector}\n");
                let edges = local_dependencies(vec![fixture("k8s/services.yml",services), fixture("k8s/monitor.yml",&monitor)]);
                assert_eq!(edges.iter().map(|(_,target)| target.as_str()).collect::<Vec<_>>(),want,"{monitor}");
            }
        }
    }

    #[test]
    fn rbac_subjects_use_explicit_namespaces_and_cluster_targets_are_global() {
        let bindings = fixture(
            "k8s/bindings.yml",
            r#"kind: "ClusterRoleBinding" # RBAC
metadata: {name: admin}
subjects:
- kind: ServiceAccount
  name: worker
  namespace: blue
- kind: User
  name: worker
roleRef:
  kind: ClusterRole
  name: reader
---
kind: RoleBinding # RBAC
metadata: {name: limited, namespace: red}
roleRef: {kind: ClusterRole, name: reader}
subjects:
  - namespace: blue
    kind: ServiceAccount
    name: worker
---
kind: Ingress
metadata: {name: app, namespace: blue}
spec:
  ingressClassName: nginx
"#,
        );
        let inv = Inventory {
            files: vec![
                bindings,
                fixture("k8s/blue.yml", "kind: ServiceAccount\nmetadata: {name: worker, namespace: blue}\n"),
                fixture("k8s/red.yml", "kind: ServiceAccount\nmetadata: {name: worker, namespace: red}\n"),
                fixture("k8s/global.yml", "kind: ClusterRole\nmetadata: {name: reader}\n---\nkind: IngressClass\nmetadata: {name: nginx}\n"),
            ],
            ..Default::default()
        };
        let mut targets = vec![];
        resolve(&inv, &mut |e| {
            if e.target_kind == "symbol" {
                targets.push(e.to_id);
            } else {
                assert!(
                    !e.to_id.contains("serviceaccount/red/")
                        && !e.to_id.contains("clusterrole/red/")
                        && !e.to_id.contains("ingressclass/blue/"),
                    "{}",
                    e.to_id
                );
            }
        });
        assert_eq!(
            targets,
            [
                "test:YAML:k8s/global.yml:resource:ClusterRole.reader",
                "test:YAML:k8s/blue.yml:resource:ServiceAccount.worker",
                "test:YAML:k8s/global.yml:resource:ClusterRole.reader",
                "test:YAML:k8s/blue.yml:resource:ServiceAccount.worker",
                "test:YAML:k8s/global.yml:resource:IngressClass.nginx",
            ]
        );
    }

    #[test]
    fn quoted_keys_and_workflow() {
        let src = "name: 'build #1' # ignored\njobs:\n  'fmt:check':\n    runs-on: @OS@\n";
        assert_eq!(
            mask(src),
            "name: 'build #1' # ignored\njobs:\n  'key':\n    runs-on: xOSx\n"
        );
        let e = entities(".github/workflows/ci.yml", src);
        assert_eq!(e[0].signature, "workflow build #1");
        assert_eq!(e[1].name, "jobs.fmt:check");
    }
    const HELM_TEMPLATE: &str = r#"{{- if .Values.enabled }}
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ include "chart.fullname" . }}
spec:
  template:
    spec:
      containers:
        - name: web
          image: "{{ .Values.image }}"
{{- end }}
"#;
    const PLAIN_MANIFEST: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  template:\n    spec:\n      containers:\n        - name: web\n          image: nginx:1\n";

    fn names(parsed: &Parsed) -> Vec<String> {
        parsed.entities.iter().map(|e| e.name.clone()).collect()
    }
    fn codes(parsed: &Parsed) -> Vec<&str> {
        parsed.failures.iter().map(|f| f.code.as_str()).collect()
    }
    fn config_targets(file: &File) -> Vec<String> {
        let mut out = vec![];
        configs(file, &mut |e| out.push(e.to_id));
        out
    }

    #[test]
    fn unparseable_template_is_an_intentional_skip() {
        let parsed = parse(
            "chart/templates/deployment.yaml",
            "YAML",
            HELM_TEMPLATE.as_bytes(),
        );
        assert_eq!(codes(&parsed), [TEMPLATE_CODE]);
        assert_eq!(parsed.failures[0].effect_scope, "file");
        assert!(parsed.failures[0].detail.contains("template"));
        assert!(parsed.entities.is_empty(), "{:?}", names(&parsed));
        // Without the chart folder the expressions alone make it a template.
        let parsed = parse("deploy/app.yaml", "YAML", HELM_TEMPLATE.as_bytes());
        assert_eq!(codes(&parsed), [TEMPLATE_CODE]);
    }

    #[test]
    fn plain_manifest_and_broken_yaml_are_unchanged() {
        let parsed = parse("plain/deployment.yaml", "YAML", PLAIN_MANIFEST.as_bytes());
        assert!(parsed.failures.is_empty(), "{:?}", codes(&parsed));
        assert_eq!(
            names(&parsed),
            ["Deployment.web", "apiVersion", "kind", "metadata", "spec"]
        );
        let file = fixture("plain/deployment.yaml", PLAIN_MANIFEST);
        assert!(config_targets(&file).contains(&"external:config:kubernetes/image/nginx:1".into()));
        // A chart template without expressions renders to itself.
        let parsed = parse(
            "chart/templates/static.yaml",
            "YAML",
            PLAIN_MANIFEST.as_bytes(),
        );
        assert!(parsed.failures.is_empty());
        assert!(names(&parsed).contains(&"Deployment.web".into()));
        // Broken YAML with no expression is still a parse error.
        let parsed = parse("broken.yaml", "YAML", b"a: [1, 2\nb: }\n");
        assert_eq!(codes(&parsed), ["E_PARSE_ERROR"]);
    }

    #[test]
    fn parse_errors_the_actions_do_not_explain_are_reported_as_before() {
        for (path, src) in [
            // GitHub Actions expressions are YAML text: a broken workflow is broken.
            (
                ".github/workflows/ci.yml",
                "jobs:\n  build:\n    runs-on: ${{ matrix.os }}\n    steps: [\n",
            ),
            // An action in a comment does not explain the unclosed sequence.
            (
                "config.yaml",
                "# rendered with {{ .Values }}\na: [1, 2\nb: c\n",
            ),
            // Nor does a Helm action beside an unrelated error.
            (
                "chart/templates/cm.yaml",
                "kind: ConfigMap\ndata:\n  a: {{ .Values.a }}\n  b: [1, 2\n",
            ),
            // An action that is never closed decides nothing.
            (
                "chart/templates/open.yaml",
                "{{- if .Values.on\nkind: Pod\n",
            ),
        ] {
            let parsed = parse(path, "YAML", src.as_bytes());
            assert_eq!(codes(&parsed), ["E_PARSE_ERROR"], "{path}");
        }
    }

    #[test]
    fn parseable_template_names_nothing_after_an_expression() {
        let src = r#"apiVersion: v1
kind: Pod
metadata:
  name: "{{ .Release.Name }}-web"
spec:
  serviceAccountName: bot
  containers:
    - name: web
      image: "{{ .Values.image }}"
"#;
        let parsed = parse("chart/templates/pod.yaml", "YAML", src.as_bytes());
        assert!(parsed.failures.is_empty(), "{:?}", codes(&parsed));
        assert_eq!(names(&parsed), ["apiVersion", "kind", "metadata", "spec"]);
        let file = fixture("chart/templates/pod.yaml", src);
        let targets = config_targets(&file);
        assert!(targets.iter().all(|t| !t.contains("{{")), "{targets:?}");
        assert!(
            !targets.iter().any(|t| t.contains("/image/")),
            "{targets:?}"
        );
        // Literal values of the same document are still read as before.
        let literal = src.replace("\"{{ .Release.Name }}-web\"", "client");
        assert_eq!(
            local_dependencies(vec![
                fixture("chart/templates/pod.yaml", &literal),
                fixture(
                    "k8s/bot.yml",
                    "kind: ServiceAccount\nmetadata: {name: bot}\n"
                ),
            ]),
            [("Pod.client".to_owned(), "ServiceAccount.bot".to_owned())]
        );
    }

    #[test]
    fn templated_namespace_stays_its_own_scope() {
        let account = "kind: ServiceAccount\nmetadata:\n  name: bot\n  namespace: \"{{ .Release.Namespace }}\"\n";
        let pod = "kind: Pod\nmetadata:\n  name: client\n  namespace: blue\nspec:\n  serviceAccountName: bot\n";
        let files = vec![
            fixture("chart/templates/sa.yaml", account),
            fixture("k8s/pod.yml", pod),
        ];
        assert!(local_dependencies(files).is_empty());
        let mut targets = vec![];
        resolve(
            &Inventory {
                files: vec![fixture("chart/templates/sa.yaml", account)],
                ..Default::default()
            },
            &mut |e| targets.push(e.to_id),
        );
        assert!(targets.iter().all(|t| !t.contains("{{")), "{targets:?}");
    }

    #[test]
    fn plain_manifest_with_an_expression_string_keeps_its_relations() {
        // Prometheus alert text uses Go templates inside a quoted string.
        let rule = "kind: PrometheusRule\nmetadata: {name: down, namespace: mon}\nspec:\n  groups:\n    - name: g\n      rules:\n        - alert: Down\n          annotations:\n            summary: \"{{ $labels.instance }} is down\"\n";
        let parsed = parse("k8s/rule.yml", "YAML", rule.as_bytes());
        assert!(parsed.failures.is_empty(), "{:?}", codes(&parsed));
        assert!(names(&parsed).contains(&"PrometheusRule.down".into()));
        let mut targets = vec![];
        resolve(
            &Inventory {
                files: vec![fixture("k8s/rule.yml", rule)],
                ..Default::default()
            },
            &mut |e| targets.push(e.to_id),
        );
        assert!(
            targets.contains(&"external:config:kubernetes/namespace/mon".to_owned()),
            "{targets:?}"
        );
    }

    #[test]
    fn templated_selector_matches_nothing() {
        let service = "kind: Service\nmetadata:\n  name: api\nspec:\n  selector:\n    app: \"{{ .Release.Name }}\"\n    tier: web\n";
        let pod = "kind: Pod\nmetadata:\n  name: client\n  labels: {tier: web, app: other}\n";
        assert!(local_dependencies(vec![
            fixture("chart/templates/service.yaml", service),
            fixture("k8s/pod.yml", pod),
        ])
        .is_empty());
        // Control: the same selector with a literal value resolves.
        assert_eq!(
            local_dependencies(vec![
                fixture(
                    "k8s/service.yml",
                    &service.replace("\"{{ .Release.Name }}\"", "other")
                ),
                fixture("k8s/pod.yml", pod),
            ]),
            [("Service.api".to_owned(), "Pod.client".to_owned())]
        );
    }

    #[test]
    fn templated_match_expression_rejects_the_whole_selector() {
        let budget = "kind: PodDisruptionBudget\nmetadata: {name: pdb}\nspec:\n  selector:\n    matchLabels: {tier: web}\n    matchExpressions:\n      - key: app\n        operator: In\n        values: [\"{{ .Release.Name }}\"]\n";
        let pod = "kind: Pod\nmetadata:\n  name: client\n  labels: {tier: web, app: other}\n";
        assert!(local_dependencies(vec![
            fixture("chart/templates/pdb.yaml", budget),
            fixture("k8s/pod.yml", pod),
        ])
        .is_empty());
        // Control: with a literal value both conditions are enforced and match.
        assert_eq!(
            local_dependencies(vec![
                fixture(
                    "k8s/pdb.yml",
                    &budget.replace("\"{{ .Release.Name }}\"", "other")
                ),
                fixture("k8s/pod.yml", pod),
            ]),
            [(
                "PodDisruptionBudget.pdb".to_owned(),
                "Pod.client".to_owned()
            )]
        );
    }

    #[test]
    fn templated_label_value_is_not_known_to_be_outside_a_set() {
        let budget = "kind: PodDisruptionBudget\nmetadata: {name: pdb}\nspec:\n  selector:\n    matchExpressions:\n      - key: app\n        operator: NotIn\n        values: [blocked]\n";
        let pod = |app: &str| {
            format!("kind: Pod\nmetadata:\n  name: client\n  labels:\n    app: {app}\n")
        };
        assert!(local_dependencies(vec![
            fixture("k8s/pdb.yml", budget),
            fixture("chart/templates/pod.yaml", &pod("\"{{ .Values.app }}\"")),
        ])
        .is_empty());
        assert_eq!(
            local_dependencies(vec![
                fixture("k8s/pdb.yml", budget),
                fixture("k8s/pod.yml", &pod("web")),
            ]),
            [(
                "PodDisruptionBudget.pdb".to_owned(),
                "Pod.client".to_owned()
            )]
        );
    }

    #[test]
    fn workflow_expressions_keep_workflow_symbols() {
        let src = "name: CI\non: push\njobs:\n  build:\n    runs-on: ${{ matrix.os }}\n    steps:\n      - uses: actions/checkout@v4\n      - uses: ./.github/actions/${{ matrix.action }}\n      - run: echo ${{ github.sha }}\n";
        let parsed = parse(".github/workflows/ci.yml", "YAML", src.as_bytes());
        assert!(parsed.failures.is_empty(), "{:?}", codes(&parsed));
        assert_eq!(names(&parsed), ["ci", "on", "jobs.build"]);
        let file = fixture(".github/workflows/ci.yml", src);
        let mut targets = vec![];
        resolve(
            &Inventory {
                files: vec![file],
                ..Default::default()
            },
            &mut |e| targets.push(e.to_id),
        );
        assert_eq!(
            targets,
            ["external:config:github-actions/uses/actions/checkout@v4"]
        );
    }

    #[test]
    fn document_boundaries() {
        let yaml = "---\nkind: Pod\nmetadata:\n  name: foo\n";
        let e = entities("pod.yml", yaml);
        assert_eq!(
            (&*e[0].name, e[0].start_line, e[0].end_line),
            ("Pod.foo", 1, 5)
        );
        let e = entities("pod.yml", &yaml.repeat(2));
        let spans = e
            .iter()
            .filter(|e| e.kind == "resource")
            .map(|e| (e.start_line, e.end_line))
            .collect::<Vec<_>>();
        assert_eq!(spans, [(2, 4), (6, 9)]);
    }
}
