//! Document fallback, manifest diagnostics and shared config edges.
use crate::model::*;
use crate::next::pattern::Regex;
use std::{collections::HashSet, sync::LazyLock};
macro_rules! re {
    ($p:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($p));
        &*RE
    }};
}
fn slug(s: &str) -> String {
    re!(r"[^A-Za-z0-9_.:/-]+")
        .replace_all(s.trim().trim_matches(['"', '\'']), "-")
        .trim_matches('-')
        .into()
}
pub(crate) fn simple(
    kind: &str,
    name: &str,
    sig: &str,
    start: usize,
    end: usize,
    block: &str,
) -> Entity {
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
#[path = "../lang/javascript/components.rs"]
pub(crate) mod components;
#[path = "../lang/javascript/ejs.rs"]
pub(crate) mod ejs;
#[path = "../lang/automation/gherkin.rs"]
pub(crate) mod gherkin;
#[path = "../lang/data/graphql.rs"]
mod graphql;
#[path = "../lang/markup/markdown.rs"]
pub(crate) mod markdown;
#[path = "documents/scripts.rs"]
pub(crate) mod scripts;
#[path = "documents/templates.rs"]
pub(crate) mod templates;
#[path = "../lang/javascript/vue_declarations.rs"]
pub(crate) mod vue;
#[path = "../lang/markup/xml.rs"]
pub(crate) mod xml;

#[path = "../lang/automation/build_files.rs"]
mod build_files;
#[path = "../lang/data/config.rs"]
mod config;
#[path = "../lang/go/module_document.rs"]
mod go;
#[path = "../lang/yaml/kustomize.rs"]
mod kustomize;
#[path = "../lang/markup/web_documents.rs"]
mod web;

/// A package manifest's dependency records, or the partial failure that
/// says they are missing.
pub(crate) fn manifest_entities(path: &str, lang: &str, src: &[u8], result: &mut Parsed) {
    if !crate::manifests::supported(path) {
        return;
    }
    let manifest = crate::manifests::parse(path, src).unwrap_or_else(|detail| {
        result
            .failures
            .push(crate::manifests::failure(path, lang, detail));
        // Invalid manifests still shadow manifests further up the tree.
        Default::default()
    });
    result
        .entities
        .extend(crate::manifests::entities(&manifest, src));
    result.manifest = Some(Box::new(manifest));
}

// Inventory-only formats share line ordering and first-use deduplication.
pub(crate) fn parse_file(file: &File) -> Parsed {
    parse(&file.path, &file.language, &file.content)
}

// Components also use this entry point for their embedded markup.
fn parse(path: &str, lang: &str, src: &[u8]) -> Parsed {
    let mut result = Parsed::default();
    if lang == "Go Module" {
        go::declarations(src, &mut result.entities);
        manifest_entities(path, lang, src, &mut result);
        return result;
    }
    if matches!(lang, "JSON" | "TOML") {
        manifest_entities(path, lang, src, &mut result);
    }
    let text = String::from_utf8_lossy(src);
    let filename = path.rsplit('/').next().unwrap_or_default();
    let stem = filename.rsplit_once('.').map_or(filename, |x| x.0);
    let out = &mut result.entities;
    match lang {
        "Dockerfile" => build_files::dockerfile(&text, out),
        "Make" => lines(&text, out, build_files::make),
        "Kustomize" => lines(&text, out, kustomize::section),
        "JSON" | "JSON5" => lines(&text, out, config::json),
        "TOML" => lines(&text, out, config::toml),
        "Svelte" => out.push(simple(
            "component",
            stem,
            &format!("Svelte component {stem}"),
            1,
            text.split('\n').count(),
            stem,
        )),
        "HTML" => {
            out.push(web::document(stem, &text));
            lines(&text, out, web::html);
        }
        "CSS" => lines(&text, out, web::css),
        _ => {
            let base = if stem.is_empty() { filename } else { stem };
            out.push(simple(
                "document",
                base,
                &format!("{} document {base}", lang.to_lowercase()),
                1,
                text.split('\n').count(),
                &text,
            ));
            if lang == "GraphQL" {
                graphql::fields(&text, out);
            }
        }
    }
    result
}

// Some formats identify a declaration by name, others by its location.
// The reader decides which occurrences to keep. The sink owns source spans.
struct Line<'a> {
    number: usize,
    source: &'a str,
    seen: &'a mut HashSet<(String, String)>,
    out: &'a mut Vec<Entity>,
}
impl Line<'_> {
    fn add(&mut self, kind: &str, name: &str, signature: String, unique: bool) {
        if !unique || self.seen.insert((kind.to_owned(), name.to_owned())) {
            self.out.push(simple(
                kind,
                name,
                &signature,
                self.number,
                self.number,
                self.source.trim(),
            ));
        }
    }
}

fn lines(text: &str, out: &mut Vec<Entity>, read: impl Fn(&str, &mut Line<'_>)) {
    let mut seen = HashSet::new();
    for (i, source) in text.split('\n').enumerate() {
        read(
            source,
            &mut Line {
                number: i + 1,
                source,
                seen: &mut seen,
                out,
            },
        );
    }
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
        let p = crate::parse(&crate::model::File {
            path: "doc.md".into(),
            language: "Markdown".into(),
            content: b"# Intro & Usage\n# Intro & Usage\n".to_vec(),
            ..Default::default()
        });
        assert_eq!(p.entities.len(), 2);
        assert_eq!(p.entities[0].name, "Intro-Usage");
        assert_eq!(p.entities[1].signature, "markdown heading Intro & Usage");
        assert_eq!(p.entities[1].start_line, 2);
    }
}
