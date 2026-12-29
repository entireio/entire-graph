fn relative<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    path.match_indices(root)
        .find(|(i, _)| *i == 0 || path.as_bytes()[*i - 1] == b'/')
        .map(|(i, _)| &path[i + root.len()..])
}

pub(super) fn web_route(path: &str) -> Option<String> {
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
        return Some(format!("/{}", segments.join("/")));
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
    Some(format!("/{}", segments.join("/")))
}
