//! HCL declarations. Nested attributes belong to their block. Top-level
//! attributes also occur without any blocks in Terraform variable files.
use super::secrets::{secret_lines, secret_name, secret_text, REDACTED};
use super::*;

pub(super) fn walk(root: Node, src: &[u8]) -> Declarations {
    let mut out = Declarations::default();
    let mut stack = vec![(root, 0, false)];
    while let Some((node, depth, top)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let children = node.children();
        match node.ty() {
            b"block" => {
                let mut name = Vec::new();
                for child in &children {
                    let part = match child.ty() {
                        b"identifier" => trim(child.text(src)),
                        b"string_lit" => child
                            .children()
                            .into_iter()
                            .find(|c| c.ty() == b"template_literal")
                            .map(|c| trim(c.text(src)))
                            .unwrap_or_else(|| {
                                let mut text = trim(child.text(src));
                                while let Some(rest) = text.strip_prefix(b"\"") {
                                    text = rest;
                                }
                                while let Some(rest) = text.strip_suffix(b"\"") {
                                    text = rest;
                                }
                                text
                            }),
                        _ => continue,
                    };
                    if !part.is_empty() {
                        if !name.is_empty() {
                            name.push(b'.');
                        }
                        name.extend_from_slice(part);
                    }
                }
                if !name.is_empty() {
                    out.emit(node, Kind::Block, None, &name, 0);
                }
            }
            b"attribute" if top => {
                if let Some(id) = children.iter().find(|c| c.ty() == b"identifier") {
                    let name = trim(id.text(src));
                    if !name.is_empty() {
                        out.emit(node, Kind::Setting, None, name, 0);
                    }
                }
            }
            _ => {}
        }
        let top_body = depth == 1 && node.ty() == b"body" && root.ty() == b"config_file";
        stack.extend(children.into_iter().rev().map(|n| (n, depth + 1, top_body)));
    }
    out
}

// A block body holds arguments, which can carry passwords or tokens in
// URLs, so the signature is the block header. A top-level attribute is its
// own declaration; its value is kept unless the name looks like a secret,
// a key inside the value does or is computed, or the value holds a
// credential by shape: a URL or DSN with a password, or a provider token.
// Hashes are left as computed so change detection is unaffected.
pub(super) fn adjust(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    match row.kind {
        Kind::Block => {
            if let Some(open) = n.child(b"block_start").filter(|o| o.start() > n.start()) {
                e.signature = normalize(&String::from_utf8_lossy(&src[n.start()..open.start()]))
                    .trim()
                    .to_owned();
            }
        }
        Kind::Setting if secret_name(&e.name) || secret_value(n, src) => {
            e.signature = format!("{} = {REDACTED}", e.name);
        }
        _ => {}
    }
    e
}

