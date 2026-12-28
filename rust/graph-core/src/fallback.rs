use crate::model::*;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};
macro_rules! re {
    ($p:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($p).unwrap());
        &*RE
    }};
}
fn slug(s: &str) -> String {
    re!(r"[^A-Za-z0-9_.:/-]+")
        .replace_all(s.trim().trim_matches(['"', '\'']), "-")
        .trim_matches('-')
        .into()
}
fn simple(kind: &str, name: &str, sig: &str, start: usize, end: usize, block: &str) -> Entity {
    let name = slug(name);
    let mut e = Entity {
        kind: kind.into(),
        name: if name.is_empty() { kind.into() } else { name },
        signature: normalize(sig),
        start_line: start,
        end_line: end,
        body_hash: hash(&normalize(block)),
        ..Default::default()
    };
    e.fingerprint = crate::syntax::fingerprint(&e, block);
    e
}
pub(crate) mod components;
pub(crate) mod ejs;
pub(crate) mod gherkin;
mod graphql;
pub(crate) mod markdown;
pub(crate) mod scripts;
pub(crate) mod templates;
pub(crate) mod vue;
mod xml;
/// A package manifest's dependency records, or the partial failure that
/// says they are missing.
fn manifest_entities(path: &str, lang: &str, src: &[u8], result: &mut Parsed) {
    match crate::manifests::entities(path, src) {
        Ok(entities) => result.entities.extend(entities),
        Err(detail) => result
            .failures
            .push(crate::manifests::failure(path, lang, detail)),
    }
}

