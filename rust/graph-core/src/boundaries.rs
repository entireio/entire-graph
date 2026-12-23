//! Synthetic boundaries are appended to declarations, preserving source spans
//! and handler IDs. Only file-based routes claim paths in the literal scan.
use crate::model::*;

fn relative<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    path.match_indices(root)
        .find(|(i, _)| *i == 0 || path.as_bytes()[*i - 1] == b'/')
        .map(|(i, _)| &path[i + root.len()..])
}

fn web_route(path: &str) -> Option<(String, bool)> {
    for (root, svelte) in [("src/app/", false), ("src/routes/", true)] {
        let Some((dir, filename)) = relative(path, root).and_then(|p| p.rsplit_once('/')) else {
            continue;
        };
        let Some((name, ext)) = filename.rsplit_once('.') else {
            continue;
        };
        if !(if svelte {
            matches!(name, "+server" | "+page") && matches!(ext, "ts" | "tsx" | "js" | "jsx")
                || filename == "+page.svelte"
        } else {
            matches!(name, "route" | "page") && matches!(ext, "ts" | "tsx")
        }) {
            continue;
        }
        let mut segments = Vec::new();
        for part in dir.split('/').map(str::trim) {
            if part.is_empty()
                || part.starts_with('@')
                || part.starts_with('(') && part.ends_with(')')
            {
                continue;
            }
            let segment = part;
            if svelte || part.starts_with("[[...") {
                if let Some(inner) = part.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
                    segments.push(format!("{{{inner}}}"));
                    continue;
                }
            }
            if let Some(inner) = part.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                segments.push(format!("{{{inner}}}"));
            } else {
                segments.push(segment.to_owned());
            }
        }
        return Some((format!("/{}", segments.join("/")), !svelte));
    }
    let (page, ext) = relative(path, "app/routes/")?.rsplit_once('.')?;
    let page = page.trim_matches('/');
    if !matches!(ext, "ts" | "tsx" | "js" | "jsx") || page.is_empty() || page == "root" {
        return None;
    }
    let mut segments = Vec::new();
    for part in page
        .strip_suffix("/route")
        .unwrap_or(page)
        .split(['/', '.'])
        .map(str::trim)
    {
        if part.is_empty() || part.starts_with('_') || part == "$" {
            continue;
        }
        segments.push(match part.strip_prefix('$') {
            Some("*") => "{...splat}".to_owned(),
            Some(name) => format!("{{{name}}}"),
            None => part.to_owned(),
        });
    }
    Some((format!("/{}", segments.join("/")), false))
}

fn workflow(route: &str) -> Option<&'static str> {
    let path = route.strip_prefix("/api/internal/")?;
    Some(match path {
        "feed-crawler/tick" => "feed-crawler",
        "post-transcription/tick" => "post-transcription",
        "jobs/recover" => "transcription-recovery",
        _ => match path.rsplit('/').next()? {
            "attribute-speakers" => "speaker-attribution",
            "chunk" => "transcript-chunking",
            "classify-ads" => "ad-classification",
            "insights" => "transcript-insights",
            _ => return None,
        },
    })
}

fn words(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let mut start = 0;
        let mut prev = None::<char>;
        let mut chars = piece.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c.is_uppercase()
                && prev.is_some_and(|p| {
                    p.is_lowercase()
                        || p.is_numeric()
                        || (p.is_uppercase()
                            && chars.peek().is_some_and(|(_, next)| next.is_lowercase()))
                })
            {
                out.push(piece[start..i].to_lowercase());
                start = i;
            }
            prev = Some(c);
        }
        out.push(piece[start..].to_lowercase());
    }
    out
}

