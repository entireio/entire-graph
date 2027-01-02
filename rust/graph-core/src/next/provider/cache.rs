//! Local extraction frames and independent, optional resolution frames.
//! A rejected resolution never invalidates a usable declaration hit.
use crate::model::{CppMetadata, File, Inventory, LocalFacts, Symbol, VueDeclaration};
use crate::next::emit::{declaration_rows, row};
use crate::{legacy, manifests, syntax};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{self, BufRead, Read, Write};

#[path = "persistent.rs"]
pub(crate) mod persistent;

// Matches the host extraction pack ceiling.
pub(super) const PACK_LIMIT: usize = 192 << 20;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Cached {
    vue: Option<Box<VueDeclaration>>,
    symbol: Symbol,
    local: bool,
    bodyless: bool,
    start: usize,
    end: usize,
    line: usize,
    declaration: usize,
    #[serde(rename = "js_block")]
    js_block: [u32; 2],
    #[serde(default, rename = "js_object_owner")]
    js_object_owner: u32,
    params: Option<Box<[String]>>,
    types: Option<Box<(String, String)>>,
    linkage: bool,
    owners: Option<Vec<String>>,
    definition: String,
    #[serde(default)]
    test: bool,
}

impl Cached {
    fn restore(self) -> Symbol {
        let mut s = self.symbol;
        s.vue = self.vue;
        s.local = self.local;
        s.bodyless = self.bodyless;
        s.source_start_byte = self.start;
        s.source_end_byte = self.end;
        s.name_line = self.line;
        s.declaration_line = self.declaration;
        s.js_block = self.js_block[0]..self.js_block[1];
        s.js_object_owner = self.js_object_owner;
        s.parameter_names = self.params;
        s.signature_types = self.types;
        s.test_marker = self.test;
        if self.linkage
            || self.owners.as_ref().is_some_and(|names| !names.is_empty())
            || !self.definition.is_empty()
        {
            s.cpp = Some(Box::new(CppMetadata {
                c_linkage: self.linkage,
                owners: self.owners.unwrap_or_default(),
                definition_name: self.definition,
            }));
        }
        s
    }
}

// Keep the source view out of the pack. Component readers reconstruct
// their masks from the original bytes on a hit. Optional projections carry
// independent guards and must remain safe to ignore or discard.
#[derive(Serialize, Deserialize)]
pub(super) struct Facts {
    version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    http: Option<Box<serde_json::value::RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    constants: Option<Box<serde_json::value::RawValue>>,
    local: Option<Box<LocalFacts>>,
    imports: Option<Box<syntax::import_context::Sites>>,
    calls: syntax::call_sites::Exclusions,
    modules: Option<Box<syntax::module_sites::Sites>>,
    manifest: Option<Box<manifests::Declared>>,
    legacy: Option<Box<legacy::References>>,
    powershell: Option<Box<syntax::powershell::Script>>,
    objcpp: Option<Box<syntax::c_family::objcpp::Facts>>,
    solidity: Option<Box<syntax::solidity::Facts>>,
    blood: Option<Box<syntax::blood::Facts>>,
    /// The dialect of a SQL file whose neighbours had a say in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sql: Option<syntax::sql_fallback::Decision>,
}

impl Facts {
    // Move large collections out and back instead of cloning the trees
    // of file-local facts or retaining a second decoded copy at link time.
    fn capture(f: &mut File, remaining: usize) -> serde_json::Result<Vec<u8>> {
        let mut facts = Self {
            http: syntax::http_routes::cached(f),
            constants: syntax::field_types::cached_constants(f),
            version: 1,
            local: f.facts.take(),
            imports: f.import_sites.take(),
            calls: std::mem::take(&mut f.call_exclusions),
            modules: f.module_sites.take(),
            manifest: f.manifest.take(),
            legacy: f.legacy.take(),
            powershell: f.powershell.take(),
            objcpp: f.objcpp.take(),
            solidity: f.solidity.take(),
            blood: f.blood.take(),
            sql: syntax::sql_fallback::Decision::of(f),
        };
        let mut data = serde_json::to_vec(&facts);
        // Keep declarations eligible if only the optional projection is too
        // large. The live worker already has it, so do not restore it again.
        let optional = facts.http.take().is_some() | facts.constants.take().is_some();
        if optional && data.as_ref().is_ok_and(|bytes| bytes.len() > remaining) {
            data = serde_json::to_vec(&facts);
        }
        facts.install(f);
        data
    }

    fn install(self, f: &mut File) {
        f.facts = self.local;
        if let Some(http) = self.http {
            syntax::http_routes::restore(f, &http);
        }
        if let Some(constants) = self.constants {
            syntax::field_types::restore_constants(f, &constants);
        }
        f.import_sites = self.imports;
        f.call_exclusions = self.calls;
        f.module_sites = self.modules;
        f.manifest = self.manifest;
        f.legacy = self.legacy;
        f.powershell = self.powershell;
        f.objcpp = self.objcpp;
        f.solidity = self.solidity;
        f.blood = self.blood;
        f.decision = self.sql;
    }
}

