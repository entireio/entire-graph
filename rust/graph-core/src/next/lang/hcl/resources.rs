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
