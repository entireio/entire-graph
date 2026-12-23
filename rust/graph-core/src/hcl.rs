//! HCL block references and configuration endpoints.
use crate::model::*;
use regex::Regex;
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

/// Top-level `name = value` attributes of a block body, in source order.
fn attributes<'a>(body: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    static ATTR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*([A-Za-z_][A-Za-z0-9_-]*)\s*=([^=].*)?$").unwrap());
    let mut depth = 0usize;
    let mut out = Vec::new();
    for line in body {
        if depth == 1 {
            if let Some(c) = ATTR.captures(line) {
                let value = c.get(2).map_or("", |m| m.as_str()).trim();
                out.push((c.get(1).unwrap().as_str(), value));
            }
        }
        let mut quoted = false;
        let mut escaped = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' => quoted = !quoted,
                '#' if !quoted => break,
                '/' if !quoted && chars.peek() == Some(&'/') => break,
                '{' | '[' | '(' if !quoted => depth += 1,
                '}' | ']' | ')' if !quoted => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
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
    static REF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_-]*)+").unwrap()
    });
    let mut files: Vec<_> = inv.files.iter().filter(|f| f.language == "HCL").collect();
    files.sort_unstable_by_key(|f| &f.path);
    let contents: Vec<String> = files
        .iter()
        .map(|f| String::from_utf8_lossy(&f.content).into_owned())
        .collect();
    let file_lines: Vec<Vec<&str>> = contents.iter().map(|c| c.split('\n').collect()).collect();
    let body = |i: usize, s: &Symbol| -> Option<&[&str]> {
        file_lines[i].get(s.start_line.saturating_sub(1)..s.end_line)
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
    for (i, f) in files.iter().enumerate() {
        let dir = module_dir(&f.path);
        for s in f.symbols.iter().filter(|s| s.kind == "block") {
            let attrs = body(i, s).map(attributes).unwrap_or_default();
            if s.qualified_name == "locals" {
                for (name, _) in attrs {
                    declare(dir, format!("local.{name}"), s);
                }
                continue;
            }
            if s.qualified_name.starts_with("module.") {
                let source = attrs
                    .iter()
                    .find(|(name, _)| *name == "source")
                    .and_then(|(_, v)| v.strip_prefix('"')?.strip_suffix('"'))
                    .and_then(|v| module_source(dir, v));
                if let Some(child) = source {
                    sources.insert(&s.id, child);
                }
            }
            declare(dir, reference(&s.qualified_name), s);
        }
    }
    if targets.is_empty() {
        return;
    }
    let lookup = |dir: &str, key: &str| targets.get(&(dir, key.to_string())).copied().flatten();
    for (i, f) in files.iter().enumerate() {
        let dir = module_dir(&f.path);
        for from in f.symbols.iter().filter(|s| s.kind == "block") {
            let Some(lines) = body(i, from) else {
                continue;
            };
            let mut emitted = HashSet::new();
            let child = sources.get(from.id.as_str());
            if let Some(child) = child {
                for (name, _) in attributes(lines) {
                    if MODULE_META.contains(&name) {
                        continue;
                    }
                    if let Some(to) = lookup(child, &format!("var.{name}")) {
                        if emitted.insert(&to.id) {
                            emit(depends_on(
                                from,
                                to,
                                "module argument sets a child module variable",
                                name,
                            ));
                        }
                    }
                }
            }
            for token in REF.find_iter(&lines.join("\n")) {
                let mut key = token.as_str();
                while let Some((parent, _)) = key.rsplit_once('.') {
                    if let Some(to) = lookup(dir, key) {
                        if from.id != to.id && emitted.insert(&to.id) {
                            emit(depends_on(
                                from,
                                to,
                                "block references another block",
                                token.as_str(),
                            ));
                        }
                        if let Some(output) = module_output(&sources, to, key, token.as_str())
                            .and_then(|(child, name)| lookup(child, &format!("output.{name}")))
                        {
                            if emitted.insert(&output.id) {
                                emit(depends_on(
                                    from,
                                    output,
                                    "module reference reads a child module output",
                                    token.as_str(),
                                ));
                            }
                        }
                        break;
                    }
                    key = parent;
                }
            }
        }
    }
}

/// For a `module.NAME` target reached from `module.NAME.OUT...`, the child
/// module directory and output name.
fn module_output<'a>(
    sources: &'a HashMap<&str, String>,
    target: &Symbol,
    key: &str,
    token: &'a str,
) -> Option<(&'a str, &'a str)> {
    let child = sources.get(target.id.as_str())?;
    let rest = token.strip_prefix(key)?.strip_prefix('.')?;
    Some((child, rest.split('.').next()?))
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
}