pub(super) fn restore(
    file: &mut File,
    count: usize,
    facts: Option<Box<Facts>>,
    input: &mut impl BufRead,
    line: &mut String,
) -> io::Result<()> {
    if let Some(facts) = facts {
        if facts.version != 1 {
            return Err(io::Error::other("unexpected family extraction version"));
        }
        facts.install(file);
    }
    // Match cold extraction's per-file sharing. Decoded wire rows otherwise
    // retain a fresh path, language, kind and parent allocation per symbol.
    // Bound the initial reservation until we have read the declared rows.
    file.symbols.reserve(count.min(1024));
    let mut shared = HashSet::<crate::model::SharedText>::new();
    for _ in 0..count {
        line.clear();
        input.read_line(line)?;
        let mut symbol = serde_json::from_str::<Cached>(line)?.restore();
        if symbol.file_path != file.path || symbol.language != file.language {
            return Err(io::Error::other("misplaced cached declaration"));
        }
        if let Some(first) = file.symbols.first() {
            symbol.language = first.language.clone();
            symbol.file_path = first.file_path.clone();
        }
        for value in [&mut symbol.kind, &mut symbol.container_id] {
            if value.is_empty() {
                continue;
            }
            if let Some(existing) = shared.get(&*value) {
                *value = existing.clone();
            } else {
                shared.insert(value.clone());
            }
        }
        file.symbols.push(symbol);
    }
    file.cached = true;
    Ok(())
}

// A capture budget bounds the hot working set. The host's pack ceiling
// separately bounds the total input and the size of the scratch stream.
pub(super) struct RestoreBudget {
    hot: usize,
    max_frame: usize,
    remaining: usize,
    pub(super) store: crate::incremental::ReplayStore,
}

impl RestoreBudget {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            hot: limit,
            max_frame: limit,
            remaining: PACK_LIMIT,
            store: Default::default(),
        }
    }

    pub(super) fn check(&self) -> io::Result<()> {
        self.store.check()
    }
}

// The source header gives the exact JSON byte count, excluding the LF.
// Broken framing is a protocol error. An intact but unusable payload is a
// cache miss and must never prevent this file from being linked afresh.
pub(super) fn read_resolution(
    file: &mut File,
    input: &mut impl BufRead,
    size: usize,
    budget: &mut RestoreBudget,
) -> io::Result<()> {
    if size == 0 {
        return Ok(());
    }
    if size > budget.remaining || size > budget.max_frame {
        let mut frame = input.by_ref().take(size as u64);
        if io::copy(&mut frame, &mut io::sink())? != size as u64 {
            return Err(io::Error::other("truncated resolution frame"));
        }
    } else {
        budget.remaining -= size;
        let mut data = vec![0; size];
        input.read_exact(&mut data)?;
        if let Some(mut state) = crate::incremental::decode(&data, file.content.len()) {
            // Retain only lookup metadata and sketch inputs after the hot
            // budget fills. A scratch failure is a local miss before linking.
            if size <= budget.hot {
                budget.hot -= size;
                file.resolution = Some(state);
            } else if budget.store.spill(&mut state).is_ok() {
                file.resolution = Some(state);
            }
        }
    }
    let mut end = [0];
    input.read_exact(&mut end)?;
    if end != [b'\n'] {
        return Err(io::Error::other("invalid resolution frame boundary"));
    }
    Ok(())
}

