//! HCL block references and configuration endpoints.
use crate::model::*;
use crate::next::pattern::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn reference(name: &str) -> String {
    if let Some(variable) = name.strip_prefix("variable.") {
        return format!("var.{variable}");
    }
    name.strip_prefix("resource.").unwrap_or(name).into()
}

/// Terraform module directory of a file: every `.tf` file in one directory
/// shares one namespace, and nothing outside it.
fn module_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Directory a local module `source` names, relative to `dir`. Registry, git
/// and other remote sources, and paths that leave the repository, give None.
fn module_source(dir: &str, source: &str) -> Option<String> {
    if !source.starts_with("./") && !source.starts_with("../") {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in source.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Top-level attributes of a block body, in source order, with the value
/// when it is a plain string literal. Strings, comments and heredocs are
/// skipped, so braces or `KEY=value` lines inside them are not attributes.
fn attributes(body: &str) -> Vec<(String, Option<String>)> {
    let b = body.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut depth, mut item) = (0, 0usize, false);
    while i < b.len() {
        match b[i] {
            b'"' => {
                i = skip_string(b, i);
                item = false;
                continue;
            }
            b'#' => {
                i = line_end(b, i);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i = line_end(b, i);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = body[i + 2..].find("*/").map_or(b.len(), |e| i + e + 4);
                continue;
            }
            b'<' if b.get(i + 1) == Some(&b'<') => {
                i = skip_heredoc(body, i);
                item = false;
                continue;
            }
            b'\n' => item = depth == 1,
            b'{' | b'[' | b'(' => {
                depth += 1;
                item = depth == 1 && b[i] == b'{';
            }
            b'}' | b']' | b')' => {
                depth = depth.saturating_sub(1);
                item = false;
            }
            c if item && (c.is_ascii_alphabetic() || c == b'_') => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-')
                {
                    i += 1;
                }
                let mut j = i;
                while matches!(b.get(j), Some(b' ' | b'\t')) {
                    j += 1;
                }
                if b.get(j) == Some(&b'=') && b.get(j + 1) != Some(&b'=') {
                    j += 1;
                    while matches!(b.get(j), Some(b' ' | b'\t')) {
                        j += 1;
                    }
                    let value = (b.get(j) == Some(&b'"'))
                        .then(|| body.get(j + 1..skip_string(b, j).saturating_sub(1)))
                        .flatten()
                        .filter(|v| !v.contains(['\\', '"', '\n']) && !v.contains("{"))
                        .map(str::to_string);
                    out.push((body[start..i].to_string(), value));
                }
                item = false;
                continue;
            }
            c if c.is_ascii_whitespace() => {}
            _ => item = false,
        }
        i += 1;
    }
    out
}