// Whether an attribute's value has a secret-named or computed object key at
// any depth, or holds a credential by shape (secrets::secret_text).
fn secret_value(attribute: Node, src: &[u8]) -> bool {
    let Some(value) = attribute
        .children()
        .into_iter()
        .rev()
        .find(|c| c.ty() == b"expression")
    else {
        return false;
    };
    let text = value.text(src);
    if secret_text(text) || secret_lines(&String::from_utf8_lossy(text)) {
        return true;
    }
    let mut stack = vec![(value, 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= LIMIT {
            // Unwalked nesting may hide a key; keep the value out.
            return true;
        }
        let children = node.children();
        if node.ty() == b"object_elem" {
            if let Some(key) = children.first() {
                let key = String::from_utf8_lossy(trim(key.text(src)));
                // A computed key, `(local.name)` or `"${var.name}"`, names
                // nothing the value can be judged by; keep the value out.
                let literal = key.trim_matches('"');
                if secret_name(literal) || !plain_key(&key) {
                    return true;
                }
            }
        }
        stack.extend(children.into_iter().map(|c| (c, depth + 1)));
    }
    false
}

// An identifier or a quoted string without interpolation.
fn plain_key(key: &str) -> bool {
    let ident = |k: &str| {
        !k.is_empty()
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    match key.strip_prefix('"').and_then(|k| k.strip_suffix('"')) {
        Some(inner) => !inner.contains("${") && !inner.contains("%{"),
        None => ident(key),
    }
}

#[derive(Default)]
pub(crate) struct Terraform {
    pub resources: Vec<usize>,
    // A header recovered without a block symbol can only rule out a target.
    pub incomplete_resources: Vec<String>,
    pub reads: Vec<Traversal>,
}

/// A block reference and its optional first attribute come from the same
/// traversal. The offset lets nested blocks keep their own dependencies.
pub(crate) struct Traversal {
    pub from: usize,
    pub target: TraversalTarget,
    pub attribute: Option<std::ops::Range<usize>>,
    pub detail: String,
    pub offset: usize,
    pub start: usize,
    pub end: usize,
}

pub(crate) enum TraversalTarget {
    Resource(String),
    Block(String),
    SelfObject,
}

// A body error does not invalidate the address or remove a competing
// declaration. Require an intact header up to and including the opening brace.
fn intact_header(block: Node) -> bool {
    if !block.has_error() {
        return true;
    }
    for part in block.children() {
        if part.has_error() {
            return false;
        }
        if part.ty() == b"block_start" {
            return true;
        }
    }
    false
}

// ERROR can replace the root, sit beside the body, or be an item in it.
// Only complete items before the damaged header are still top-level.
// A block after its opening brace may be nested in the damaged block.
fn terraform_items(root: Node, src: &[u8], incomplete: &mut Vec<String>) -> Vec<Node> {
    if !root.has_error() {
        return root.child(b"body").map(Node::children).unwrap_or_default();
    }
    let mut items = Vec::new();
    let mut collect = |node: Node| {
        if node.ty() != b"ERROR" {
            items.push(node);
            return;
        }
        let mut parts = node
            .children()
            .into_iter()
            .filter(|n| n.ty() != b"comment")
            .peekable();
        while let Some(item) = parts.next_if(|n| matches!(n.ty(), b"block" | b"attribute")) {
            items.push(item);
        }
        incomplete.extend(recovered_address(parts, src));
    };
    if root.ty() == b"ERROR" {
        collect(root);
    } else {
        for node in root.children() {
            if node.ty() == b"body" {
                node.children().into_iter().for_each(&mut collect);
            } else {
                collect(node);
            }
        }
    }
    items
}

// Require the kind, both labels and the opening brace with no intervening error.
fn recovered_address(parts: impl Iterator<Item = Node>, src: &[u8]) -> Option<String> {
    let mut parts = parts.take_while(|n| !n.has_error());
    let kind = parts.next()?;
    if kind.ty() != b"identifier" {
        return None;
    }
    let prefix = match kind.text(src) {
        b"resource" => "",
        b"data" => "data.",
        _ => return None,
    };
    let mut label = || {
        let part = parts.next()?;
        let value = match part.ty() {
            b"identifier" => part,
            b"string_lit" => part.child(b"template_literal")?,
            _ => return None,
        };
        let name = std::str::from_utf8(value.text(src)).ok()?;
        (!name.is_empty() && !name.contains('.')).then_some(name)
    };
    let ty = label()?;
    let name = label()?;
    (parts.next()?.ty() == b"block_start").then(|| format!("{prefix}{ty}.{name}"))
}

// Recovery can put an unfinished selector beside the attribute or just
// outside its body. Comments can separate the prefix from the error, but
// a newline outside a comment ends the argument.
fn intact_attribute(attr: Node) -> bool {
    if attr.has_error() {
        return false;
    }
    let mut end = unsafe { ts_node_end_point(attr).row };
    for node in [Some(attr), attr.parent()].into_iter().flatten() {
        let mut next = node.sibling(true);
        while let Some(n) = next {
            if unsafe { ts_node_start_point(n).row } != end {
                return true;
            }
            if n.ty() != b"comment" {
                return n.ty() != b"ERROR";
            }
            end = unsafe { ts_node_end_point(n).row };
            next = n.sibling(true);
        }
    }
    true
}

// The host can restore declarations without a tree. Re-read only Terraform
// files here, pairing each top-level block with its exact declaration span.
pub(crate) fn project(file: &mut File, tree: &Tree, _: bool) {
    if file.path.ends_with(".tf") {
        let facts = from_tree(file, tree);
        file.project(crate::next::Projection::Terraform(std::sync::Mutex::new(
            Some(Box::new(facts)),
        )));
    }
}

pub(crate) fn terraform(file: &File) -> Terraform {
    if let Some(crate::next::Projection::Terraform(slot)) = file.projection() {
        if let Some(facts) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return *facts;
        }
    }
    let mut parser = Parser::new(unsafe { tree_sitter_hcl() });
    let Some(tree) = parser.parse(&file.content) else {
        return Terraform::default();
    };
    from_tree(file, &tree)
}

// The worker has already published declaration order. Store the ordinal
// and source spans, never a symbol borrow or native tree in the file.
fn from_tree(file: &File, tree: &Tree) -> Terraform {
    let mut facts = Terraform::default();
    let src = file.content.as_slice();
    let root = unsafe { ts_tree_root_node(tree.0) };
    let items = terraform_items(root, src, &mut facts.incomplete_resources);
    let blocks: std::collections::HashMap<_, _> = file
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == "block")
        .map(|(i, s)| ((s.source_start_byte, s.source_end_byte), i))
        .collect();
    for block in items
        .into_iter()
        .filter(|n| n.ty() == b"block" && intact_header(*n))
    {
        let Some(&from) = blocks.get(&(block.start(), block.end())) else {
            continue;
        };
        // A single dotted label can have the same flattened symbol name
        // as two labels. Only the top-level two-label form is a target.
        let owner = identifier(block, src);
        if matches!(owner, Some(b"resource" | b"data")) {
            let parts = block
                .children()
                .into_iter()
                .filter(|c| matches!(c.ty(), b"identifier" | b"string_lit"));
            if parts.count() != 3 || file.symbols[from].qualified_name.split('.').count() != 3 {
                continue;
            }
            facts.resources.push(from);
        }
        if file.skip {
            continue;
        }
        let Some(body) = block.child(b"body") else {
            continue;
        };
        // Only these block contexts bind self to the enclosing instance.
        #[derive(Clone, Copy)]
        enum Scope {
            Top,
            Lifecycle,
            Provisioner,
            Instance,
            Dynamic { known_iterator: bool },
            Other,
        }
        let recovering = block.has_error();
        let mut stack = vec![(body, 0, Scope::Top)];
        let mut bound = Vec::<(&[u8], std::ops::Range<usize>)>::new();
        while let Some((node, depth, mut scope)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            bound.retain(|(_, scope)| node.start() < scope.end);
            match node.ty() {
                b"ERROR" => continue,
                b"attribute" if recovering && !intact_attribute(node) => continue,
                b"block" if !intact_header(node) => continue,
                b"for_tuple_expr" | b"for_object_expr" | b"template_for" => {
                    // The collection is evaluated before the loop binds its names.
                    if let Some(intro) = node
                        .child(b"for_intro")
                        .or_else(|| node.child(b"template_for_start"))
                    {
                        for id in intro
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"identifier")
                        {
                            bound.push((id.text(src), intro.end()..node.end()));
                        }
                    }
                }
                b"block" => {
                    scope = match (scope, identifier(node, src)) {
                        (Scope::Top, Some(b"lifecycle"))
                            if matches!(owner, Some(b"resource" | b"data")) =>
                        {
                            Scope::Lifecycle
                        }
                        (Scope::Lifecycle, Some(b"postcondition")) => Scope::Instance,
                        (Scope::Top, Some(b"provisioner")) if owner == Some(b"resource") => {
                            Scope::Provisioner
                        }
                        (Scope::Top | Scope::Provisioner, Some(b"connection"))
                            if owner == Some(b"resource") =>
                        {
                            Scope::Instance
                        }
                        (
                            Scope::Dynamic {
                                known_iterator: false,
                            },
                            Some(b"content"),
                        ) => continue,
                        (_, Some(b"dynamic")) => Scope::Dynamic {
                            known_iterator: dynamic_scope(node, src, &mut bound),
                        },
                        _ => Scope::Other,
                    };
                }
                // Relative paths and iterator declarations do not read resources.
                b"attribute" => match (scope, identifier(node, src)) {
                    (Scope::Lifecycle, Some(b"ignore_changes"))
                    | (Scope::Dynamic { .. }, Some(b"iterator"))
                    | (
                        Scope::Dynamic {
                            known_iterator: false,
                        },
                        Some(b"labels"),
                    ) => continue,
                    _ => {}
                },
                b"variable_expr" => {
                    let Some(id) = identifier(node, src) else {
                        continue;
                    };
                    if bound
                        .iter()
                        .any(|(name, scope)| scope.contains(&node.start()) && *name == id)
                    {
                        continue;
                    }
                    if id == b"self" && !matches!(scope, Scope::Instance | Scope::Provisioner) {
                        continue;
                    }
                    if let Some(read) = traversal(from, node, id, src) {
                        facts.reads.push(read);
                    }
                    continue;
                }
                _ => {}
            }
            stack.extend(
                node.children()
                    .into_iter()
                    .rev()
                    .map(|n| (n, depth + 1, scope)),
            );
        }
    }
    facts
}

