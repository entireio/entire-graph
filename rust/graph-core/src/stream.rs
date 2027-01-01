// Ordered schema 1.7 records. Map fields use lexical order.
use crate::model::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Write};

pub struct Stream<W> {
    out: W,
    buf: Vec<u8>,
}
impl<W: Write> Stream<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            buf: Vec::new(),
        }
    }
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
    pub fn row(&mut self, value: &impl Serialize) -> io::Result<()> {
        let buf = &mut self.buf;
        buf.clear();
        serde_json::to_writer(&mut *buf, value)?;
        buf.push(b'\n');
        // encoding/json also escapes HTML and the JS line separators.
        let mut start = 0;
        for (i, &byte) in buf.iter().enumerate() {
            let replace = match byte {
                b'<' => b"\\u003c",
                b'>' => b"\\u003e",
                b'&' => b"\\u0026",
                0xe2 if buf[i..].starts_with(b"\xe2\x80\xa8") => b"\\u2028",
                0xe2 if buf[i..].starts_with(b"\xe2\x80\xa9") => b"\\u2029",
                _ => continue,
            };
            self.out.write_all(&buf[start..i])?;
            self.out.write_all(replace)?;
            start = i + if byte == 0xe2 { 3 } else { 1 };
        }
        self.out.write_all(&buf[start..])
    }
    pub fn header(&mut self, inv: &Inventory, full: bool) -> io::Result<()> {
        #[derive(Serialize)]
        struct Header<'a> {
            schema_version: &'a str,
            provider: &'a str,
            provider_version: &'a str,
            identity_revision: &'a str,
            repo_root: &'a str,
            repo_key: &'a str,
            commit: &'a str,
            tree: &'a str,
            languages: &'a [&'a str],
            capabilities: &'a [&'a str],
            schema_features: &'a [&'a str],
            language_versions: BTreeMap<&'a str, &'a str>,
            profile: &'a str,
            profile_limits: Limits,
            relation_set: Vec<&'a str>,
            skipped_relation_families: Vec<&'a str>,
            warnings: &'a [Diagnostic],
            partial_failures: &'a [Diagnostic],
            stats: Stats,
            completeness: Completeness<'a>,
            totals_in_summary: bool,
        }
        #[derive(Serialize)]
        struct Limits {
            evidence: &'static str,
            call_resolution: &'static str,
        }
        let mut header = Header {
            schema_version: "1.7",
            provider: "entire-graph",
            provider_version: "dev",
            identity_revision: crate::identity::revision(),
            repo_root: &inv.root,
            repo_key: &inv.key,
            commit: &inv.commit,
            tree: &inv.tree,
            languages: &[],
            capabilities: &[
                "ndjson",
                "stable-symbol-id-v1",
                "local-only",
                "partial-failures",
            ],
            schema_features: &[
                "boundary_source_locations",
                "completeness_breakdown",
                "completeness_health",
                "language_versions",
                "partial_failure_effect_scope",
                "relation_evidence",
                "relation_evidence_dropped",
                "relation_provenance",
                "relation_resolution",
                "relation_scope",
                "relation_target_kind",
                "symbol_recovery",
                "tests_file_source",
            ],
            language_versions: BTreeMap::from([(
                "go-tree-sitter",
                "github.com/smacker/go-tree-sitter",
            )]),
            profile: if full { "full" } else { "fast" },
            profile_limits: Limits {
                evidence: if full { "full" } else { "none" },
                call_resolution: if full { "full" } else { "shallow" },
            },
            relation_set: if full {
                vec![
                    "ACCESSES",
                    "ASYNC_CALLS",
                    "CALLS",
                    "CONFIGURES",
                    "CONSTRUCTS",
                    "CONTAINS",
                    "DATA_FLOWS",
                    "DEFINES",
                    "EMITS",
                    "EXTENDS",
                    "FILE_CHANGES_WITH",
                    "HANDLES_GRAPHQL",
                    "HANDLES_GRPC",
                    "HANDLES_ROUTE",
                    "HANDLES_TOOL",
                    "HANDLES_TRPC",
                    "HTTP_CALLS",
                    "IMPLEMENTS",
                    "IMPORTS",
                    "INHERITS",
                    "LISTENS_ON",
                    "OVERRIDES",
                    "PARAM_TYPE",
                    "READS_FIELD",
                    "RESOURCE_DEPENDS_ON",
                    "RETURNS_TYPE",
                    "SIMILAR_TO",
                    "TESTS",
                    "USES_TYPE",
                    "WRITES_FIELD",
                    "X-ENTIRE:REFERENCES",
                ]
            } else {
                vec![
                    "CALLS",
                    "CONFIGURES",
                    "CONSTRUCTS",
                    "CONTAINS",
                    "DEFINES",
                    "HANDLES_ROUTE",
                    "HANDLES_TOOL",
                    "IMPORTS",
                    "RESOURCE_DEPENDS_ON",
                ]
            },
            skipped_relation_families: if full {
                vec![]
            } else {
                vec![
                    "ACCESSES",
                    "ASYNC_CALLS",
                    "DATA_FLOWS",
                    "EMITS",
                    "EXTENDS",
                    "FILE_CHANGES_WITH",
                    "HANDLES_GRAPHQL",
                    "HANDLES_GRPC",
                    "HANDLES_TRPC",
                    "HTTP_CALLS",
                    "IMPLEMENTS",
                    "INHERITS",
                    "LISTENS_ON",
                    "OVERRIDES",
                    "PARAM_TYPE",
                    "READS_FIELD",
                    "RETURNS_TYPE",
                    "SIMILAR_TO",
                    "TESTS",
                    "USES_TYPE",
                    "WRITES_FIELD",
                    "X-ENTIRE:REFERENCES",
                ]
            },
            warnings: &[],
            partial_failures: &[],
            stats: Stats::default(),
            completeness: Completeness::default(),
            totals_in_summary: true,
        };
        // Script value references are available even in a shallow scan.
        if !full && inv.files.iter().any(|f| crate::edges::js(&f.language)) {
            header.relation_set.push("X-ENTIRE:REFERENCES");
            header
                .skipped_relation_families
                .retain(|&kind| kind != "X-ENTIRE:REFERENCES");
        }
        if inv.files.iter().any(|file| file.language == "Rattle") {
            header.relation_set.extend([
                "X-ENTIRE:CONTRACT_REFERENCE",
                "X-ENTIRE:GHOST_USE",
                "X-ENTIRE:PROOF_REFERENCE",
            ]);
            header.relation_set.sort_unstable();
        }
        self.row(&header)
    }
    pub fn externals(
        &mut self,
        inv: &Inventory,
        records: BTreeMap<String, Option<(String, String)>>,
    ) -> io::Result<()> {
        self.externals_with(inv, records, |_| Ok(()))
    }

    pub fn externals_with(
        &mut self,
        inv: &Inventory,
        records: BTreeMap<String, Option<(String, String)>>,
        mut observe: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<()> {
        #[derive(Default, Serialize)]
        struct External<'a> {
            record_type: &'static str,
            id: &'a str,
            kind: &'a str,
            value: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            file_path: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            start_line: Option<usize>,
            #[serde(skip_serializing_if = "Option::is_none")]
            end_line: Option<usize>,
            #[serde(skip_serializing_if = "str::is_empty")]
            signature: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            language: &'a str,
            external: bool,
            #[serde(skip_serializing_if = "str::is_empty")]
            source_symbol: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            source_details: &'a str,
        }
        // Only index sources requested by boundary relations. No reverse
        // symbol index is needed to emit an unresolved external import.
        let mut sources: HashMap<_, _> = records
            .values()
            .flatten()
            .map(|(id, _)| (id.as_str(), None))
            .collect();
        if !sources.is_empty() {
            for f in &inv.files {
                if let Some(slot) = sources.get_mut(f.id.as_str()) {
                    *slot = Some((f.path.as_str(), 1, 1, &f.path, f.language.as_str(), ""))
                }
                for s in &f.symbols {
                    if let Some(slot) = sources.get_mut(s.id.as_str()) {
                        *slot = Some((
                            &s.file_path,
                            s.start_line,
                            s.end_line,
                            &s.signature,
                            &s.language,
                            &s.qualified_name,
                        ))
                    }
                }
            }
        }
        for (id, source) in &records {
            let (kind, value) = id["external:".len()..].split_once(':').unwrap();
            let mut row = External {
                record_type: "external",
                id,
                kind,
                value,
                external: true,
                ..Default::default()
            };
            if let Some((id, reason)) = source {
                if let Some(Some((path, start, end, sig, lang, name))) = sources.get(id.as_str()) {
                    row.file_path = path;
                    row.start_line = (*start > 0).then_some(*start);
                    row.end_line = (*end > 0).then_some(*end);
                    row.signature = sig;
                    row.language = lang;
                    row.external = false;
                    row.source_symbol = name;
                    row.source_details = reason;
                }
            }
            observe(id)?;
            self.row(&row)?;
        }
        Ok(())
    }
    pub fn summary(
        &mut self,
        inv: &Inventory,
        relations: BTreeMap<String, usize>,
    ) -> io::Result<()> {
        #[derive(Serialize)]
        struct Summary<'a> {
            record_type: &'static str,
            languages: Vec<&'a str>,
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            language_tiers: BTreeMap<&'a str, &'static str>,
            warnings: &'a [Diagnostic],
            partial_failures: &'a [Diagnostic],
            stats: Stats,
            completeness: Completeness<'a>,
        }
        let mut languages = BTreeMap::<&str, Language>::new();
        let mut stats = Stats {
            files: inv.files.len(),
            partial_failures: inv.failures.len(),
            relations: relations.values().sum(),
            ..Stats::default()
        };
        let mut sources = HashMap::new();
        for f in &inv.files {
            let l = languages.entry(&f.language).or_default();
            l.files += 1;
            l.symbols += f.symbols.len();
            stats.parsed_files += usize::from(!f.skip);
            stats.symbols += f.symbols.len();
            if eligible(&f.language) {
                sources.insert(f.path.as_str(), (f.language.as_str(), false, false));
            }
        }
        for d in &inv.failures {
            let lang = if d.code == "E_UNSUPPORTED_LANGUAGE" {
                "Unsupported"
            } else {
                d.language.as_str()
            };
            if d.file_path.is_empty()
                || (!sources.contains_key(d.file_path.as_str()) && !eligible(lang))
            {
                continue;
            }
            let s = sources.entry(&d.file_path).or_insert((lang, false, false));
            if matches!(
                d.code.as_str(),
                "E_MINIFIED" | "E_FILE_TOO_LARGE" | crate::yaml::TEMPLATE_CODE
            ) {
                s.2 = true
            } else {
                s.1 = true
            }
        }
        let mut health = Health {
            threshold_percentage: 5,
            ..Health::default()
        };
        for (lang, flag, skip) in sources.into_values() {
            for c in [&mut health.total, health.languages.entry(lang).or_default()] {
                c.source_files += 1;
                c.flagged_files += flag as usize;
                c.intentional_skipped_files += skip as usize;
                c.flagged_percentage = 100.0 * c.flagged_files as f64 / c.source_files as f64;
            }
        }
        let c = &health.total;
        let status = level(
            c.flagged_files,
            c.source_files,
            c.source_files - c.intentional_skipped_files,
            stats.symbols,
        );
        let guard = level(0, stats.files, stats.parsed_files, stats.symbols);
        health.status = if guard == "unsafe" || status == "ok" {
            guard
        } else {
            status
        };
        stats.completeness_level = health.status;
        self.row(&Summary {
            record_type: "summary",
            languages: languages.keys().copied().collect(),
            language_tiers: languages.keys().map(|&l| (l, tier(l))).collect(),
            warnings: &inv.warnings,
            partial_failures: &inv.failures,
            stats,
            completeness: Completeness {
                languages: Some(languages),
                relations: Some(relations),
                health: Some(health),
            },
        })
    }
}
#[derive(Default, Serialize)]
struct Stats {
    files: usize,
    parsed_files: usize,
    symbols: usize,
    relations: usize,
    partial_failures: usize,
    completeness_level: &'static str,
}
#[derive(Default, Serialize)]
struct Language {
    files: usize,
    symbols: usize,
}
#[derive(Default, Serialize)]
struct Counts {
    source_files: usize,
    flagged_files: usize,
    #[serde(serialize_with = "number")]
    flagged_percentage: f64,
    intentional_skipped_files: usize,
}
#[derive(Default, Serialize)]
struct Health<'a> {
    #[serde(flatten)]
    total: Counts,
    threshold_percentage: usize,
    status: &'static str,
    languages: BTreeMap<&'a str, Counts>,
}
#[derive(Default, Serialize)]
struct Completeness<'a> {
    languages: Option<BTreeMap<&'a str, Language>>,
    relations: Option<BTreeMap<String, usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<Health<'a>>,
}
fn level(fail: usize, n: usize, parsed: usize, syms: usize) -> &'static str {
    if n == 0 {
        "ok"
    } else if parsed * 2 < n {
        "unsafe"
    } else if parsed > 0 && syms == 0 {
        "degraded"
    } else if fail * 4 > n {
        "unsafe"
    } else if parsed * 4 < n * 3 || fail * 100 >= n * 5 {
        "degraded"
    } else {
        "ok"
    }
}
fn tier(l: &str) -> &'static str {
    if matches!(
        l,
        "Apex"
            | "Go"
            | "JavaScript"
            | "TypeScript"
            | "C"
            | "C++"
            | "Verilog"
            | "SystemVerilog"
            | "YAML"
            | "COBOL"
            | "Fortran"
            | "Markdown"
            | "Rust"
            | "Rattle"
            | "Python"
            | "PowerShell"
            | "Protocol Buffers"
            | "Bash"
            | "Blood"
            | "Perl"
            | "Objective-C"
            | "Objective-C++"
            | "Lua"
            | "Java"
            | "Ruby"
            | "SQL"
            | "Solidity"
            | "Zsh"
            | "C#"
            | "Visual Basic .NET"
            | "MSBuild Project"
            | "XAML"
            | "Razor"
            | "Blade"
            | "Liquid"
            | "CUE"
            | "Clojure"
            | "ClojureScript"
            | "Dart"
            | "Elixir"
            | "Erlang"
            | "F#"
            | "Groovy"
            | "HCL"
            | "Haskell"
            | "Julia"
            | "Kotlin"
            | "OCaml"
            | "Pascal"
            | "PHP"
            | "R"
            | "Scala"
            | "Swift"
            | "EJS"
            | "Gherkin"
            | "QML"
            | "Svelte"
            | "Astro"
            | "Vue"
            | "Zig"
            | "Common Lisp"
            | "DreamMaker"
            | "Robot Framework"
            | "GDScript"
            | "MATLAB"
    ) {
        "semantic"
    } else {
        "inventory-only"
    }
}
fn eligible(l: &str) -> bool {
    !matches!(
        l,
        "" | "Go Module"
            | "Markdown"
            | "reStructuredText"
            | "Textile"
            | "TeX"
            | "BibTeX"
            | "Mermaid"
            | "VuePress"
            | "Diff"
            | "Patch"
            | "JSON"
            | "JSON5"
            | "YAML"
            | "TOML"
            | "XML"
            | "INI"
            | "RON"
            | "Property List"
            | "HCL"
            | "CUE"
            | "Kustomize"
            | "Dockerfile"
            | "Make"
            | "CMake"
            | "Cabal"
            | "MSBuild Project"
            | "Bicep"
            | "Dhall"
            | "Nix"
            | "Puppet"
            | "Augeas"
            | "Babel Config"
            | "EditorConfig"
            | "Dotenv"
            | "Git Ignore"
            | "NPM Config"
            | "Homebrew Bundle"
            | "Bundler"
            | "Pip Requirements"
            | "RubyGems"
            | "Just"
            | "Rake"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rattle_header_relations_follow_inventory() {
        for full in [false, true] {
            for language in ["Rust", "Rattle"] {
                let mut inv = Inventory::default();
                inv.files.push(File {
                    language: language.into(),
                    ..Default::default()
                });
                let mut out = Stream::new(Vec::new());
                out.header(&inv, full).unwrap();
                let header: serde_json::Value = serde_json::from_slice(&out.out).unwrap();
                let kinds = header["relation_set"].as_array().unwrap();
                for kind in [
                    "X-ENTIRE:CONTRACT_REFERENCE",
                    "X-ENTIRE:GHOST_USE",
                    "X-ENTIRE:PROOF_REFERENCE",
                ] {
                    assert_eq!(kinds.iter().any(|k| k == kind), language == "Rattle");
                }
            }
        }
    }

    #[test]
    fn go_modules_are_inventory_only() {
        assert!(!eligible("Go Module"));
        assert!(eligible("Go"));
    }

    #[test]
    fn escaped_strings_and_integral_confidence() {
        let mut out = Stream::new(Vec::new());
        out.row(&Relation {
            reason: "<&>\u{2028}\u{2029}\n".into(),
            confidence: 1.0,
            ..Default::default()
        })
        .unwrap();
        let line = String::from_utf8(out.out).unwrap();
        assert!(line.contains(r#""confidence":1,"reason":"\u003c\u0026\u003e\u2028\u2029\n""#));
        assert!(line.ends_with("}\n"));
    }
    #[test]
    fn health_thresholds_are_inclusive() {
        assert_eq!(level(1, 20, 20, 1), "degraded");
        assert_eq!(level(1, 21, 21, 1), "ok");
        assert_eq!(level(0, 5, 2, 1), "unsafe");
    }
}
