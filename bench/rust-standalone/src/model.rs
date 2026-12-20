use serde::Serialize;
use sha2::{Digest, Sha256};

pub fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))[..16].into()
}
pub fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Default, Debug, Clone)]
pub struct Entity {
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
    #[cfg(feature = "parity")]
    pub name_line: usize,
    #[cfg(feature = "parity")]
    pub parameter_names: Option<Vec<String>>,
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
    pub warning_codes: Vec<String>,
    pub provenance: String,
}

pub fn number<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 {
        s.serialize_u64(*v as u64)
    } else {
        s.serialize_f64(*v)
    }
}
