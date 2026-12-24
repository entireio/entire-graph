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
