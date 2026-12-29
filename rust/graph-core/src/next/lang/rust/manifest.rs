use super::*;

pub(super) fn cargo(text: &str, lines: &Lines) -> Option<Manifest> {
    let doc = toml::de::DeTable::parse(text).ok()?;
    let doc = doc.get_ref();
    let mut out = Manifest::default();
    let mut read = |section: String, table: &TomlTable<'_>, template: bool| {
        for (key, value) in table.iter() {
            let (start_line, end_line) = toml_lines(lines, key, value);
            let mut d = Dependency {
                section: section.clone(),
                name: key.get_ref().to_string(),
                template,
                start_line,
                end_line,
                ..Default::default()
            };
            match value.get_ref() {
                TomlValue::String(version) => d.constraint = version.to_string(),
                TomlValue::Table(spec) => {
                    d.package = toml_str(spec, "package").unwrap_or_default().into();
                    d.local_path = toml_str(spec, "path").unwrap_or_default().into();
                    let inherited = matches!(
                        spec.get("workspace").map(Spanned::get_ref),
                        Some(TomlValue::Boolean(true))
                    );
                    d.constraint = if let Some(version) = toml_str(spec, "version") {
                        version.into()
                    } else if inherited {
                        "workspace".into()
                    } else if let Some(path) = toml_str(spec, "path") {
                        format!("path {path}")
                    } else if let Some(url) = toml_str(spec, "git") {
                        let pin = ["rev", "tag", "branch"]
                            .into_iter()
                            .find_map(|k| toml_str(spec, k).map(|v| format!(" {k} {v}")))
                            .unwrap_or_default();
                        format!("git {url}{pin}")
                    } else {
                        String::new()
                    };
                    if inherited && d.constraint != "workspace" {
                        d.constraint = format!("workspace {}", d.constraint);
                    }
                }
                // Not a dependency specification Cargo accepts.
                _ => continue,
            }
            out.dependencies.push(d);
        }
    };
    const SECTIONS: [&str; 5] = [
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
        "dev_dependencies",
        "build_dependencies",
    ];
    for section in SECTIONS {
        if let Some(table) = toml_table(doc, section) {
            read(section.into(), table, false);
        }
    }
    if let Some(targets) = toml_table(doc, "target") {
        for (cfg, target) in targets.iter() {
            let TomlValue::Table(target) = target.get_ref() else {
                continue;
            };
            for section in SECTIONS {
                if let Some(table) = toml_table(target, section) {
                    read(format!("target.{}.{section}", cfg.get_ref()), table, false);
                }
            }
        }
    }
    if let Some(table) = toml_table(doc, "workspace").and_then(|w| toml_table(w, "dependencies")) {
        read("workspace.dependencies".into(), table, true);
    }
    Some(out)
}