fn line_end(b: &[u8], i: usize) -> usize {
    b[i..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(b.len(), |e| i + e)
}

/// Index just past the string literal opening at `i`, following `${ }` and
/// `%{ }` templates and the strings nested in them. An unterminated
/// top-level string ends at the line end. Nesting is tracked on the heap, so
/// repository content cannot exhaust the stack.
fn skip_string(b: &[u8], i: usize) -> usize {
    // Brace depth of each open template; the innermost is last. Strings and
    // templates alternate, so an empty stack means the outer string.
    let mut templates: Vec<usize> = Vec::new();
    let mut in_string = true;
    let mut j = i + 1;
    while j < b.len() {
        if in_string {
            match b[j] {
                b'\\' => {
                    j += 2;
                    continue;
                }
                b'"' if templates.is_empty() => return j + 1,
                b'"' => in_string = false,
                b'\n' if templates.is_empty() => return j,
                // `$${` and `%%{` are literal text, not template openers.
                b'$' | b'%' if b.get(j + 1) == Some(&b[j]) => {
                    j += 2;
                    continue;
                }
                b'$' | b'%' if b.get(j + 1) == Some(&b'{') => {
                    templates.push(1);
                    in_string = false;
                    j += 2;
                    continue;
                }
                _ => {}
            }
        } else if let Some(depth) = templates.last_mut() {
            match b[j] {
                b'"' => in_string = true,
                b'{' => *depth += 1,
                b'}' => {
                    *depth -= 1;
                    if *depth == 0 {
                        templates.pop();
                        in_string = true;
                    }
                }
                _ => {}
            }
        }
        j += 1;
    }
    b.len()
}

/// Index of the line end that closes the `<<EOF` or `<<-EOF` heredoc at `i`.
fn skip_heredoc(body: &str, i: usize) -> usize {
    let rest = &body[i + 2..];
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let len = rest
        .bytes()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
        .count();
    if len == 0 || rest.starts_with('-') {
        return i + 2;
    }
    let marker = &rest[..len];
    let Some(first) = body[i..].find('\n').map(|e| i + e + 1) else {
        return body.len();
    };
    let mut at = first;
    for line in body[first..].split_inclusive('\n') {
        let end = at + line.trim_end_matches(['\n', '\r']).len();
        if line.trim() == marker {
            return end;
        }
        at += line.len();
    }
    body.len()
}

/// Terraform merges `override.tf` and `*_override.tf` into the blocks they
/// redeclare, so they declare nothing of their own.
fn is_override(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "override.tf" || name.ends_with("_override.tf")
}

/// Arguments a `module` block passes that are not Terraform meta-arguments.
const MODULE_META: &[&str] = &[
    "source",
    "version",
    "providers",
    "count",
    "for_each",
    "depends_on",
];

fn depends_on(from: &Symbol, to: &Symbol, reason: &str, detail: &str) -> Relation {
    Relation {
        from_id: from.id.clone(),
        to_id: to.id.clone(),
        kind: "RESOURCE_DEPENDS_ON".into(),
        confidence: 0.85,
        reason: reason.into(),
        relation_scope: "module".into(),
        resolution: "exact".into(),
        target_kind: "symbol".into(),
        evidence: vec![Evidence::symbol("hcl_reference", from, detail)],
        ..Default::default()
    }
}

/// Resolves block references within the Terraform module (directory) that
/// declares them. Modules connect only through a `module` block with a local
/// `source`: its arguments set the child's variables, and `module.NAME.OUT`
/// reads the child's output. A name declared twice in one module is ambiguous
/// and gets no edge.
pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    static REF: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_-]*)+"));
    let mut files: Vec<_> = inv.files.iter().filter(|f| f.language == "HCL").collect();
    files.sort_unstable_by_key(|f| &f.path);
    let contents: Vec<String> = files
        .iter()
        .map(|f| String::from_utf8_lossy(&f.content).into_owned())
        .collect();
    let file_lines: Vec<Vec<&str>> = contents.iter().map(|c| c.split('\n').collect()).collect();
    let body = |i: usize, s: &Symbol| -> Option<String> {
        Some(
            file_lines[i]
                .get(s.start_line.saturating_sub(1)..s.end_line)?
                .join("\n"),
        )
    };
    // (module dir, reference) -> declaring block; None marks a duplicate.
    let mut targets: HashMap<(&str, String), Option<&Symbol>> = HashMap::new();
    let mut declare = |dir, key: String, s| {
        targets
            .entry((dir, key))
            .and_modify(|t| *t = None)
            .or_insert(Some(s));
    };
    // module block id -> child module dir
    let mut sources: HashMap<&str, String> = HashMap::new();
    // (module dir, module block name) whose source an override file replaces.
    let mut resourced: HashSet<(&str, &str)> = HashSet::new();
    let mut modules: Vec<(&str, &str, &str)> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let dir = module_dir(&f.path);
        if is_override(&f.path) {
            for s in f
                .symbols
                .iter()
                .filter(|s| s.qualified_name.starts_with("module."))
            {
                let attrs = body(i, s).map(|b| attributes(&b)).unwrap_or_default();
                if attrs.iter().any(|(name, _)| name == "source") {
                    resourced.insert((dir, &s.qualified_name));
                }
            }
            continue;
        }
        for s in f.symbols.iter().filter(|s| s.kind == "block") {
            let attrs = body(i, s).map(|b| attributes(&b)).unwrap_or_default();
            if s.qualified_name == "locals" {
                for (name, _) in attrs {
                    declare(dir, format!("local.{name}"), s);
                }
                continue;
            }
            if s.qualified_name.starts_with("module.") {
                let source = attrs
                    .iter()
                    .find(|(name, _)| name == "source")
                    .and_then(|(_, v)| module_source(dir, v.as_deref()?));
                if let Some(child) = source {
                    sources.insert(&s.id, child);
                    modules.push((dir, &s.qualified_name, &s.id));
                }
            }
            declare(dir, reference(&s.qualified_name), s);
        }
    }
    // The effective source of an overridden module is not resolved here, so
    // it links to no child rather than to the replaced one.
    for (dir, name, id) in modules {
        if resourced.contains(&(dir, name)) {
            sources.remove(id);
        }
    }
    if targets.is_empty() {
        return;
    }
    let lookup = |dir: &str, key: &str| targets.get(&(dir, key.to_string())).copied().flatten();
    let terraform = terraform_dependencies(&files, &lookup, emit);
    for (i, f) in files.iter().enumerate() {
        let dir = module_dir(&f.path);
        let parsed = terraform.get(f.path.as_str());
        for from in f.symbols.iter().filter(|s| s.kind == "block") {
            let mut emitted = HashSet::new();
            if let Some(child) = sources.get(from.id.as_str()) {
                let Some(text) = body(i, from) else {
                    continue;
                };
                for (name, _) in attributes(&text) {
                    if MODULE_META.contains(&name.as_str()) {
                        continue;
                    }
                    if let Some(to) = lookup(child, &format!("var.{name}")) {
                        if emitted.insert(&to.id) {
                            emit(depends_on(
                                from,
                                to,
                                "module argument sets a child module variable",
                                &name,
                            ));
                        }
                    }
                }
            }
            if let Some(reads) = parsed {
                // References are in source order. A nested block and its
                // enclosing block both depend on reads inside that span.
                let first = reads.partition_point(|r| r.offset < from.source_start_byte);
                for read in reads[first..]
                    .iter()
                    .take_while(|r| r.offset < from.source_end_byte)
                {
                    let output = sources
                        .get(read.to.id.as_str())
                        .and_then(|child| lookup(child, &format!("output.{}", read.output?)));
                    emit_reference(from, read.to, output, &read.detail, &mut emitted, emit);
                }
                continue;
            }
            // Preserve the existing reader for non-Terraform HCL only.
            let Some(text) = body(i, from) else {
                continue;
            };
            for token in REF.find_iter(&text) {
                let mut key = token.as_str();
                while let Some((parent, _)) = key.rsplit_once('.') {
                    if let Some(to) = lookup(dir, key) {
                        let output = module_output(&sources, to, key, &text[token.start()..])
                            .and_then(|(child, name)| lookup(child, &format!("output.{name}")));
                        emit_reference(from, to, output, token.as_str(), &mut emitted, emit);
                        break;
                    }
                    key = parent;
                }
            }
        }
    }
}

fn emit_reference<'a>(
    from: &Symbol,
    to: &'a Symbol,
    output: Option<&'a Symbol>,
    detail: &str,
    emitted: &mut HashSet<&'a String>,
    emit: &mut dyn FnMut(Relation),
) {
    if from.id != to.id && emitted.insert(&to.id) {
        emit(depends_on(
            from,
            to,
            "block references another block",
            detail,
        ));
    }
    if let Some(output) = output {
        if emitted.insert(&output.id) {
            emit(depends_on(
                from,
                output,
                "module reference reads a child module output",
                detail,
            ));
        }
    }
}

struct BlockRead<'a> {
    offset: usize,
    to: &'a Symbol,
    output: Option<&'a str>,
    detail: String,
}

