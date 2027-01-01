use super::*;

pub(super) fn npm(text: &str, lines: &Lines) -> Option<Manifest> {
    use serde_json::value::RawValue;
    let base = text.as_ptr() as usize;
    let offset = |raw: &RawValue| raw.get().as_ptr() as usize - base;
    let root: HashMap<String, &RawValue> = serde_json::from_str(text).ok()?;
    let mut out = Manifest::default();
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        let Some(raw) = root.get(section) else {
            continue;
        };
        // A section that is not an object declares nothing.
        let Ok(entries) = serde_json::from_str::<HashMap<String, &RawValue>>(raw.get()) else {
            continue;
        };
        for (name, value) in entries {
            // A version range, tag, path or URL; anything else is not a
            // declaration npm accepts.
            let Ok(constraint) = serde_json::from_str::<String>(value.get()) else {
                continue;
            };
            let start = offset(value);
            // A tarball (`file:pkg-1.0.0.tgz`) is a package file, not a
            // directory: it is linked by name like a registry package.
            let local_path = ["file:", "link:"]
                .iter()
                .find_map(|scheme| constraint.strip_prefix(scheme))
                .filter(|path| {
                    ![".tgz", ".tar.gz", ".tar"]
                        .iter()
                        .any(|ext| path.ends_with(ext))
                })
                .unwrap_or_default()
                .to_owned();
            out.dependencies.push(Dependency {
                section: section.into(),
                name,
                local_path,
                constraint,
                start_line: lines.line(start),
                end_line: lines.line(start + value.get().len()),
                ..Default::default()
            });
        }
    }
    Some(out)
}