fn identifier(node: Node, src: &[u8]) -> Option<&[u8]> {
    Some(node.child(b"identifier")?.text(src))
}

// Grouping adds expression nodes. Require a single bare name under them,
// so an arbitrary expression containing a name never declares an iterator.
fn iterator_name(mut expr: Node, src: &[u8]) -> Option<&[u8]> {
    while expr.ty() == b"expression" {
        let mut parts = expr.children().into_iter().filter(|n| n.ty() != b"comment");
        expr = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
    }
    if expr.ty() != b"variable_expr" {
        return None;
    }
    identifier(expr, src)
}

// A dynamic block's iterator is visible in labels and content, never in
// its own for_each. Its default name is the block label.
fn dynamic_scope<'a>(
    block: Node,
    src: &'a [u8],
    bound: &mut Vec<(&'a [u8], std::ops::Range<usize>)>,
) -> bool {
    let Some(body) = block.child(b"body") else {
        return false;
    };
    let items = body.children();
    let iterator = items
        .iter()
        .find(|n| n.ty() == b"attribute" && identifier(**n, src) == Some(b"iterator"));
    let name = match iterator {
        Some(item) if !intact_attribute(*item) => None,
        Some(item) => item
            .child(b"expression")
            .and_then(|e| iterator_name(e, src)),
        None => block
            .children()
            .into_iter()
            .filter(|n| matches!(n.ty(), b"identifier" | b"string_lit"))
            .nth(1)
            .and_then(|label| match label.ty() {
                b"identifier" => Some(label),
                _ => label.child(b"template_literal"),
            })
            .map(|n| n.text(src)),
    };
    let Some(name) = name else {
        return false;
    };
    for item in items {
        if matches!(identifier(item, src), Some(b"labels" | b"content")) {
            bound.push((name, item.start()..item.end()));
        }
    }
    true
}