/// Resolve each Terraform traversal once. Record the block target even
/// for whole-object references and emit distinct attribute dependencies
/// for named fields, including fields supplied by a provider.
fn terraform_dependencies<'a>(
    files: &[&'a File],
    lookup: &impl Fn(&str, &str) -> Option<&'a Symbol>,
    emit: &mut dyn FnMut(Relation),
) -> HashMap<&'a str, Vec<BlockRead<'a>>> {
    use crate::syntax::hcl::TraversalTarget;
    fn address(s: &Symbol) -> &str {
        s.qualified_name
            .strip_prefix("resource.")
            .unwrap_or(&s.qualified_name)
    }
    // Plain HCL in the same directory must neither supply nor obscure a target.
    let mut resources: HashMap<(&str, &str), Option<&Symbol>> = HashMap::new();
    let mut incomplete = Vec::new();
    let mut reads = Vec::new();
    let mut blocks = HashMap::new();
    for f in files.iter().filter(|f| f.path.ends_with(".tf")) {
        // Even an empty or invalid Terraform file must not fall back to text.
        blocks.insert(f.path.as_str(), Vec::new());
        let facts = crate::syntax::hcl::terraform(f);
        if !is_override(&f.path) {
            let dir = module_dir(&f.path);
            incomplete.extend(facts.incomplete_resources.into_iter().map(|key| (dir, key)));
            for s in facts.resources.into_iter().filter_map(|i| f.symbols.get(i)) {
                resources
                    .entry((dir, address(s)))
                    .and_modify(|t| *t = None)
                    .or_insert(Some(s));
            }
        }
        reads.extend(facts.reads.into_iter().map(|read| (f, read)));
    }
    // Apply these after indexing so file order cannot hide a duplicate.
    for (dir, key) in &incomplete {
        resources.remove(&(*dir, key.as_str()));
    }
    let mut seen = HashSet::new();
    for (file, read) in reads {
        let Some(from) = file.symbols.get(read.from) else {
            continue;
        };
        let attribute = read
            .attribute
            .and_then(|range| std::str::from_utf8(file.content.get(range)?).ok());
        let dir = module_dir(&from.file_path);
        let Some(blocks) = blocks.get_mut(from.file_path.as_str()) else {
            continue;
        };
        let (key, via_self) = match &read.target {
            TraversalTarget::Block(key) => {
                if let Some(to) =
                    lookup(dir, key).filter(|s| !s.qualified_name.starts_with("resource."))
                {
                    blocks.push(BlockRead {
                        offset: read.offset,
                        to,
                        output: attribute,
                        detail: read.detail,
                    });
                }
                continue;
            }
            TraversalTarget::Resource(name) => (name.as_str(), false),
            TraversalTarget::SelfObject => (address(from), true),
        };
        let Some(&Some(to)) = resources.get(&(dir, key)) else {
            continue;
        };
        // An override and its original declaration have different file
        // IDs but represent the same instance in this module.
        if (from.qualified_name == to.qualified_name) != via_self {
            continue;
        }
        if !via_self {
            blocks.push(BlockRead {
                offset: read.offset,
                to,
                output: None,
                detail: read.detail,
            });
        }
        let Some(name) = attribute else {
            continue;
        };
        let detail = format!("{key}.{name}");
        if !seen.insert((&from.id, detail.clone())) {
            continue;
        }
        let module = if dir.is_empty() { "." } else { dir };
        emit(Relation {
            from_id: from.id.clone(),
            to_id: format!("external:config:terraform:attribute:{module}:{detail}"),
            kind: "RESOURCE_DEPENDS_ON".into(),
            confidence: 0.9,
            reason: "Terraform reference reads an attribute".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "config".into(),
            evidence: vec![Evidence::new(
                "terraform_attribute",
                &from.file_path,
                read.start,
                read.end,
                &detail,
            )],
            ..Default::default()
        });
    }
    blocks
}

/// For a `module.NAME` target reached from `module.NAME.OUT` or an
/// instance such as `module.NAME[0].OUT`, the child module directory and
/// output name. `text` starts at the reference.
fn module_output<'a>(
    sources: &'a HashMap<&str, String>,
    target: &Symbol,
    key: &str,
    text: &'a str,
) -> Option<(&'a str, &'a str)> {
    static OUTPUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\[[^\]\n]*\])*\.([A-Za-z_][A-Za-z0-9_-]*)"));
    let child = sources.get(target.id.as_str())?;
    let rest = text.strip_prefix(key)?;
    Some((child, OUTPUT.captures(rest)?.get(1)?.as_str()))
}

pub fn configs(file: &File, emit: &mut dyn FnMut(Relation)) {
    for s in file.symbols.iter().filter(|s| s.kind == "block") {
        emit(Relation {
            from_id: s.id.clone(),
            to_id: format!("external:config:{}", reference(&s.qualified_name)),
            kind: "CONFIGURES".into(),
            confidence: 0.9,
            reason: "HCL block declares configurable infrastructure".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "config".into(),
            evidence: vec![Evidence::symbol(
                "hcl_block",
                s,
                &reference(&s.qualified_name),
            )],
            ..Default::default()
        });
    }
}

