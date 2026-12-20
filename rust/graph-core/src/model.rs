use serde::Serialize;
use sha2::{Digest, Sha256};

pub fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))[..16].into()
}
pub fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Full-profile ABI and member resolution. Keep this sparse: ordinary C
// symbols and the other language frontends need none of these allocations.
#[derive(Default, Debug, Clone, Serialize)]
pub struct CppMetadata {
    pub c_linkage: bool,
    pub owners: Vec<String>,
    pub definition_name: String,
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct Entity {
    pub cpp: Option<Box<CppMetadata>>,
    pub kind: String,
    pub name: String,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub body_hash: String,
    pub fingerprint: String,
    pub local: bool,
    pub bodyless: bool,
    pub source_start_byte: usize,
    pub source_end_byte: usize,
    pub name_line: usize,
    pub parameter_names: Option<Vec<String>>,
    pub signature_types: Option<Box<(String, String)>>,
}
#[derive(Default, Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
    pub effect_on_semantic_completeness: String,
    pub effect_scope: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}
#[derive(Default, Debug)]
pub struct Parsed {
    pub entities: Vec<Entity>,
    pub failures: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
}
#[derive(Default, Debug, Serialize)]
pub struct File {
    pub record_type: &'static str,
    pub id: String,
    pub path: String,
    pub blob: String,
    pub language: String,
    pub bytes: usize,
    #[serde(skip)]
    pub content: Vec<u8>,
    #[serde(skip)]
    pub skip: bool,
    #[serde(skip)]
    pub symbols: Vec<Symbol>,
    #[serde(skip)]
    pub failures: Vec<Diagnostic>,
}
#[derive(Default, Debug)]
pub struct Inventory {
    pub scope_timeout: Option<(u64, String)>,
    pub full: bool,
    pub manifests: std::collections::BTreeMap<String, Vec<u8>>,
    pub root: String,
    pub key: String,
    pub commit: String,
    pub tree: String,
    pub files: Vec<File>,
    pub warnings: Vec<Diagnostic>,
    pub failures: Vec<Diagnostic>,
}
#[derive(Default, Debug, Clone, Serialize)]
pub struct Symbol {
    #[serde(skip)]
    pub name_line: usize,
    #[serde(skip)]
    pub signature_types: Option<Box<(String, String)>>,
    #[serde(skip)]
    pub parameter_names: Option<Vec<String>>,
    #[serde(skip)]
    pub cpp: Option<Box<CppMetadata>>,
    pub record_type: &'static str,
    pub id: String,
    pub stable_id_version: &'static str,
    pub kind: String,
    pub name: String,
    pub qualified_name: String,
    pub file_path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
    pub body_hash: String,
    pub language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub container_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip)]
    pub local: bool,
    #[serde(skip)]
    pub bodyless: bool,
    #[serde(skip)]
    pub source_start_byte: usize,
    #[serde(skip)]
    pub source_end_byte: usize,
}
#[derive(Default, Debug, Clone, Serialize)]
pub struct Relation {
    pub record_type: &'static str,
    pub from_id: String,
    pub to_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(serialize_with = "number")]
    pub confidence: f64,
    pub reason: String,
    pub relation_scope: String,
    pub resolution: String,
    pub target_kind: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Evidence>,
    pub warning_codes: Vec<String>,
    #[serde(skip_serializing_if = "zero")]
    pub evidence_dropped: usize,
    pub provenance: String,
}

pub fn number<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 {
        s.serialize_u64(*v as u64)
    } else {
        s.serialize_f64(*v)
    }
}

fn zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct Evidence {
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_path: String,
    #[serde(skip_serializing_if = "zero")]
    pub start_line: usize,
    #[serde(skip_serializing_if = "zero")]
    pub end_line: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}
impl Evidence {
    pub fn new(kind: &str, path: &str, start: usize, end: usize, detail: &str) -> Self {
        Self {
            kind: kind.into(),
            file_path: path.into(),
            start_line: start,
            end_line: end,
            detail: detail.into(),
        }
    }
    pub fn symbol(kind: &str, s: &Symbol, detail: &str) -> Self {
        Self::new(kind, &s.file_path, s.start_line, s.end_line, detail)
    }
}