// Only named traversal steps identify the resource and its attribute.
// An index selects an instance, not a field. Never copy its value into a
// target or evidence. Further steps such as .tags.Name read the field tags.
fn traversal(from: usize, node: Node, id: &[u8], src: &[u8]) -> Option<Traversal> {
    if matches!(id, b"path" | b"terraform" | b"count" | b"each") {
        return None;
    }
    let mut root = node;
    let mut operand = false;
    let mut next = || {
        for _ in 0..LIMIT {
            if let Some(step) = root.sibling(true) {
                root = step;
                if step.ty() != b"comment" {
                    return Some(step);
                }
            } else {
                // In a && var.enabled the grammar places .enabled after
                // the operation, as it does in !var.enabled. Only the
                // rightmost operand can get here without a next sibling.
                // A selector outside (a && var) is on the result instead.
                let parent = root.parent()?;
                match parent.ty() {
                    b"unary_operation" | b"binary_operation" | b"operation" => operand = true,
                    b"expression" if !operand => {} // (node.api).host
                    _ => return None,
                }
                root = parent;
            }
        }
        None
    };
    let field = |step: Node| {
        if step.ty() == b"get_attr" {
            step.child(b"identifier")
        } else {
            None
        }
    };
    let text = |n: Node| std::str::from_utf8(n.text(src)).ok();
    let (target, mut detail) = if id == b"self" {
        (TraversalTarget::SelfObject, "self".to_owned())
    } else {
        // resource.TYPE.NAME and TYPE.NAME denote the same managed resource.
        let mut address = if id == b"resource" {
            text(field(next()?)?)?.to_owned()
        } else {
            std::str::from_utf8(id).ok()?.to_owned()
        };
        for _ in 0..if id == b"data" { 2 } else { 1 } {
            address.push('.');
            address.push_str(text(field(next()?)?)?);
        }
        let detail = if id == b"resource" {
            format!("resource.{address}")
        } else {
            address.clone()
        };
        let target = match id {
            b"var" | b"local" | b"module" => TraversalTarget::Block(address),
            _ => TraversalTarget::Resource(address),
        };
        (target, detail)
    };
    let attr = match next() {
        Some(step) if step.ty() == b"index" && id != b"self" => next().and_then(field),
        Some(step) if step.ty() == b"splat" && id != b"self" => step
            .child(b"attr_splat")
            .or_else(|| step.child(b"full_splat"))
            .and_then(|s| s.children().into_iter().find(|n| n.ty() != b"comment"))
            .and_then(field),
        Some(step) => {
            // Keep the named prefix as block evidence, stopping at any selector.
            let first = field(step);
            let mut part = first;
            while let Some(name) = part {
                detail.push('.');
                detail.push_str(text(name)?);
                part = next().and_then(field);
            }
            first
        }
        None => None,
    };
    Some(Traversal {
        from,
        target,
        attribute: attr.map(|node| node.start()..node.end()),
        detail,
        offset: node.start(),
        start: unsafe { ts_node_start_point(node).row as usize + 1 },
        end: unsafe { ts_node_end_point(attr.unwrap_or(node)).row as usize + 1 },
    })
}

