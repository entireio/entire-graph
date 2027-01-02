use super::*;

/// The distribution name and the rest of a PEP 508 requirement: version
/// specifiers, a direct reference and environment markers. Extras are not
/// part of the name.
pub(super) fn pep508(requirement: &str) -> Option<(&str, &str)> {
    let requirement = requirement.trim();
    let end = requirement
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .unwrap_or(requirement.len());
    let name = requirement[..end].trim_end_matches(['.', '_', '-']);
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut rest = requirement[name.len()..].trim_start();
    if let Some(tail) = rest.strip_prefix('[') {
        rest = tail.split_once(']')?.1.trim_start();
    }
    Some((name, rest))
}

/// PEP 503 name normalization, with `_` as the separator so that a
/// distribution name compares equal to the module it installs when they are
/// spelled alike (`typing-extensions` and `typing_extensions`).
pub(super) fn python_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('_') {
                out.push('_');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

pub(super) fn python(text: &str, lines: &Lines) -> Option<Manifest> {
    let doc = toml::de::DeTable::parse(text).ok()?;
    let doc = doc.get_ref();
    let mut out = Manifest::default();
    let mut requirements = |section: String, items: &Spanned<TomlValue<'_>>| {
        let TomlValue::Array(items) = items.get_ref() else {
            return;
        };
        for item in items.iter() {
            // PEP 735 `{include-group = "..."}` names a group, not a package.
            let TomlValue::String(requirement) = item.get_ref() else {
                continue;
            };
            let Some((name, rest)) = pep508(requirement) else {
                continue;
            };
            let span = item.span();
            out.dependencies.push(Dependency {
                section: section.clone(),
                name: name.into(),
                constraint: rest.into(),
                start_line: lines.line(span.start),
                end_line: lines.line(span.end.saturating_sub(1).max(span.start)),
                ..Default::default()
            });
        }
    };
    if let Some(project) = toml_table(doc, "project") {
        if let Some(items) = project.get("dependencies") {
            requirements("project.dependencies".into(), items);
        }
        if let Some(extras) = toml_table(project, "optional-dependencies") {
            for (extra, items) in extras.iter() {
                requirements(
                    format!("project.optional-dependencies.{}", extra.get_ref()),
                    items,
                );
            }
        }
    }
    if let Some(groups) = toml_table(doc, "dependency-groups") {
        for (group, items) in groups.iter() {
            requirements(format!("dependency-groups.{}", group.get_ref()), items);
        }
    }
    // Poetry declares a table per section; `python` is the interpreter.
    let mut poetry = |section: String, table: &TomlTable<'_>| {
        for (key, value) in table.iter() {
            if key.get_ref().eq_ignore_ascii_case("python") {
                continue;
            }
            let constraint = match value.get_ref() {
                TomlValue::String(v) => v.to_string(),
                TomlValue::Table(spec) => ["version", "path", "git", "url"]
                    .into_iter()
                    .find_map(|k| {
                        toml_str(spec, k).map(|v| {
                            if k == "version" {
                                v.to_owned()
                            } else {
                                format!("{k} {v}")
                            }
                        })
                    })
                    .unwrap_or_default(),
                // Multiple-constraint arrays: one per environment.
                TomlValue::Array(_) => String::new(),
                _ => continue,
            };
            let local_path = match value.get_ref() {
                TomlValue::Table(spec) => toml_str(spec, "path").unwrap_or_default().to_owned(),
                _ => String::new(),
            };
            let (start_line, end_line) = toml_lines(lines, key, value);
            out.dependencies.push(Dependency {
                section: section.clone(),
                name: key.get_ref().to_string(),
                constraint,
                local_path,
                start_line,
                end_line,
                ..Default::default()
            });
        }
    };
    if let Some(tool) = toml_table(doc, "tool").and_then(|t| toml_table(t, "poetry")) {
        for section in ["dependencies", "dev-dependencies"] {
            if let Some(table) = toml_table(tool, section) {
                poetry(format!("tool.poetry.{section}"), table);
            }
        }
        if let Some(groups) = toml_table(tool, "group") {
            for (group, spec) in groups.iter() {
                if let TomlValue::Table(spec) = spec.get_ref() {
                    if let Some(table) = toml_table(spec, "dependencies") {
                        poetry(
                            format!("tool.poetry.group.{}.dependencies", group.get_ref()),
                            table,
                        );
                    }
                }
            }
        }
    }
    // uv names where a declared requirement comes from, by name.
    if let Some(sources) = toml_table(doc, "tool")
        .and_then(|t| toml_table(t, "uv"))
        .and_then(|t| toml_table(t, "sources"))
    {
        for (name, source) in sources.iter() {
            let TomlValue::Table(source) = source.get_ref() else {
                continue;
            };
            let Some(path) = toml_str(source, "path") else {
                continue;
            };
            let name = python_name(name.get_ref());
            for d in out
                .dependencies
                .iter_mut()
                .filter(|d| python_name(&d.name) == name)
            {
                d.local_path = path.to_owned();
            }
        }
    }
    Some(out)
}