// The host consumes progress headers before the declaration stream and
// complete-pack facts after all flow boundaries. Both use identical facts.
pub(super) fn capture(
    inv: &mut Inventory,
    checkpoint: bool,
    capture_facts: bool,
    limit: usize,
    scratch: Option<&crate::incremental::ReplayStore>,
    out: &mut impl Write,
) -> io::Result<Vec<(String, crate::incremental::FactFrame)>> {
    let mut frames = Vec::new();
    if checkpoint || capture_facts {
        let rejected: HashSet<_> = inv
            .warnings
            .iter()
            .chain(&inv.failures)
            .map(|d| d.file_path.as_str())
            .collect();
        // Do not retain more than the host's extraction pack budget.
        let mut remaining = if scratch.is_some() { PACK_LIMIT } else { limit };
        for f in &mut inv.files {
            let eligible = !f.skip && !f.language.is_empty();
            let mut save = eligible && !f.cached && !rejected.contains(f.path.as_str());
            let mut payload = None;
            if save && capture_facts {
                payload = (remaining > 0)
                    .then(|| Facts::capture(f, remaining.min(limit)).ok())
                    .flatten()
                    .filter(|bytes| bytes.len() <= remaining.min(limit));
                save = payload.is_some();
            }
            if checkpoint {
                let mut header = serde_json::json!({
                    "path": f.path, "language": f.language, "symbols": f.symbols.len(),
                });
                if save {
                    header["count"] = f.symbols.len().into();
                    if let Some(data) = &payload {
                        header["facts"] = serde_json::from_slice(data)?;
                    }
                }
                row(out, header)?;
                if save {
                    declaration_rows(out, f)?;
                }
                out.flush()?;
            }
            if let Some(data) = payload {
                remaining -= data.len();
                use crate::incremental::FactFrame;
                let frame = match scratch {
                    Some(store) => match store.save(&data) {
                        Ok(span) => FactFrame::Disk(span),
                        Err(_) => continue,
                    },
                    None => FactFrame::Memory(data),
                };
                frames.push((f.path.clone(), frame));
            }
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::syntax::http_routes;

    fn source() -> File {
        File {
            path: "constants.ts".into(),
            language: "TypeScript".into(),
            content: b"import { v as item } from './module'; export const url='/fetch';".to_vec(),
            ..File::default()
        }
    }

    fn rehydrate(mut file: File, data: &serde_json::Value) -> File {
        let packed = serde_json::to_vec(data).unwrap();
        let facts: Facts = serde_json::from_slice(&packed).unwrap();
        facts.install(&mut file);
        file
    }

    #[test]
    fn guarded_constant_spans_match_native_walks() {
        for (lang, path, src) in [
            ("TypeScript", "a.ts", "export const TARGET = 42;"),
            ("JavaScript", "a.js", "const TARGET = 42;"),
            (
                "Java",
                "A.java",
                "class A { static final int TARGET = 42; }",
            ),
            ("C#", "A.cs", "class A { public const int TARGET = 42; }"),
            ("Go", "a.go", "package a\nconst TARGET = 42\n"),
            ("PHP", "a.php", "<?php class A { const TARGET = 42; }"),
        ] {
            let input = || File {
                path: path.into(),
                language: lang.into(),
                content: src.as_bytes().to_vec(),
                ..File::default()
            };
            let mut file = input();
            let (_, backend) = syntax::families::lookup(lang).unwrap();
            let mut tree = None;
            let _ = backend.declarations(&mut file, true, false, Some(&mut tree));
            backend.project(&mut file, &tree.unwrap(), false);
            let data: serde_json::Value =
                serde_json::from_slice(&Facts::capture(&mut file, PACK_LIMIT).unwrap()).unwrap();
            assert!(data.get("constants").is_some(), "{lang}");
            assert!(!data["constants"].to_string().contains("TARGET"));
            let fresh = syntax::field_types::constants(&input(), None).unwrap();
            assert_eq!(&file.content[fresh[0].clone()], b"TARGET");
            let restored = rehydrate(input(), &data);
            assert_eq!(
                restored.facts.as_ref().unwrap().constant_sites.as_deref(),
                Some(fresh.as_slice()),
                "{lang}"
            );
            assert_eq!(
                syntax::field_types::constants(&restored, None).unwrap(),
                fresh
            );
            let mut changed = input();
            changed.content.push(b' ');
            let miss = rehydrate(changed, &data);
            assert!(miss
                .facts
                .as_ref()
                .is_none_or(|f| f.constant_sites.is_none()));
        }
    }

    #[test]
    fn guarded_http_projection_survives_frames_and_rejects_damage() {
        let mut file = source();
        let projection = http_routes::scan(&file).unwrap();
        file.project(crate::next::Projection::Http(projection.clone()));
        let packed = Facts::capture(&mut file, PACK_LIMIT).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &http_routes::scan(&file).unwrap(),
            &projection
        ));
        let mut frame: serde_json::Value = serde_json::from_slice(&packed).unwrap();
        let hit = rehydrate(source(), &frame);
        assert!(matches!(
            hit.projection(),
            Some(crate::next::Projection::Http(_))
        ));
        let facts = http_routes::scan(&hit).unwrap();
        assert!(facts.calls.is_empty() && facts.routes.is_empty());
        assert_eq!(facts.constants["url"].0.read(&hit.content), Some("/fetch"));
        assert!(facts.constants["url"].1);
        assert_eq!(facts.imports["item"].0.read(&hit.content), Some("./module"));
        assert_eq!(facts.imports["item"].1, "v");
        let encoded = std::str::from_utf8(&packed).unwrap();
        assert!(!encoded.contains("/fetch") && !encoded.contains("./module"));
        assert_eq!(facts.declared["item"], 1);
        assert_eq!(
            http_routes::cached(&hit).unwrap().get(),
            http_routes::cached(&file).unwrap().get()
        );

        for mutate in [
            |f: &mut File| f.path.push('x'),
            |f: &mut File| f.language = "JavaScript".into(),
            |f: &mut File| f.import_extension = Some(".tsx".into()),
            |f: &mut File| f.content[0] = b'I',
        ] {
            let mut changed = source();
            mutate(&mut changed);
            assert!(rehydrate(changed, &frame).projection().is_none());
        }
        frame["http"][1] = serde_json::json!("{}");
        assert!(rehydrate(source(), &frame).projection().is_none());
        frame["http"] = serde_json::json!({"invalid": 1});
        let fallback = rehydrate(source(), &frame);
        assert!(fallback.projection().is_none());
        assert_eq!(
            http_routes::scan(&fallback).unwrap().constants,
            projection.constants
        );
        let small = Facts::capture(&mut file, packed.len() - 1).unwrap();
        let legacy: serde_json::Value = serde_json::from_slice(&small).unwrap();
        assert!(legacy.get("http").is_none());
        assert!(rehydrate(source(), &legacy).projection().is_none());
    }
}
