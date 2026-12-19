use super::*;
use std::collections::BTreeSet;

pub type Values = HashMap<String, String>;

/// Locate an unquoted top-level separator. The closing delimiter of a
/// surrounding call is a separator when the input starts after its opening.
pub fn delimiter(s: &str, separator: char) -> Option<usize> {
    let mut quote = None;
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            None if matches!(c, '\'' | '"' | '\x60') => quote = Some(c),
            None if c == separator && depth == 0 => return Some(i),
            None if matches!(c, '(' | '{' | '[') => depth += 1,
            None if matches!(c, ')' | '}' | ']') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

pub fn expression(s: &str, values: &Values) -> Option<String> {
    evaluate(s, values, 0)
}

fn evaluate(s: &str, values: &Values, depth: usize) -> Option<String> {
    let mut s = s.trim().trim_end_matches(';').trim();
    if s.is_empty() || depth > 32 {
        return None;
    }
    if let Some(args) = s
        .strip_prefix("path.join")
        .or_else(|| s.strip_prefix("path.posix.join"))
        .and_then(|s| s.trim().strip_prefix('('))
        .and_then(|s| s.strip_suffix(')'))
    {
        let mut rest = args;
        let mut path = String::new();
        while !rest.trim().is_empty() {
            let end = delimiter(rest, ',').unwrap_or(rest.len());
            let piece = evaluate(&rest[..end], values, depth + 1)?;
            let piece = piece.trim();
            if !piece.is_empty() {
                if path.is_empty() {
                    path.push_str(piece.trim_end_matches('/'));
                    if path.is_empty() {
                        path.push('/')
                    }
                } else {
                    if !path.ends_with('/') {
                        path.push('/')
                    }
                    path.push_str(piece.trim_matches('/'));
                }
            }
            rest = rest.get(end + 1..).unwrap_or("");
        }
        return Some(path);
    }
    if s.contains('+') {
        let mut result = String::new();
        while let Some(i) = delimiter(s, '+') {
            result.push_str(&evaluate(&s[..i], values, depth + 1)?);
            s = &s[i + 1..];
        }
        if !result.is_empty() {
            result.push_str(&evaluate(s, values, depth + 1)?);
            return Some(result);
        }
        s = s.trim();
    }
    if s.len() >= 2
        && (s.starts_with('\'') && s.ends_with('\'') || s.starts_with('"') && s.ends_with('"'))
    {
        return Some(s.trim_matches(['\'', '"']).into());
    }
    if s.len() >= 2 && s.starts_with('\x60') && s.ends_with('\x60') {
        let mut ok = true;
        let result = re!(r"\$\{\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*\}").replace_all(
            &s[1..s.len() - 1],
            |c: &regex::Captures| {
                values.get(&c[1]).cloned().unwrap_or_else(|| {
                    ok = false;
                    String::new()
                })
            },
        );
        return (ok && !result.contains("\u{24}{")).then(|| result.into_owned());
    }
    values.get(s).cloned()
}

pub fn constants(source: &str) -> Values {
    let mut values = Values::new();
    let matches = re!(
        r"(?m)\b(?:(?:const|let|var)\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s*(?::[^=\n]+)?=\s*([^\n;]+)"
    )
    .captures_iter(source)
    .collect::<Vec<_>>();
    for _ in 0..5 {
        let mut changed = false;
        for cap in &matches {
            if let Some(v) = expression(&cap[2], &values) {
                if !v.is_empty() && values.get(&cap[1]) != Some(&v) {
                    values.insert(cap[1].to_owned(), v);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    values
}

fn normalize(route: &str) -> String {
    let route = re!(r"\[\.{0,3}([A-Za-z_][A-Za-z0-9_]*)\]").replace_all(route, "{$1}");
    let route = re!(r"\$([A-Za-z_][A-Za-z0-9_]*)").replace_all(&route, "{$1}");
    re!(r"<(?:(?:[A-Za-z_][A-Za-z0-9_]*):)?([A-Za-z_][A-Za-z0-9_]*)>")
        .replace_all(&route, "{$1}")
        .into_owned()
}

pub fn scan(
    source: &str,
    block: &str,
    from: &Symbol,
    constants_cache: &std::cell::OnceCell<Values>,
    handled: &HashSet<String>,
    emit: &mut dyn FnMut(Relation),
) {
    let mut seen = BTreeSet::new();
    let call = re!(
        r"(?i)\b(?:get|post|put|patch|delete|head|options|route|handle|handlefunc|group|mapping|getmapping|postmapping|putmapping|deletemapping|patchmapping|requestmapping)\s*\("
    );
    let client = re!(
        r"(?i)(\bfetch\s*\(|\baxios\b|\brequests\s*\.|\bhttpx\b|\bhttp::\s*(get|post|put|patch|delete|head)\s*\(|\bhttp\.(get|post|put|patch|delete|head)\b|\.(get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\(|\bhttpclient\b|\bresttemplate\b|\bwebclient\b|\bgot\s*\(|\bky\s*\()"
    );
    for line in block
        .lines()
        .filter(|s| s.contains('(') && call.is_match(s) && !client.is_match(s))
    {
        let values = constants_cache.get_or_init(|| constants(source));
        for m in call.find_iter(line) {
            let argument = line[m.end()..]
                .trim_start()
                .split([',', ')'])
                .next()
                .unwrap();
            if let Some(value) = expression(argument, values).filter(|s| s.starts_with('/')) {
                seen.insert(normalize(&value));
            }
        }
        for cap in
            re!(r#"\b([A-Za-z_$][A-Za-z0-9_$]*)\s*\+\s*["']([^"']*)["']"#).captures_iter(line)
        {
            if let Some(prefix) = values.get(&cap[1]) {
                let route = format!("{}/{}", prefix.trim_matches('/'), cap[2].trim_matches('/'));
                seen.insert(format!("/{}", route.trim_matches('/')));
            }
        }
        for cap in re!(r#"["'](/[A-Za-z0-9_\-/{}\[\]:.]*)["']"#).captures_iter(line) {
            let m = cap.get(0).unwrap();
            if !line[..m.start()].trim_end().ends_with('+')
                && !line[m.end()..].trim_start().starts_with('+')
            {
                seen.insert(normalize(&cap[1]));
            }
        }
    }
    for route in seen {
        if handled.contains(&route) {
            continue;
        }
        emit(Relation {
            from_id: from.id.clone(),
            to_id: format!("external:route:{route}"),
            kind: "HANDLES_ROUTE".into(),
            confidence: 0.7,
            reason: "route-like string literal found inside handler symbol".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "route".into(),
            ..Default::default()
        })
    }
}
