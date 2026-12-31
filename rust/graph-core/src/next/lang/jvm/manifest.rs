use super::*;

/// The text a reference stands for: a character reference or one of XML's
/// predefined entities. Any other entity is unresolved, as quick-xml's
/// unescape treated it.
fn general_ref(r: &quick_xml::events::BytesRef<'_>) -> Option<String> {
    if let Some(c) = r.resolve_char_ref().ok()? {
        return Some(c.to_string());
    }
    quick_xml::escape::resolve_predefined_entity(r).map(str::to_owned)
}

pub(super) fn maven(text: &str, lines: &Lines) -> Option<Manifest> {
    use quick_xml::events::Event;
    let mut xml = quick_xml::Reader::from_str(text);
    let mut out = Manifest::default();
    let mut path: Vec<String> = Vec::new();
    let mut current: Option<Dependency> = None;
    let (mut group, mut parent_group, mut artifact) = (String::new(), String::new(), String::new());
    // quick-xml reports each entity or character reference as its own event.
    // Join a run of text and references, as one text event carried it before,
    // and handle the run at the next markup event. A run holding a reference
    // that cannot be resolved is None: it rejects the document only where a
    // path reads it, as unescaping that text did.
    let mut run: Option<Option<String>> = None;
    loop {
        let before = usize::try_from(xml.buffer_position()).ok()?;
        let event = xml.read_event().ok()?;
        match &event {
            Event::Text(t) => {
                if let Some(text) = run.get_or_insert_with(|| Some(String::new())) {
                    text.push_str(t);
                }
                continue;
            }
            Event::GeneralRef(r) => {
                let entry = run.get_or_insert_with(|| Some(String::new()));
                match (entry.as_mut(), general_ref(r)) {
                    (Some(text), Some(value)) => text.push_str(&value),
                    _ => *entry = None,
                }
                continue;
            }
            _ => {}
        }
        if let Some(text) = run.take() {
            'text: {
                if path == ["project", "parent", "relativePath"] {
                    out.parent = Some(text.as_deref()?.trim().to_owned());
                    break 'text;
                }
                if path.len() == 3 && path[0] == "project" && path[1] == "properties" {
                    let value = text.as_deref()?.trim().to_owned();
                    out.properties.insert(path[2].clone(), value);
                    break 'text;
                }
                let own = |field: &str| path == ["project", field];
                if own("groupId") || own("artifactId") || path == ["project", "parent", "groupId"] {
                    let value = text.as_deref()?.trim().to_owned();
                    match path.as_slice() {
                        [_, field] if field == "artifactId" => artifact = value,
                        [_, field] if field == "groupId" => group = value,
                        _ => parent_group = value,
                    }
                    break 'text;
                }
                let (Some(d), Some(field)) = (current.as_mut(), path.last()) else {
                    break 'text;
                };
                // Only the dependency's own children, not its exclusions.
                if path.len() < 2 || path[path.len() - 2] != "dependency" {
                    break 'text;
                }
                let value = text.as_deref()?.trim().to_owned();
                match field.as_str() {
                    "groupId" => d.group = value,
                    "artifactId" => d.name = value,
                    "version" => d.constraint = value,
                    "scope" => d.note = value,
                    _ => {}
                }
            }
        }
        match event {
            Event::Start(e) => {
                path.push(e.local_name().as_ref().to_owned());
                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                match p.as_slice() {
                    ["project", "parent"] => out.parent = Some("../pom.xml".into()),
                    ["project", "parent", "relativePath"] => out.parent = Some(String::new()),
                    ["project", "dependencies", "dependency"]
                    | ["project", "profiles", "profile", "dependencies", "dependency"] => {
                        current = Some(Dependency {
                            section: if p.len() == 3 {
                                "dependencies".into()
                            } else {
                                "profiles.dependencies".into()
                            },
                            start_line: lines.line(before),
                            ..Default::default()
                        });
                    }
                    _ => {}
                }
            }
            Event::Empty(e) => {
                if path == ["project", "parent"] && e.local_name().as_ref() == "relativePath" {
                    out.parent = Some(String::new());
                }
            }
            Event::End(_) => {
                if path.last().map(String::as_str) == Some("dependency") {
                    if let Some(mut d) = current.take() {
                        d.end_line = lines.line(
                            usize::try_from(xml.buffer_position())
                                .ok()?
                                .saturating_sub(1),
                        );
                        out.dependencies.push(d);
                    }
                }
                path.pop()?;
            }
            // Entity declarations are not expanded; refuse the document.
            Event::DocType(_) => return None,
            Event::Eof => break,
            _ => {}
        }
    }
    out.parent_group = parent_group.clone();
    if group.is_empty() {
        group = parent_group;
    }
    if !group.is_empty() && !artifact.is_empty() {
        out.coordinates = Some((group, artifact));
    }
    path.is_empty().then_some(out)
}