#[test]
fn hcl_phase1_condition_operand_is_read_by_each_enclosing_block() {
    // HashiCorp hclsyntax.Expr.Variables includes the right side of each
    // comparison, even where the first operand already has a traversal.
    let src = br#"variable "input" {}
variable "minimum" {}
resource "test_resource" "example" {
  lifecycle {
    postcondition {
      condition = length(self.id) >= var.minimum
      error_message = "short"
    }
  }
}
check "example" {
  assert {
    condition = test_resource.example.value != var.input
    error_message = "different"
  }
}
"#;
    let mut inv = Inventory {
        full: true,
        key: "repo".into(),
        files: vec![File {
            path: "main.tf".into(),
            id: "repo:file:main.tf".into(),
            language: "HCL".into(),
            content: src.to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut reads = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "RESOURCE_DEPENDS_ON" && r.to_id.contains(":variable.") {
            assert_eq!(r.confidence, 0.85);
            assert_eq!(r.resolution, "exact");
            let from = inv.files[0]
                .symbols
                .iter()
                .find(|s| s.id == r.from_id)
                .unwrap();
            reads.push((from.qualified_name.clone(), r.evidence[0].detail.clone()));
        }
    });
    reads.sort_unstable();
    assert_eq!(
        reads,
        [
            ("assert", "var.input"),
            ("check.example", "var.input"),
            ("lifecycle", "var.minimum"),
            ("postcondition", "var.minimum"),
            ("resource.test_resource.example", "var.minimum"),
        ]
        .map(|(from, detail)| (from.into(), detail.into()))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &str, text: &str) -> File {
        let mut file = File {
            path: path.into(),
            language: "HCL".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        let parsed = crate::syntax::parse(path, "HCL", text.as_bytes());
        file.symbols = crate::symbols::records("test", &file, parsed.entities);
        file
    }

    fn edges(files: Vec<File>) -> Vec<(String, String, String)> {
        let inv = Inventory {
            files,
            ..Default::default()
        };
        let name = |id: &str| id.trim_start_matches("test:HCL:").replace(":block:", ":");
        let mut out = Vec::new();
        resolve(&inv, &mut |e| {
            out.push((name(&e.from_id), name(&e.to_id), e.reason));
        });
        out
    }

    fn pairs(files: Vec<File>) -> Vec<(String, String)> {
        edges(files).into_iter().map(|(f, t, _)| (f, t)).collect()
    }

    fn attribute_reads(files: Vec<File>) -> Vec<(String, String, usize)> {
        let inv = Inventory {
            files,
            ..Default::default()
        };
        let mut reads = Vec::new();
        resolve(&inv, &mut |e| {
            if let Some(target) = e.to_id.strip_prefix("external:config:terraform:attribute:") {
                assert_eq!(e.kind, "RESOURCE_DEPENDS_ON");
                assert_eq!(e.target_kind, "config");
                assert_eq!(e.evidence[0].kind, "terraform_attribute");
                reads.push((e.from_id, target.into(), e.evidence[0].start_line));
            }
        });
        reads
    }

    #[test]
    fn terraform_reads_named_attributes_in_the_same_module() {
        let reads = attribute_reads(vec![
            fixture(
                "net/nodes.tf",
                "resource \"node\" \"api\" {}\ndata \"node\" \"lookup\" {}\n",
            ),
            fixture(
                "net/use.tf",
                r#"output "endpoint" {
  value = [
    node.api[0].host,
    "${data.node.lookup.port}",
    node.api[*].tags.Name,
    node.api[each.key].host,
    node.api.id,
  ]
}
"#,
            ),
            fixture("other/nodes.tf", "resource \"node\" \"api\" {}\n"),
            fixture("net/example.hcl", "resource \"node\" \"api\" {}\n"),
        ]);
        let owner = "test:HCL:net/use.tf:block:output.endpoint";
        assert_eq!(
            reads,
            [
                (owner.into(), "net:node.api.host".into(), 3),
                (owner.into(), "net:data.node.lookup.port".into(), 4),
                (owner.into(), "net:node.api.tags".into(), 5),
                (owner.into(), "net:node.api.id".into(), 7),
            ]
        );
    }

    #[test]
    fn terraform_partial_bodies_keep_incoming_and_outgoing_dependencies() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                r#"variable "region" {}
module "child" { source = "./module" }
data "image" "base" { broken = (2 + ) }
resource "node" "api" {
  region = var.region
  broken = (2 + )
  image = data.image.base.id
  label = module.child.name
}
output "read" { value = resource.node.api.id }
"#,
            ),
            fixture("module/main.tf", "output \"name\" { value = \"ok\" }\n"),
        ]);
        let owner = "main.tf:resource.node.api";
        let reader = "main.tf:output.read";
        assert_eq!(
            got,
            own(&[
                (
                    owner,
                    "external:config:terraform:attribute:.:data.image.base.id"
                ),
                (reader, "external:config:terraform:attribute:.:node.api.id"),
                (owner, "main.tf:variable.region"),
                (owner, "main.tf:data.image.base"),
                (owner, "main.tf:module.child"),
                (owner, "module/main.tf:output.name"),
                (reader, owner),
            ])
        );
    }

    #[test]
    fn terraform_partial_declarations_still_make_addresses_ambiguous() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                r#"resource "node" "api" {}