#[test]
fn terraform_trailing_operand_selectors_stop_at_grouped_results() {
    let src = br#"locals {
  allowed = var.a && var.b || !var.c
  check = var.d == var.e ? var.f : var.g
  grouped = (var.h && var).result
  direct = (aws_instance.web).private_ip
}"#;
    let file = File {
        path: "main.tf".into(),
        language: "HCL".into(),
        content: src.to_vec(),
        symbols: vec![Symbol {
            kind: "block".into(),
            name: "locals".into(),
            qualified_name: "locals".into(),
            source_end_byte: src.len(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut names = terraform(&file)
        .reads
        .into_iter()
        .map(|t| t.detail)
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        [
            "aws_instance.web.private_ip",
            "var.a",
            "var.b",
            "var.c",
            "var.d",
            "var.e",
            "var.f",
            "var.g",
            "var.h"
        ]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signatures(path: &str, text: &str) -> Vec<(String, String)> {
        crate::syntax::parse(path, "HCL", text.as_bytes())
            .entities
            .into_iter()
            .map(|e| (e.name, e.signature))
            .collect()
    }

    #[test]
    fn block_signatures_stop_at_the_header() {
        let text = concat!(
            "module \"vpc\" {\n",
            "  source = \"git::https://deploy:FAKETOKEN123abc@example.com/vpc.git\"\n",
            "}\n",
            "resource \"aws_db_instance\" \"db\" { password = \"Hunter2SecretPass\" }\n",
            "variable \"api_key\" {\n  default = \"FAKEKEYdefault999\"\n}\n",
            "terraform {\n  backend \"s3\" { access_key = \"AKIAFAKE\" }\n}\n",
        );
        let got = signatures("main.tf", text);
        assert_eq!(
            got,
            [
                ("module.vpc", "module \"vpc\""),
                (
                    "resource.aws_db_instance.db",
                    "resource \"aws_db_instance\" \"db\""
                ),
                ("variable.api_key", "variable \"api_key\""),
                ("terraform", "terraform"),
                ("backend.s3", "backend \"s3\""),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
        let all = format!("{got:?}");
        for (i, value) in [
            "FAKETOKEN123abc",
            "Hunter2SecretPass",
            "FAKEKEYdefault999",
            "AKIAFAKE",
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !all.contains(value),
                "fixture value {i} reached a signature"
            );
        }
    }

    #[test]
    fn secret_shaped_settings_are_redacted_and_others_kept() {
        let text = concat!(
            "db_password = \"TfvarsPassXYZ\"\n",
            "github-token = \"ghp_fake\"\n",
            "region = \"us-east-1\"\n",
            "instance_count = 3\n",
            "max_tokens = 4096\n",
        );
        assert_eq!(
            signatures("prod.tfvars", text),
            [
                ("db_password", "db_password = <redacted>"),
                ("github-token", "github-token = <redacted>"),
                ("region", "region = \"us-east-1\""),
                ("instance_count", "instance_count = 3"),
                ("max_tokens", "max_tokens = 4096"),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
    }

    #[test]
    fn settings_with_secret_keys_at_any_depth_are_redacted() {
        let text = concat!(
            "db = { password = \"NestedPass1\" }\n",
            "providers = { github = { \"token\" = \"ghp_deepfake\" } }\n",
            "clusters = [{ name = \"a\", auth = { client_secret = \"cs\" } }]\n",
            "tags = { owner = \"team\", env = \"prod\" }\n",
            "limits = { max_tokens = 4096 }\n",
        );
        assert_eq!(
            signatures("prod.tfvars", text),
            [
                ("db", "db = <redacted>"),
                ("providers", "providers = <redacted>"),
                ("clusters", "clusters = <redacted>"),
                ("tags", "tags = { owner = \"team\", env = \"prod\" }"),
                ("limits", "limits = { max_tokens = 4096 }"),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
    }

    #[test]
    fn settings_with_a_url_password_are_redacted() {
        let text = concat!(
            "database_url = \"postgres://app:UrlPass99@db.internal:5432/app\"\n",
            "module_source = \"git::https://deploy:FAKETOKEN@example.com/x.git\"\n",
            "mirrors = [\"https://example.com\", \"ftp://u:p@m.example\"]\n",
            "endpoint = \"https://api.example.com/v1?user=a:b\"\n",
            "repo = \"git::ssh://git@github.com/org/x.git\"\n",
            "named = \"https://user@example.com/path\"\n",
        );
        assert_eq!(
            signatures("prod.tfvars", text),
            [
                ("database_url", "database_url = <redacted>"),
                ("module_source", "module_source = <redacted>"),
                ("mirrors", "mirrors = <redacted>"),
                (
                    "endpoint",
                    "endpoint = \"https://api.example.com/v1?user=a:b\"",
                ),
                ("repo", "repo = \"git::ssh://git@github.com/org/x.git\""),
                ("named", "named = \"https://user@example.com/path\""),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
    }

    #[test]
    fn slash_passwords_dsns_and_computed_keys_are_redacted() {
        // Composed at run time: no credential-shaped literal in the source.
        let slash = format!(
            "{}://{}:{}@{}/app",
            "postgres", "app", "pa/ssWORDq", "db.example.invalid"
        );
        let dsn = format!(
            "{}:{}@tcp({}:3306)/app",
            "app", "dsnPASS77", "db.example.invalid"
        );
        let text = format!(
            "db_url = \"{slash}\"\n\
             conn = \"{dsn}\"\n\
             settings = {{ (local.key_name) = \"compKEYval55\", region = \"eu\" }}\n\
             labels = {{ \"${{var.k}}\" = \"v\" }}\n\
             registry = \"https://registry.example.invalid:8080/@scope/pkg\"\n\
             contact = \"mailto:team@example.invalid\"\n\
             tags = {{ \"owner\" = \"team\", env-name = \"prod\" }}\n"
        );
        let got = signatures("prod.tfvars", &text);
        assert_eq!(
            got,
            [
                ("db_url", "db_url = <redacted>"),
                ("conn", "conn = <redacted>"),
                ("settings", "settings = <redacted>"),
                ("labels", "labels = <redacted>"),
                (
                    "registry",
                    "registry = \"https://registry.example.invalid:8080/@scope/pkg\""
                ),
                ("contact", "contact = \"mailto:team@example.invalid\""),
                (
                    "tags",
                    "tags = { \"owner\" = \"team\", env-name = \"prod\" }"
                ),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
    }

    #[test]
    fn multi_line_values_are_redacted_by_name_and_by_shape() {
        // Composed at run time: no credential-shaped literal in the source.
        let dsn = format!(
            "{}:{}@tcp({}:3306)/app",
            "app", "dsnPASS77", "db.example.invalid"
        );
        let key = format!("{} RSA {}", "-----BEGIN", "PRIVATE KEY-----");
        let text = format!(
            "conn = <<-EOT\n    {dsn}\n  EOT\n\
             tls = <<EOT\n{key}\nQQQQ\nEOT\n\
             api_token = <<EOT\nplain\nEOT\n\
             motd = <<EOT\nhello\nworld\nEOT\n"
        );
        let got = signatures("prod.tfvars", &text);
        assert_eq!(got[0], ("conn".to_owned(), "conn = <redacted>".to_owned()));
        assert_eq!(got[1], ("tls".to_owned(), "tls = <redacted>".to_owned()));
        assert_eq!(
            got[2],
            ("api_token".to_owned(), "api_token = <redacted>".to_owned())
        );
        assert!(got[3].1.contains("hello"), "{:?}", got[3]);
    }

    #[test]
    fn secret_names() {
        for name in [
            "password",
            "DB_PASSWORD",
            "apiKey",
            "client_secret",
            "private-key",
            "AccessKeyId",
            "github-token",
            "aws_secret_access_key",
            "passwords",
            "db_passwords",
            "secrets",
            "apikeys",
            "api_keys",
            "privatekeys",
            "accesskeys",
            "authtokens",
            "auth_tokens",
            "refresh-tokens",
            "credentials",
        ] {
            assert!(secret_name(name), "{name}");
        }
        for name in [
            "region",
            "instance_type",
            "author",
            "key_name",
            "public_ip",
            "max_tokens",
            "tokens",
            "num_tokens",
            "tokenizer",
            "addresses",
            "secret_rotation_days",
            "password_length",
        ] {
            assert!(!secret_name(name), "{name}");
        }
    }
}