pub fn parse(path: &str, lang: &str, src: &[u8]) -> Parsed {
    if scripts::supports(lang) {
        return scripts::parse(path, lang, src);
    }
    let mut result = Parsed::default();
    let mut manifest_failures = Vec::new();
    let out = &mut result.entities;
    let text = String::from_utf8_lossy(src);
    if lang == "Markdown" {
        markdown::extract(&text, out);
        return result;
    }
    let lines: Vec<_> = text.split('\n').collect();
    let filename = path.rsplit('/').next().unwrap();
    let stem = filename.rsplit_once('.').map_or(filename, |x| x.0);
    if matches!(lang, "Vue" | "Svelte") {
        out.push(simple(
            "component",
            stem,
            &format!("{lang} component {stem}"),
            1,
            lines.len(),
            stem,
        ));
        if lang == "Vue" {
            return vue::component(path, src, out.pop().unwrap());
        }
        return result;
    }
    match lang {
        "Go Module" => {
            if let Some((line, name)) = crate::inventory::go_module(src) {
                let mut module = simple(
                    "module",
                    name,
                    &format!("module {name}"),
                    line,
                    line,
                    lines[line - 1],
                );
                // Preserve module paths verbatim, including characters outside
                // the fallback document slug alphabet.
                module.name = name.into();
                out.push(module);
            }
            manifest_entities(path, lang, src, &mut result);
            return result;
        }
        "Dockerfile" => {
            let mut stages = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    l.split_whitespace()
                        .next()
                        .is_some_and(|x| x.eq_ignore_ascii_case("from"))
                })
                .peekable();
            while let Some((i, line)) = stages.next() {
                let end = stages.peek().map_or(lines.len(), |x| x.0);
                let fields: Vec<_> = line.split_whitespace().skip(2).collect();
                let name = fields
                    .windows(2)
                    .find(|a| a[0].eq_ignore_ascii_case("as"))
                    .map(|a| a[1].to_owned())
                    .unwrap_or_else(|| format!("stage{}", out.len() + 1));
                out.push(Entity {
                    kind: "stage".into(),
                    name,
                    signature: normalize(line),
                    start_line: i + 1,
                    end_line: end,
                    body_hash: hash(&normalize(&lines[i..end].join("\n"))),
                    ..Default::default()
                });
            }
            return result;
        }
        "HTML" => out.push(simple(
            "document",
            stem,
            &format!("html document {stem}"),
            1,
            lines.len(),
            stem,
        )),
        "JSON" | "TOML" | "XML" => {
            let mut manifest = Parsed::default();
            manifest_entities(path, lang, src, &mut manifest);
            out.extend(manifest.entities);
            manifest_failures = manifest.failures;
        }
        "JSON5" | "Make" | "Kustomize" | "CSS" => {}
        _ => {
            let base = if stem.is_empty() { filename } else { stem };
            out.push(simple(
                "document",
                base,
                &format!("{} document {base}", lang.to_lowercase()),
                1,
                lines.len(),
                &text,
            ));
            if matches!(lang, "Visual Basic .NET" | "MSBuild Project" | "XAML") {
                crate::dotnet::parse(path, lang, &text, &mut result);
                return result;
            }
            if lang == "Razor" {
                return templates::razor(path, &text, out.pop().unwrap());
            }
            if lang == "GraphQL" {
                graphql::fields(&text, out);
            }
            return result;
        }
    }
    let mut seen = HashSet::new();
    for (i, &line) in lines.iter().enumerate() {
        let mut add = |kind: &str, name: &str, sig: String, unique: bool| {
            if !unique || seen.insert((kind.to_owned(), name.to_owned())) {
                out.push(simple(kind, name, &sig, i + 1, i + 1, line.trim()));
            }
        };
        match lang {
            "Kustomize" => {
                if let Some(c) = re!(r"^([A-Za-z_][A-Za-z0-9_-]*):").captures(line.trim()) {
                    add(
                        "section",
                        &format!("kustomize/{}", &c[1]),
                        format!("section {}", &c[1]),
                        false,
                    )
                }
            }
            "JSON" | "JSON5" => {
                if let Some(c) =
                    re!(r#"^\s*["']?([A-Za-z_][A-Za-z0-9_.-]*)["']?\s*:"#).captures(line)
                {
                    add("section", &c[1], format!("json key {}", &c[1]), true)
                }
            }
            "TOML" => {
                if let Some(c) = re!(r"^\s*\[+\s*([A-Za-z0-9_.-]+)\s*\]+").captures(line) {
                    add("section", &c[1], format!("section {}", &c[1]), true)
                } else if let Some(c) = re!(r"^\s*([A-Za-z_][A-Za-z0-9_.-]*)\s*=").captures(line) {
                    add("setting", &c[1], format!("setting {}", &c[1]), true)
                }
            }
            "XML" => {
                if let Some(c) = re!(r"<\s*([A-Za-z_][A-Za-z0-9_.:-]*)\b").captures(line) {
                    add("element", &c[1], format!("xml element {}", &c[1]), true)
                }
            }
            "Make" => {
                if let Some(c) = re!(r"^([A-Za-z0-9_.%/-]+)\s*:").captures(line) {
                    add("target", &c[1], format!("make target {}", &c[1]), false)
                }
            }
            "HTML" => {
                for c in re!(r#"(?:^|\s)id\s*=\s*["']([^"']+)["']"#).captures_iter(line) {
                    let name = slug(&c[1]);
                    if !name.is_empty() {
                        add("element", &name, format!("html id {}", &c[1]), true)
                    }
                }
            }
            "CSS" => {
                if let Some(c) = re!(r"^\s*([.#]?[A-Za-z_][A-Za-z0-9_-]*)\s*\{").captures(line) {
                    add(
                        "selector",
                        c[1].trim_start_matches(['.', '#']),
                        format!("css selector {}", &c[1]),
                        false,
                    )
                }
            }
            _ => unreachable!(),
        }
    }
    if lang == "XML" {
        match xml::statements(&text) {
            Ok(statements) => out.extend(statements),
            Err(detail) => result.failures.push(crate::syntax::diagnostic(
                path,
                "E_PARSE_ERROR",
                detail.into(),
            )),
        }
    }
    result.failures.extend(manifest_failures);
    result
}
pub fn configs(file: &File, emit: &mut dyn FnMut(Relation)) {
    for s in &file.symbols {
        let (confidence, reason, prefix) = match (file.language.as_str(), s.kind.as_str()) {
            ("JSON" | "JSON5", "section") => (
                0.65,
                "JSON project/config key detected",
                if file.language == "JSON" {
                    "json"
                } else {
                    "json5"
                },
            ),
            ("XML", "element") => (0.65, "XML project/config element detected", "xml"),
            ("TOML", "section" | "setting") => (0.7, "TOML project/config entry detected", "toml"),
            ("Make", "target") => (0.75, "Make target configures build automation", "make"),
            ("Dockerfile", "stage") => (
                0.85,
                "Dockerfile stage configures a container image",
                "docker",
            ),
            ("Kustomize", _) => (
                0.85,
                "Kustomize manifest configures Kubernetes overlays and resources",
                "kustomize",
            ),
            _ => continue,
        };
        emit(Relation {
            from_id: s.id.clone(),
            to_id: format!("external:config:{prefix}/{}", s.name),
            kind: "CONFIGURES".into(),
            evidence: vec![Evidence::symbol(
                match prefix {
                    "json" | "json5" => "json_config",
                    "xml" => "xml_config",
                    "toml" => "toml_config",
                    "make" => "make_target",
                    "docker" => "dockerfile_stage",
                    _ => "kustomize_yaml",
                },
                s,
                &format!("{prefix}/{}", s.name),
            )],
            confidence,
            reason: reason.into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "config".into(),
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dockerfile_stage_boundaries_and_hash() {
        let p = parse(
            "Dockerfile",
            "Dockerfile",
            b"FROM image AS build\nRUN echo hi\nFROM runtime\n",
        );
        assert_eq!(p.entities.len(), 2);
        assert_eq!((&*p.entities[0].name, p.entities[0].end_line), ("build", 2));
        assert_eq!(
            (&*p.entities[1].name, p.entities[1].end_line),
            ("stage2", 4)
        );
        assert_eq!(
            p.entities[0].body_hash,
            hash("FROM image AS build RUN echo hi")
        );
    }
    #[test]
    fn markdown_slug_preserves_signature_and_duplicate_order() {
        let p = parse("doc.md", "Markdown", b"# Intro & Usage\n# Intro & Usage\n");
        assert_eq!(p.entities.len(), 2);
        assert_eq!(p.entities[0].name, "Intro-Usage");
        assert_eq!(p.entities[1].signature, "markdown heading Intro & Usage");
        assert_eq!(p.entities[1].start_line, 2);
    }
}