/// The nearest Maven module of a file, and that module's parent chain.
pub(super) fn maven_chain<'a>(
    manifests: &'a HashMap<&str, &Declared>,
    file: &str,
) -> Vec<&'a Declared> {
    let Some(nearest) = enclosing(manifests, file, "pom.xml").next() else {
        return Vec::new();
    };
    let mut chain = vec![nearest];
    let mut seen = HashSet::from([nearest.path.as_str()]);
    let mut next = nearest.parent.as_deref();
    while let Some(&parent) = next.and_then(|p| manifests.get(p)) {
        if !seen.insert(parent.path.as_str()) {
            break;
        }
        chain.push(parent);
        next = parent.parent.as_deref();
    }
    chain
}

/// A POM value with its `${...}` references replaced: the module's own and
/// parent coordinates, then `<properties>` of the module and the parents it
/// inherits from, nearest first. Nothing when a reference cannot be read.
pub(super) fn expand(value: &str, chain: &[&Declared]) -> Option<String> {
    let module = chain.first()?;
    let mut out = value.to_owned();
    // A property may refer to another; a cycle ends at the bound.
    for _ in 0..8 {
        let Some(start) = out.find("${") else {
            return Some(out);
        };
        let end = start + out[start..].find('}')?;
        let key = &out[start + 2..end];
        let replacement = match key {
            "project.groupId" | "pom.groupId" | "groupId" => {
                module.coordinates.as_ref().map(|c| c.0.clone())
            }
            "project.artifactId" | "pom.artifactId" | "artifactId" => {
                module.coordinates.as_ref().map(|c| c.1.clone())
            }
            "project.parent.groupId" | "parent.groupId" => {
                Some(module.parent_group.clone()).filter(|g| !g.is_empty())
            }
            _ => chain.iter().find_map(|m| m.properties.get(key).cloned()),
        }?;
        out.replace_range(start..=end, &replacement);
    }
    None
}

/// The records an import of a class in another module of this repository
/// resolves to: those, in the importing module or the parents it inherits
/// from, that declare that module by its own groupId and artifactId. A
/// class in the importing module itself, or in a module without
/// coordinates, links to nothing.
pub(super) fn resolve_module<'a>(
    manifests: &'a HashMap<&str, &Declared>,
    source: &str,
    target: &str,
) -> Vec<(&'a str, &'a Dependency, &'a str)> {
    let Some(module) = maven_chain(manifests, target).first().copied() else {
        return Vec::new();
    };
    let Some((group, artifact)) = module.coordinates.as_ref() else {
        return Vec::new();
    };
    let chain = maven_chain(manifests, source);
    if chain.first().is_some_and(|m| std::ptr::eq(*m, module)) {
        return Vec::new();
    }
    for (i, m) in chain.iter().enumerate() {
        // References in a POM read that POM and the parents it inherits from.
        let scope = &chain[i..];
        let links: Vec<_> = m
            .records
            .iter()
            .filter(|(d, _)| {
                expand(&d.group, scope).as_ref() == Some(group)
                    && expand(&d.name, scope).as_ref() == Some(artifact)
            })
            .map(|(d, id)| (m.path.as_str(), d, id.as_str()))
            .collect();
        if !links.is_empty() {
            return links;
        }
    }
    Vec::new()
}