resource "node" "ok" {}
output "ambiguous" { value = node.api.id }
output "known" { value = node.ok.id }
"#,
            ),
            fixture(
                "duplicate.tf",
                r#"resource "node" "api" {
  field = node.ok.name
  broken = (2 + )
}
"#,
            ),
        ]);
        let duplicate = "duplicate.tf:resource.node.api";
        let known = "main.tf:output.known";
        assert_eq!(
            got,
            own(&[
                (
                    duplicate,
                    "external:config:terraform:attribute:.:node.ok.name"
                ),
                (known, "external:config:terraform:attribute:.:node.ok.id"),
                (duplicate, "main.tf:resource.node.ok"),
                (known, "main.tf:resource.node.ok"),
            ])
        );
    }

    #[test]
    fn terraform_recovery_requires_intact_headers_and_complete_reads() {
        let got = pairs(vec![fixture(
            "main.tf",
            r#"variable "region" {}
resource "node" @ "bad" { value = var.region }
output "invalid" { value = node.bad.id }
resource "node" "api" {}
resource "node" "other" {}
resource "thing" "use" {
  before = var.region
  missing = node.other[]
  broken = (node.other.id + )
  after = node.api.host
  partial = node.other[
}
"#,
        )]);
        let owner = "main.tf:resource.thing.use";
        assert_eq!(
            got,
            own(&[
                (owner, "external:config:terraform:attribute:.:node.api.host"),
                (owner, "main.tf:variable.region"),
                (owner, "main.tf:resource.node.api"),
            ])
        );
    }

    #[test]
    fn terraform_comments_do_not_hide_unfinished_selectors() {
        let owner = "main.tf:resource.client.view";
        for suffix in ["/* c */ [", "/* c */ /* d */ [", "/* c\n d */ ["] {
            let src = format!(
                r#"resource "box" "a" {{}}
resource "box" "ok" {{}}
resource "client" "view" {{
  control = box.ok.name /* c */ [0]
  value = box.a.id {suffix}
}}
"#
            );
            assert_eq!(
                pairs(vec![fixture("main.tf", &src)]),
                own(&[
                    (owner, "external:config:terraform:attribute:.:box.ok.name"),
                    (owner, "main.tf:resource.box.ok"),
                ]),
                "{suffix}"
            );
        }
    }

    #[test]
    fn terraform_recovered_headers_withhold_only_the_ambiguous_address() {
        let src = r#"resource "box" "a" {}
data "box" "a" {}
output "read" { value = [box.a.id, resource.box.a.id, data.box.a.id] }
"#;
        let reader = "main.tf:output.read";
        // An invalid token can leave just a header under ERROR, with no
        // block symbol. Check either file order and both namespaces.
        for (path, header, unique) in [
            ("other.tf", "resource", "data.box.a"),
            ("first.tf", "data", "resource.box.a"),
        ] {
            let other = format!("{header} \"box\" \"a\" {{\n  bad = @\n}}\n");
            let key = unique.strip_prefix("resource.").unwrap_or(unique);
            assert_eq!(
                pairs(vec![fixture("main.tf", src), fixture(path, &other)]),
                own(&[
                    (
                        reader,
                        &format!("external:config:terraform:attribute:.:{key}.id")
                    ),
                    (reader, &format!("main.tf:{unique}")),
                ]),
                "{header}"
            );
        }
    }

    #[test]
    fn terraform_root_error_preserves_blocks_before_the_damaged_header() {
        let reader = "main.tf:output.read";
        let inner = "other.tf:output.inner";
        let got = pairs(vec![
            fixture(
                "main.tf",
                r#"resource "box" "a" {}
output "read" { value = [box.a.id, box.ok.name] }
"#,
            ),
            fixture(
                "other.tf",
                r#"resource "box" "ok" {}
output "inner" { value = box.ok.name }
resource "box" "a" {
  bad = @
}
"#,
            ),
        ]);
        let name = "external:config:terraform:attribute:.:box.ok.name";
        let target = "other.tf:resource.box.ok";
        assert_eq!(
            got,
            own(&[
                (reader, name),
                (inner, name),
                (reader, target),
                (inner, target)
            ])
        );
    }

    #[test]
    fn terraform_recovered_headers_require_a_top_level_declaration_in_the_module() {
        let src = r#"resource "box" "a" {}
output "read" { value = box.a.id }
"#;
        let duplicate = r#"resource "box" "a" { bad = @ }"#;
        let nested = "resource \"wrapper\" \"outer\" {\n  resource \"box\" \"a\" {}\n  bad = @\n}";
        let reader = "main.tf:output.read";
        let main = || fixture("main.tf", src);
        assert_eq!(
            pairs(vec![
                main(),
                fixture("child/other.tf", duplicate),
                fixture("local_override.tf", duplicate),
                fixture("other.hcl", duplicate),
                fixture("nested.tf", nested),
                fixture("invalid.tf", r#"resource "box" @ "a" { bad = @ }"#),
            ]),
            own(&[
                (reader, "external:config:terraform:attribute:.:box.a.id"),
                (reader, "main.tf:resource.box.a"),
            ])
        );
        // Recovery may place the error beside a valid top-level body.
        let trailing = "resource \"box\" \"ok\" {}\nresource /* c */ box \"a\" { bad = @ }\n";
        assert!(pairs(vec![main(), fixture("other.tf", trailing)]).is_empty());
    }

    #[test]
    fn terraform_incomplete_iterator_only_keeps_outer_reads() {
        let got = pairs(vec![fixture(
            "main.tf",
            r#"resource "node" "api" {}
resource "item" "real" {}
resource "thing" "use" {
  dynamic "tag" {
    for_each = item.real.items
    iterator = (node + )
    labels = [node.api.label]
    content { value = node.api.shadow }
  }
  other = item.real.id
}
"#,
        )]);
        let owner = "main.tf:resource.thing.use";
        assert_eq!(
            got,
            own(&[
                (
                    owner,
                    "external:config:terraform:attribute:.:item.real.items"
                ),
                (owner, "external:config:terraform:attribute:.:item.real.id"),
                (owner, "main.tf:resource.item.real"),
                ("main.tf:dynamic.tag", "main.tf:resource.item.real"),
            ])
        );
    }

    #[test]
    fn terraform_requires_top_level_resource_labels_and_a_resource_root() {
        let reads = attribute_reads(vec![fixture(
            "main.tf",
            r#"resource "node.api" {}
resource "var" "cfg" {}
resource "service" "wrapper" {
  resource "node" "nested" {}
}
resource "node" "real" {}
output "names" {
  value = [node.api.fake, node.nested.fake, var.cfg.fake, (node.real).name]
}
"#,
        )]);
        assert_eq!(
            reads,
            [(
                "test:HCL:main.tf:block:output.names".into(),
                ".:node.real.name".into(),
                8
            )]
        );
    }

    #[test]
    fn terraform_iterators_bind_only_inside_their_scope() {
        let reads = attribute_reads(vec![fixture(
            "main.tf",
            r#"resource "node" "api" {}
resource "service" "example" {
  dynamic "node" {
    for_each = node.api.zones
    content { name = node.api.shadow }
  }
  dynamic "route" {
    iterator = node
    for_each = node.api.routes
    labels = [node.api.label]
    content { path = node.api.path }
  }
  dynamic node {
    for_each = node.api.inputs
    labels = [node.api.unquoted_label]
    content { name = node.api.unquoted }
  }
  dynamic "item" {
    iterator = (node)
    for_each = node.api.items
    content { name = node.api.grouped }
  }
  lifecycle { ignore_changes = [node.api.relative] }
  names = [for node in node.api.names : node.api.name]
  paths = "%{ for node in node.api.paths }${node.api.value}%{ endfor }"
  active = node.api.enabled
}
"#,
        )]);
        let fields: Vec<_> = reads.iter().map(|(_, name, _)| name.as_str()).collect();
        assert_eq!(
            fields,
            [
                ".:node.api.zones",
                ".:node.api.routes",
                ".:node.api.inputs",
                ".:node.api.items",
                ".:node.api.names",
                ".:node.api.paths",
                ".:node.api.enabled",
            ]
        );
    }

    #[test]
    fn terraform_explicit_resource_addresses_share_attribute_identity() {
        let reads = attribute_reads(vec![fixture(
            "main.tf",
            r#"resource "node" "api" {}
output "short" { value = node.api.id }
output "qualified" { value = resource.node.api.id }
output "both" {
  value = [resource.node.api[0].id, node.api.id, resource.node.api[*].host]
}
output "unknown" { value = resource.node.missing.id }
"#,
        )]);
        assert_eq!(
            reads,
            [
                (
                    "test:HCL:main.tf:block:output.short".into(),
                    ".:node.api.id".into(),
                    2
                ),
                (
                    "test:HCL:main.tf:block:output.qualified".into(),
                    ".:node.api.id".into(),
                    3
                ),
                (
                    "test:HCL:main.tf:block:output.both".into(),
                    ".:node.api.id".into(),
                    5
                ),
                (
                    "test:HCL:main.tf:block:output.both".into(),
                    ".:node.api.host".into(),
                    5
                ),
            ]
        );
    }

    #[test]
    fn terraform_scope_controls_block_and_attribute_dependencies_together() {
        let got = pairs(vec![fixture(
            "main.tf",
            r#"resource "node" "api" {}
output "explicit" { value = resource.node.api.id }
output "whole" { value = resource.node.api }
output "shadow" { value = [for node in [] : node.api.value] }
output "literal" { value = "node.api.literal" }
output "escaped" { value = "$${node.api.escaped}" }
output "comment" {
  # node.api.comment
  value = null
}
resource "service" "example" {
  dynamic node {
    for_each = []
    content { name = node.api.name }
  }
}
output "real" { value = "${node.api.host}" }
"#,
        )]);
        let block = "main.tf:resource.node.api";
        assert_eq!(
            got,
            own(&[
                (
                    "main.tf:output.explicit",
                    "external:config:terraform:attribute:.:node.api.id"
                ),
                (
                    "main.tf:output.real",
                    "external:config:terraform:attribute:.:node.api.host"
                ),
                ("main.tf:output.explicit", block),
                ("main.tf:output.whole", block),
                ("main.tf:output.real", block),
            ])
        );
    }

    #[test]
    fn terraform_nested_blocks_keep_real_reads_and_exclude_iterator_bindings() {
        let got = pairs(vec![fixture(
            "main.tf",
            r#"resource "node" "api" {}
resource "item" "base" {}
resource "service" "app" {
  dynamic "tag" {
    for_each = node.api.inputs
    iterator = (node)
    content {
      value = node.api.shadow
      key = resource.item.base.id
    }
  }
}
"#,
        )]);
        let service = "main.tf:resource.service.app";
        let dynamic = "main.tf:dynamic.tag";
        let node = "main.tf:resource.node.api";
        let item = "main.tf:resource.item.base";
        assert_eq!(
            got,
            own(&[
                (
                    service,
                    "external:config:terraform:attribute:.:node.api.inputs"
                ),
                (
                    service,
                    "external:config:terraform:attribute:.:item.base.id"
                ),
                (service, node),
                (service, item),
                (dynamic, node),
                (dynamic, item),
                ("main.tf:content", item),
            ])
        );
    }

    #[test]
    fn terraform_override_self_requires_a_unique_original_in_the_module() {
        let got = pairs(vec![
            fixture(
                "net/main.tf",
                r#"resource "node" "api" {}
data "node" "query" {}
resource "node" "dup" {}
"#,
            ),
            fixture("net/duplicate.tf", "resource \"node\" \"dup\" {}\n"),
            fixture("other/main.tf", "resource \"node\" \"absent\" {}\n"),
            fixture(
                "net/override.tf",
                r#"resource "node" "api" {
  connection { host = self.host }
  lifecycle { postcondition { condition = self.id != "" } }
}
resource "node" "absent" { connection { host = self.bad } }
resource "node" "dup" { connection { host = self.ambiguous } }
"#,
            ),
            fixture(
                "net/dev_override.tf",
                r#"data "node" "query" {
  lifecycle { postcondition { condition = self.ready } }
}
"#,
            ),
        ]);
        let owner = "net/override.tf:resource.node.api";
        assert_eq!(
            got,
            own(&[
                (
                    "net/dev_override.tf:data.node.query",
                    "external:config:terraform:attribute:net:data.node.query.ready"
                ),
                (
                    owner,
                    "external:config:terraform:attribute:net:node.api.host"
                ),
                (owner, "external:config:terraform:attribute:net:node.api.id"),
            ])
        );
    }

    #[test]
    fn terraform_self_reads_require_an_instance_scope() {
        let reads = attribute_reads(vec![fixture(
            "net/main.tf",
            r#"resource "node" "api" {
  ordinary = self.unknown
  lifecycle {
    precondition { condition = self.pre }
    postcondition {
      condition = self.id != ""
      error_message = "Bad ${self.name}"
    }
  }
  connection { host = self.host }
  provisioner "local-exec" {
    command = self.command
    connection { host = self.address }
  }
}
data "node" "report" {
  lifecycle { postcondition { condition = self.ok } }
  connection { host = self.invalid }
}
output "outside" { value = self.id }
"#,
        )]);
        let owner = "test:HCL:net/main.tf:block:resource.node.api";
        assert_eq!(
            reads,
            [
                (owner.into(), "net:node.api.id".into(), 6),
                (owner.into(), "net:node.api.name".into(), 7),
                (owner.into(), "net:node.api.host".into(), 10),
                (owner.into(), "net:node.api.command".into(), 12),
                (owner.into(), "net:node.api.address".into(), 13),
                (
                    "test:HCL:net/main.tf:block:data.node.report".into(),
                    "net:data.node.report.ok".into(),
                    17
                ),
            ]
        );
    }

    #[test]
    fn terraform_skips_text_shadows_and_unknown_targets() {
        let reads = attribute_reads(vec![
            fixture(
                "main.tf",
                r#"resource "node" "api" {}
resource "node" "dup" {}
output "names" {
  # node.api.comment
  value = [
    "node.api.literal",
    "$${node.api.escaped}",
    [for node in [] : node.api.shadow],
    node.dup.id, node.missing.id, node.foreign.id, node.plain.id,
    node.api, node.api["instance"], node.api.real,
  ]
}
"#,
            ),
            fixture("other.tf", "resource \"node\" \"dup\" {}\n"),
            fixture("child/main.tf", "resource \"node\" \"foreign\" {}\n"),
            fixture(
                "other.hcl",
                "resource \"node\" \"plain\" {}\noutput \"x\" { value = node.api.host }\n",
            ),
        ]);
        assert_eq!(
            reads,
            [(
                "test:HCL:main.tf:block:output.names".into(),
                ".:node.api.real".into(),
                10
            )]
        );
    }

    fn own(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(f, t)| (f.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn references_stay_inside_their_module() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "variable \"cidr\" {}\nvariable \"rootonly\" {}\nresource \"aws_vpc\" \"v\" {\n  cidr_block = var.cidr\n}\n",
            ),
            fixture(
                "modules/net/main.tf",
                "variable \"cidr\" {}\nvariable \"netonly\" {}\nresource \"aws_subnet\" \"s\" {\n  cidr_block = var.cidr\n  tags = { n = var.netonly }\n}\n",
            ),
            fixture(
                "modules/db/main.tf",
                "variable \"cidr\" {}\nresource \"aws_db\" \"d\" {\n  x = var.cidr\n  y = aws_subnet.s.id\n}\n",
            ),
        ]);
        assert_eq!(
            got,
            own(&[
                ("main.tf:resource.aws_vpc.v", "main.tf:variable.cidr"),
                (
                    "modules/db/main.tf:resource.aws_db.d",
                    "modules/db/main.tf:variable.cidr"
                ),
                (
                    "modules/net/main.tf:resource.aws_subnet.s",
                    "modules/net/main.tf:variable.cidr"
                ),
                (
                    "modules/net/main.tf:resource.aws_subnet.s",
                    "modules/net/main.tf:variable.netonly"
                ),
            ])
        );
    }

    #[test]
    fn files_in_one_directory_share_a_module() {
        let got = pairs(vec![
            fixture("net/variables.tf", "variable \"cidr\" {}\n"),
            fixture(
                "net/main.tf",
                "resource \"aws_subnet\" \"s\" {\n  cidr_block = var.cidr\n}\n",
            ),
            fixture("other/main.tf", "variable \"cidr\" {}\n"),
        ]);
        assert_eq!(
            got,
            own(&[(
                "net/main.tf:resource.aws_subnet.s",
                "net/variables.tf:variable.cidr"
            )])
        );
    }

    #[test]
    fn locals_resolve_to_the_declaring_block_in_the_same_module() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "locals {\n  # not a block {\n  name = \"x\" // {\n  tags = {\n    nested = 1\n  }\n}\nresource \"a\" \"b\" {\n  n = local.name\n  t = local.tags.nested\n  m = local.nested\n}\n",
            ),
            fixture(
                "child/main.tf",
                "locals {\n  nested = 2\n}\nresource \"c\" \"d\" {\n  n = local.name\n  m = local.nested\n}\n",
            ),
        ]);
        assert_eq!(
            got,
            own(&[
                ("child/main.tf:resource.c.d", "child/main.tf:locals"),
                ("main.tf:resource.a.b", "main.tf:locals"),
            ])
        );
    }

    #[test]
    fn local_module_sources_link_arguments_and_outputs() {
        let got = edges(vec![
            fixture(
                "main.tf",
                "variable \"cidr\" {}\nmodule \"net\" {\n  source = \"./modules/net\"\n  count  = 1\n  cidr   = var.cidr\n  extra  = 1\n}\nresource \"aws_vpc\" \"v\" {\n  subnet = module.net.subnet_id\n  other  = module.net.missing\n}\n",
            ),
            fixture(
                "modules/net/main.tf",
                "variable \"cidr\" {}\nvariable \"count\" {}\nresource \"aws_subnet\" \"s\" {\n  cidr_block = var.cidr\n}\noutput \"subnet_id\" {\n  value = aws_subnet.s.id\n}\n",
            ),
        ]);
        let want = [
            (
                "modules/net/main.tf:output.subnet_id",
                "external:config:terraform:attribute:modules/net:aws_subnet.s.id",
                "Terraform reference reads an attribute",
            ),
            (
                "main.tf:module.net",
                "modules/net/main.tf:variable.cidr",
                "module argument sets a child module variable",
            ),
            (
                "main.tf:module.net",
                "main.tf:variable.cidr",
                "block references another block",
            ),
            (
                "main.tf:resource.aws_vpc.v",
                "main.tf:module.net",
                "block references another block",
            ),
            (
                "main.tf:resource.aws_vpc.v",
                "modules/net/main.tf:output.subnet_id",
                "module reference reads a child module output",
            ),
            (
                "modules/net/main.tf:resource.aws_subnet.s",
                "modules/net/main.tf:variable.cidr",
                "block references another block",
            ),
            (
                "modules/net/main.tf:output.subnet_id",
                "modules/net/main.tf:resource.aws_subnet.s",
                "block references another block",
            ),
        ];
        let want: Vec<_> = want
            .iter()
            .map(|(f, t, r)| (f.to_string(), t.to_string(), r.to_string()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn remote_and_escaping_module_sources_do_not_link() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "module \"reg\" {\n  source = \"hashicorp/consul/aws\"\n  cidr   = 1\n}\nmodule \"up\" {\n  source = \"../../net\"\n  cidr   = 1\n}\nresource \"a\" \"b\" {\n  x = module.reg.subnet_id\n}\n",
            ),
            fixture(
                "hashicorp/consul/aws/main.tf",
                "variable \"cidr\" {}\noutput \"subnet_id\" {\n  value = 1\n}\n",
            ),
            fixture("net/main.tf", "variable \"cidr\" {}\n"),
        ]);
        assert_eq!(got, own(&[("main.tf:resource.a.b", "main.tf:module.reg")]));
    }

    #[test]
    fn parent_relative_module_source_resolves() {
        assert_eq!(
            module_source("envs/prod", "../../modules/net"),
            Some("modules/net".into())
        );
        assert_eq!(module_source("", "./net/"), Some("net".into()));
        assert_eq!(module_source("", "../net"), None);
        assert_eq!(module_source("", "git::https://x/y.git"), None);
    }

    #[test]
    fn duplicate_names_in_one_module_are_ambiguous() {
        let got = pairs(vec![
            fixture("a.tf", "variable \"cidr\" {}\n"),
            fixture(
                "b.tf",
                "variable \"cidr\" {}\nresource \"r\" \"s\" {\n  x = var.cidr\n}\n",
            ),
        ]);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn single_line_blocks_and_commented_sources_declare_attributes() {
        let got = edges(vec![
            fixture(
                "main.tf",
                "locals { name = \"x\" }\nmodule \"net\" {\n  source = \"./net\" # networking\n  cidr   = local.name\n}\nmodule \"db\" { source = \"./db\" }\nresource \"a\" \"b\" {\n  n = module.db.id\n}\n",
            ),
            fixture("net/main.tf", "variable \"cidr\" {}\n"),
            fixture("db/main.tf", "output \"id\" {\n  value = 1\n}\n"),
        ]);
        let want = [
            (
                "main.tf:module.net",
                "net/main.tf:variable.cidr",
                "module argument sets a child module variable",
            ),
            (
                "main.tf:module.net",
                "main.tf:locals",
                "block references another block",
            ),
            (
                "main.tf:resource.a.b",
                "main.tf:module.db",
                "block references another block",
            ),
            (
                "main.tf:resource.a.b",
                "db/main.tf:output.id",
                "module reference reads a child module output",
            ),
        ];
        let want: Vec<_> = want
            .iter()
            .map(|(f, t, r)| (f.to_string(), t.to_string(), r.to_string()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn heredoc_and_string_lines_are_not_locals() {
        let attrs = attributes(
            "locals {\n  script = <<-EOT\n    PORT=80\n    }\n  EOT\n  msg = \"a { b\"\n  /* c = 1 { */\n  real = 1\n}",
        );
        let names: Vec<_> = attrs.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["script", "msg", "real"]);
    }

    #[test]
    fn indexed_module_instances_reach_child_outputs() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "module \"net\" {\n  source = \"./net\"\n  count  = 2\n}\nresource \"a\" \"b\" {\n  x = module.net[0].subnet_id\n  y = module.net[\"prod\"].other\n}\n",
            ),
            fixture(
                "net/main.tf",
                "output \"subnet_id\" {\n  value = 1\n}\noutput \"other\" {\n  value = 2\n}\n",
            ),
        ]);
        assert_eq!(
            got,
            own(&[
                ("main.tf:resource.a.b", "main.tf:module.net"),
                ("main.tf:resource.a.b", "net/main.tf:output.subnet_id"),
                ("main.tf:resource.a.b", "net/main.tf:output.other"),
            ])
        );
    }

    #[test]
    fn override_files_do_not_make_names_ambiguous() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "variable \"cidr\" {}\nresource \"r\" \"s\" {\n  x = var.cidr\n}\n",
            ),
            fixture("override.tf", "variable \"cidr\" {\n  default = \"a\"\n}\n"),
            fixture("dev_override.tf", "resource \"r\" \"s\" {\n  y = 1\n}\n"),
        ]);
        assert_eq!(
            got,
            own(&[("main.tf:resource.r.s", "main.tf:variable.cidr")])
        );
    }

    #[test]
    fn overridden_module_source_links_to_no_child() {
        let got = pairs(vec![
            fixture(
                "main.tf",
                "module \"net\" {\n  source = \"./old\"\n  cidr   = 1\n}\nresource \"a\" \"b\" {\n  x = module.net.id\n}\n",
            ),
            fixture("override.tf", "module \"net\" {\n  source = \"./new\"\n}\n"),
            fixture("old/main.tf", "variable \"cidr\" {}\noutput \"id\" {\n  value = 1\n}\n"),
            fixture("new/main.tf", "variable \"cidr\" {}\noutput \"id\" {\n  value = 1\n}\n"),
        ]);
        assert_eq!(got, own(&[("main.tf:resource.a.b", "main.tf:module.net")]));
    }

    #[test]
    fn deeply_nested_templates_do_not_exhaust_the_stack() {
        let depth = 200_000;
        let body = format!(
            "locals {{\n  a = \"{}x{}\"\n  b = 1\n}}",
            "${\"".repeat(depth),
            "\"}".repeat(depth)
        );
        let names: Vec<_> = attributes(&body).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn heredoc_marker_may_contain_hyphens() {
        let body = "locals {\n  script = <<-USER-DATA\n    PORT=80\n  USER-DATA\n  name = \"x\"\n}";
        let names: Vec<_> = attributes(body).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["script", "name"]);
    }

    #[test]
    fn escaped_template_introducers_are_literal_text() {
        let body = "locals {\n  prefix = \"$${\"\n  pct = \"%%{\"\n  name = \"x\"\n}";
        let names: Vec<_> = attributes(body).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["prefix", "pct", "name"]);
    }
}
