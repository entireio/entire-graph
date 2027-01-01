use super::*;
pub(crate) mod controllers;
pub(crate) mod csharp;
pub(crate) mod js;
pub(crate) mod python;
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

// Runtime imports and route declarations share the same static string
// evaluator. Only interpolate identifiers with known nonempty constants.
fn python_f_string(s: &str, values: &Values) -> Option<String> {
    let prefix = match s.as_bytes() {
        [b'f' | b'F', b'r' | b'R', ..] | [b'r' | b'R', b'f' | b'F', ..] => 2,
        [b'f' | b'F', ..] => 1,
        _ => return None,
    };
    let quote = *s.as_bytes().get(prefix)?;
    if !matches!(quote, b'\'' | b'"') || !s.ends_with(quote as char) {
        return None;
    }
    let body = s.get(prefix + 1..s.len() - 1)?;
    let result =
        re!(r"\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}").replace_all(body, |c: &regex::Captures| {
            values
                .get(&c[1])
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| c[0].to_owned())
        });
    (!result.contains(['{', '}'])).then(|| result.into_owned())
}

fn evaluate(s: &str, values: &Values, depth: usize) -> Option<String> {
    let mut s = s.trim().trim_end_matches(';').trim();
    if s.is_empty() || depth > 32 {
        return None;
    }
    if let Some(value) = python_f_string(s, values) {
        return Some(value);
    }
    if let Some(template) = s
        .strip_prefix("String.raw")
        .filter(|arg| arg.starts_with('\x60') && arg.ends_with('\x60'))
    {
        return evaluate(template, values, depth + 1);
    }
    if let Some(array) = s.strip_prefix('[') {
        if let Some(end) = delimiter(array, ']') {
            if let Some(call) = array[end + 1..]
                .trim()
                .strip_prefix(".join")
                .and_then(|x| x.trim().strip_prefix('('))
                .and_then(|x| x.strip_suffix(')'))
            {
                let separator = if call.trim().is_empty() {
                    ",".into()
                } else {
                    evaluate(call, values, depth + 1)?
                };
                let mut rest = array[..end].trim();
                let mut items = Vec::new();
                while !rest.is_empty() {
                    let end = delimiter(rest, ',').unwrap_or(rest.len());
                    items.push(evaluate(&rest[..end], values, depth + 1)?);
                    if end == rest.len() {
                        break;
                    }
                    rest = rest[end + 1..].trim();
                    if rest.is_empty() {
                        return None;
                    }
                }
                return Some(items.join(&separator));
            }
        }
    }
    if let Some(args) = s
        .strip_prefix("new URL")
        .and_then(|x| x.trim().strip_prefix('('))
        .and_then(|x| x.strip_suffix(".pathname"))
        .and_then(|x| x.trim().strip_suffix(')'))
    {
        let end = delimiter(args, ',').unwrap_or(args.len());
        return evaluate(&args[..end], values, depth + 1).filter(|s| s.starts_with('/'));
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

fn ordered(mut rows: Vec<Relation>) -> Vec<Relation> {
    rows.sort_by(|a, b| (&a.to_id, &a.from_id).cmp(&(&b.to_id, &b.from_id)));
    rows.dedup_by(|a, b| a.to_id == b.to_id && a.from_id == b.from_id);
    rows
}

pub(crate) fn normalize(route: &str) -> String {
    let route = re!(r"\[\.{0,3}([A-Za-z_][A-Za-z0-9_]*)\]").replace_all(route, "{$1}");
    let route = re!(r"\$([A-Za-z_][A-Za-z0-9_]*)").replace_all(&route, "{$1}");
    re!(r"<(?:(?:[A-Za-z_][A-Za-z0-9_]*):)?([A-Za-z_][A-Za-z0-9_]*)>")
        .replace_all(&route, "{$1}")
        .into_owned()
}

// Production scans at most eight lines on either side of the symbol's
// first line. Stop at unrelated source rather than borrowing annotations.
fn annotation_lines(
    src: &str,
    offsets: &[usize],
    s: &Symbol,
    marker: char,
    mut collect: impl FnMut(&str),
) {
    if offsets.is_empty() || s.relation_start() == 0 {
        return;
    }
    let line = |idx: usize| {
        let start = offsets[idx];
        let end = offsets.get(idx + 1).copied().unwrap_or(src.len());
        src[start..end].trim()
    };
    let idx = (s.relation_start() - 1).min(offsets.len() - 1);
    if line(idx).starts_with(marker) {
        for n in idx..(idx + 9).min(offsets.len()) {
            let item = line(n);
            if item.is_empty() {
                continue;
            }
            if !item.starts_with(marker) {
                break;
            }
            collect(item);
        }
    }
    for n in (idx.saturating_sub(8)..idx).rev() {
        let item = line(n);
        if item.is_empty() {
            continue;
        }
        if !item.starts_with(marker) {
            break;
        }
        collect(item);
    }
}

pub(crate) fn route_call() -> &'static regex::Regex {
    re!(
        r"(?i)\b(?:get|post|put|patch|delete|head|options|route|handle|handlefunc|group|mapping|getmapping|postmapping|putmapping|deletemapping|patchmapping|requestmapping)\s*\("
    )
}

pub fn scan(
    source: &str,
    block: &str,
    from: &Symbol,
    constants_cache: &std::cell::OnceCell<Values>,
    handled: &HashSet<String>,
    (symbols, offsets): (&[Symbol], &[usize]),
    emit: &mut dyn FnMut(Relation),
) {
    let js = super::js(&from.language);
    let annotated = if js {
        js::nest(source, from, symbols, offsets)
    } else if from.language == "C#" {
        csharp::annotations(source, from, symbols, offsets)
    } else {
        controllers::annotations(source, from, symbols, offsets)
    };
    let seen = if let Some(annotations) = annotated {
        annotations
    } else {
        let mut seen = BTreeSet::new();
        let call = route_call();
        let client = re!(
            r"(?i)(\bfetch\s*\(|\baxios\b|\brequests\s*\.|\bhttpx\b|\bhttp::\s*(get|post|put|patch|delete|head)\s*\(|\bhttp\.(get|post|put|patch|delete|head)\b|\.(get|post|put|patch|delete|head)(?:fromjson|asjson)?async(?:<[^>]+>)?\s*\(|\bhttpclient\b|\bresttemplate\b|\bwebclient\b|\bgot\s*\(|\bky\s*\()"
        );
        let decorated = if from.language == "Python" {
            python::decorators(source, offsets, from)
        } else {
            Vec::new()
        };
        for line in block
            .lines()
            .chain(decorated)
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
                    seen.insert(join(prefix, &cap[2]));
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
        if js {
            js::composed(
                block,
                || constants_cache.get_or_init(|| constants(source)),
                &mut seen,
            );
        }
        seen
    };
    for route in seen {
        if handled.contains(&route) {
            continue;
        }
        emit(Relation {
            from_id: from.id.clone(),
            to_id: format!("external:route:{route}"),
            kind: "HANDLES_ROUTE".into(),
            evidence: vec![Evidence::symbol("route_literal", from, &route)],
            confidence: 0.7,
            reason: "route-like string literal found inside handler symbol".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "route".into(),
            ..Default::default()
        })
    }
}

pub(crate) fn join(prefix: &str, path: &str) -> String {
    let slash = |s: &str| {
        if s.starts_with('/') {
            s.to_owned()
        } else {
            format!("/{s}")
        }
    };
    if matches!(prefix, "" | "/") {
        return slash(path);
    }
    if matches!(path, "" | "/") {
        return slash(prefix);
    }
    format!(
        "{}/{}",
        slash(prefix.trim_end_matches('/')),
        path.trim_start_matches('/')
    )
}
