//! Local extraction frames and independent, optional resolution frames.
//! A rejected resolution never invalidates a usable declaration hit.
use crate::model::{CppMetadata, File, Inventory, LocalFacts, Symbol, VueDeclaration};
use crate::next::emit::{declaration_rows, row};
use crate::{legacy, manifests, syntax};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{self, BufRead, Read, Write};

// Matches the host extraction pack ceiling.
pub(super) const PACK_LIMIT: usize = 192 << 20;

#[derive(Deserialize)]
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
// their masks from the original bytes on a hit. Optional tree projections
// have demand-driven readers and do not outlive the current request.
#[derive(Serialize, Deserialize)]
pub(super) struct Facts {
    version: u8,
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
}

impl Facts {
    // Move large collections out and back instead of cloning the trees
    // of file-local facts or retaining a second decoded copy at link time.
    fn capture(f: &mut File) -> serde_json::Result<Vec<u8>> {
        let facts = Self {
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
        };
        let data = serde_json::to_vec(&facts);
        facts.install(f);
        data
    }

    fn install(self, f: &mut File) {
        f.facts = self.local;
        f.import_sites = self.imports;
        f.call_exclusions = self.calls;
        f.module_sites = self.modules;
        f.manifest = self.manifest;
        f.legacy = self.legacy;
        f.powershell = self.powershell;
        f.objcpp = self.objcpp;
        f.solidity = self.solidity;
        f.blood = self.blood;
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

// The source header gives the exact JSON byte count, excluding the LF.
// Broken framing is a protocol error. An intact but unusable payload is a
// cache miss and must never prevent this file from being linked afresh.
pub(super) fn read_resolution(
    file: &mut File,
    input: &mut impl BufRead,
    size: usize,
    remaining: &mut usize,
) -> io::Result<()> {
    if size == 0 {
        return Ok(());
    }
    if size > *remaining {
        let mut frame = input.by_ref().take(size as u64);
        if io::copy(&mut frame, &mut io::sink())? != size as u64 {
            return Err(io::Error::other("truncated resolution frame"));
        }
    } else {
        *remaining -= size;
        let mut data = vec![0; size];
        input.read_exact(&mut data)?;
        file.resolution = crate::incremental::decode(&data, file.content.len());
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
    out: &mut impl Write,
) -> io::Result<Vec<(String, Vec<u8>)>> {
    let mut frames = Vec::new();
    if checkpoint || capture_facts {
        let rejected: HashSet<_> = inv
            .warnings
            .iter()
            .chain(&inv.failures)
            .map(|d| d.file_path.as_str())
            .collect();
        // Do not retain more than the host's extraction pack budget.
        let mut remaining = limit;
        for f in &mut inv.files {
            let eligible = !f.skip && !f.language.is_empty();
            let mut save = eligible && !f.cached && !rejected.contains(f.path.as_str());
            let mut payload = None;
            if save && capture_facts {
                payload = (remaining > 0)
                    .then(|| Facts::capture(f).ok())
                    .flatten()
                    .filter(|bytes| bytes.len() <= remaining);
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
                frames.push((f.path.clone(), data));
            }
        }
    }
    Ok(frames)
}