fn is_tool(s: &Symbol) -> bool {
    if !matches!(
        s.kind.as_str(),
        "function" | "method" | "class" | "struct" | "type"
    ) {
        return false;
    }
    let name = s.name.as_str();
    let request = s.signature.contains("CallToolRequest");
    if !request
        && !s
            .qualified_name
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"tool"))
    {
        return false;
    }
    if (name.starts_with("Test") || name.starts_with("test"))
        && name.as_bytes().get(4).is_some_and(u8::is_ascii_uppercase)
        || name.starts_with("test_") && name.len() > 5
        || ["Test", "Tests", "Spec"]
            .iter()
            .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
    {
        return false;
    }
    let own = words(name);
    if matches!(
        own.first().map(String::as_str),
        None | Some("is" | "has" | "looks" | "should" | "can" | "must" | "needs")
    ) {
        return false;
    }
    if request
        && s.signature
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == "CallToolRequest")
    {
        return true;
    }
    // A generic handler type can just be a holder or interface. Keep
    // callable handlers and explicit SDK request signatures above.
    if matches!(s.kind.as_str(), "class" | "struct" | "type")
        && own
            .last()
            .is_some_and(|word| matches!(word.as_str(), "handler" | "handlers"))
    {
        return false;
    }
    let tool = |word: &String| matches!(word.as_str(), "tool" | "tools");
    let action = |word: &String| {
        matches!(
            word.as_str(),
            "handle"
                | "handler"
                | "handlers"
                | "execute"
                | "executor"
                | "invoke"
                | "dispatch"
                | "dispatcher"
        )
    };
    if own.iter().any(tool) {
        return own.iter().any(action);
    }
    own.iter().all(action)
        && words(
            s.qualified_name
                .strip_suffix(name)
                .unwrap_or(&s.qualified_name),
        )
        .last()
        .is_some_and(tool)
}

pub fn append(key: &str, file: &File, symbols: &mut Vec<Symbol>) {
    let route = web_route(&file.path);
    let mut derived = Vec::new();
    let boundary = |kind: &str, name: &str| {
        let source = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
            .iter()
            .find_map(|&method| {
                symbols
                    .iter()
                    .find(|s| s.name == method || s.qualified_name == method)
            })
            .or_else(|| {
                symbols
                    .iter()
                    .find(|s| matches!(s.kind.as_str(), "function" | "method"))
            });
        Symbol {
            id: format!("{key}:{}:{}:{kind}:{name}", file.language, file.path),
            kind: kind.into(),
            name: name.into(),
            qualified_name: name.into(),
            file_path: file.path.as_str().into(),
            language: file.language.as_str().into(),
            start_line: source.map_or(1, |s| s.start_line),
            end_line: source.map_or(1, |s| s.end_line),
            container_id: source.map(|s| s.id.as_str().into()).unwrap_or_default(),
            source_start_byte: source.map_or(0, |s| s.source_start_byte),
            source_end_byte: source.map_or(0, |s| s.source_end_byte),
            signature: format!("{kind} {name}"),
            body_hash: hash(&normalize(&String::from_utf8_lossy(&file.content))).into(),
            ..Default::default()
        }
    };
    if let Some((name, _)) = &route {
        derived.push(boundary("route", name));
    }
    for source in symbols.iter().filter(|s| is_tool(s)) {
        derived.push(Symbol {
            id: format!(
                "{key}:{}:{}:tool:{}",
                file.language, file.path, source.qualified_name
            ),
            kind: "tool".into(),
            signature: format!("tool {}", source.qualified_name),
            container_id: source.id.as_str().into(),
            // The synthetic tool has its own signature, with no parameters.
            parameter_names: None,
            signature_types: None,
            local: false,
            bodyless: false,
            aliases: Vec::new(),
            ..source.clone()
        });
    }
    if let Some((name, true)) = &route {
        if let Some(w) = workflow(name) {
            derived.push(boundary("workflow", w));
        }
    }
    symbols.extend(derived);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_boundaries() {
        for (path, route) in [
            ("app/routes/users.$id.tsx", "/users/{id}"),
            (
                "demo/src/app/(group)/projects/[id]/route.ts",
                "/projects/{id}",
            ),
            (
                "src/routes/posts/[[...slug]]/+page.svelte",
                "/posts/{...slug}",
            ),
        ] {
            assert_eq!(web_route(path).unwrap().0, route);
        }
        assert!(web_route("src/app/components/card.tsx").is_none());
    }
    #[test]
    fn handler_type_is_not_a_tool_boundary() {
        for (kind, name, expected) in [
            ("class", "ToolHandler", false),
            ("class", "ToolExecutor", true),
            ("function", "searchToolHandler", true),
        ] {
            let s = Symbol {
                qualified_name: name.into(),
                name: name.into(),
                kind: kind.into(),
                ..Default::default()
            };
            assert_eq!(is_tool(&s), expected);
        }
    }

    #[test]
    fn only_handler_identifiers() {
        for (name, expected) in [
            ("handleMCPToolCall", true),
            ("isToolHandler", false),
            ("parseToolCall", false),
            ("SearchTool.execute", true),
            ("ToolServer.handle", false),
        ] {
            let s = Symbol {
                qualified_name: name.into(),
                name: name.rsplit('.').next().unwrap().into(),
                kind: "method".into(),
                ..Default::default()
            };
            assert_eq!(is_tool(&s), expected, "{name}");
        }
    }
}
