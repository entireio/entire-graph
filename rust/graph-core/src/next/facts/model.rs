use serde::Serialize;
use sha2::{Digest, Sha256};

pub(crate) fn digest_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

pub fn hash(s: &str) -> String {
    digest_hex(&Sha256::digest(s.as_bytes())[..8])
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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum VueDeclaration {
    Method {
        template: bool,
    },
    Option,
    TemplateNames(Vec<String>),
    Computed,
    Watch(String),
    Factory {
        pinia: bool,
        members: std::collections::HashMap<String, usize>,
    },
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct Entity {
    #[serde(skip)]
    pub vue: Option<Box<VueDeclaration>>,
    pub cpp: Option<Box<CppMetadata>>,
    pub kind: String,
    pub name: String,
    pub signature: String,
    /// The signature as written when `signature` shows redacted values. The
    /// ID digest of an overloaded name is taken over this one, so redaction
    /// never re-keys a symbol.
    #[serde(skip)]
    pub id_signature: Option<Box<str>>,
    pub start_line: usize,
    pub end_line: usize,
    pub body_hash: String,
    pub fingerprint: String,
    #[serde(skip)]
    pub recovered: bool,
    pub local: bool,
    pub bodyless: bool,
    pub source_start_byte: usize,
    pub source_end_byte: usize,
    #[serde(skip)]
    pub js_block: std::ops::Range<u32>,
    /// Separate the two EJS source views until container IDs are assigned.
    #[serde(skip)]
    pub ejs_browser: bool,
    #[serde(skip)]
    pub js_object_owner: u32,
    /// Declaration end byte of the Lua table that owns this member.
    /// Only needed until container IDs are assigned.
    #[serde(skip)]
    pub lua_owner: Option<usize>,
    pub name_line: usize,
    pub declaration_line: usize,
    pub parameter_names: Option<Vec<String>>,
    /// Callables carry (parameter types, return type). SystemVerilog interface
    /// ports carry (interface name, internal signal), with an empty signal
    /// unless the header exposes the signal under an external name.
    pub signature_types: Option<Box<(String, String)>>,
    /// A test marker (annotation, attribute or decorator) makes this
    /// callable a test whatever its name.
    #[serde(skip)]
    pub test_marker: bool,
}
#[derive(Default, Debug, Clone, Serialize, serde::Deserialize)]
#[serde(default)]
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
    pub(crate) python_field_stamp: Option<Box<[u8; 32]>>,
    pub(crate) proto: Option<Box<crate::syntax::references::Facts>>,
    pub(crate) relation_text: std::sync::OnceLock<Option<String>>,
    // Unambiguous component-local calls: caller and target declaration byte
    // offsets, followed by the 1-based call-site line in the original source.
    pub(crate) component_calls: Vec<(usize, usize, usize)>,
    pub(crate) manifest: Option<Box<crate::manifests::Manifest>>,
    /// The first tree is usable. Only its declaration retry ran out of time.
    pub(crate) recovery_timed_out: bool,
    pub(crate) rattle: Option<Box<crate::syntax::rattle::Facts>>,
    pub(crate) bare_calls: Option<Box<crate::syntax::bare_calls::Facts>>,
    pub objcpp: Option<Box<crate::syntax::c_family::objcpp::Facts>>,
    pub(crate) namespace_sites: Option<Box<crate::syntax::namespaces::Sites>>,
    pub legacy: Option<Box<crate::legacy::References>>,
    pub(crate) import_sites: Option<Box<crate::syntax::import_context::Sites>>,
    pub call_exclusions: crate::syntax::call_sites::Exclusions,
    pub(crate) scala: Option<Box<crate::syntax::call_sites::scala::Declarations>>,
    pub module_sites: Option<Box<crate::syntax::module_sites::Sites>>,
    pub powershell: Option<Box<crate::syntax::powershell::Script>>,
    pub solidity: Option<Box<crate::syntax::solidity::Facts>>,
    pub blood: Option<Box<crate::syntax::blood::Facts>>,
    pub entities: Vec<Entity>,
    pub failures: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub(crate) sql: Option<crate::syntax::SqlDetected>,
}
// Only file-local syntax belongs here. These scans are demand-driven:
// a new declaration elsewhere may require a previously unused scan.
#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalFacts {
    #[serde(skip)]
    pub(crate) constant_sites: Option<Box<[std::ops::Range<usize>]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) component_calls: Option<Box<[(usize, usize, usize)]>>,
    #[serde(skip)]
    pub(crate) desktop: Option<Box<crate::syntax::desktop_bridge::Endpoints>>,
    #[serde(skip)]
    pub(crate) rust: Option<Box<crate::syntax::rust_receivers::PendingFacts>>,
    #[serde(skip)]
    pub(crate) bindings: Option<Box<crate::syntax::local_bindings::Projection>>,
    #[serde(skip)]
    pub(crate) javascript: Option<Box<crate::syntax::js_scopes::Projection>>,
    #[serde(skip)]
    pub(crate) python: Option<Box<crate::syntax::python_scopes::Projection>>,
    #[serde(skip)]
    pub(crate) python_field_stamp: Option<Box<[u8; 32]>>,
    pub(crate) receivers: Option<crate::syntax::receiver_code::Mask>,
    #[serde(skip)]
    pub(crate) projection: Option<Box<crate::next::Projection>>,
    #[serde(skip)]
    pub(crate) rattle: Option<Box<crate::syntax::rattle::Facts>>,
    pub(crate) bare_calls: Option<Box<crate::syntax::bare_calls::Facts>>,
    pub scala: Option<Box<crate::syntax::call_sites::scala::Declarations>>,
    #[serde(with = "lazy_facts")]
    pub values: std::sync::OnceLock<Vec<crate::syntax::go_values::Site>>,
    #[serde(with = "lazy_facts")]
    pub scopes: std::sync::OnceLock<Vec<crate::syntax::generics::Scope>>,
}
mod lazy_facts {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::OnceLock;

    pub fn serialize<T: Serialize, S: Serializer>(
        cell: &OnceLock<T>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        cell.get().serialize(s)
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<OnceLock<T>, D::Error> {
        Ok(Option::<T>::deserialize(d)?
            .map(OnceLock::from)
            .unwrap_or_default())
    }
}

// A failed parse (including a timeout) must leave the cell uninitialized.
// An empty successful scan, on the other hand, can be reused.
pub(crate) fn file_facts<T>(
    cell: &std::sync::OnceLock<Vec<T>>,
    scan: impl FnOnce() -> Option<Vec<T>>,
) -> &[T] {
    if cell.get().is_none() {
        if let Some(facts) = scan() {
            let _ = cell.set(facts);
        }
    }
    cell.get().map_or(&[], Vec::as_slice)
}

#[derive(Default, Debug, Serialize)]
pub struct File {
    /// Dotted built-in suffix for an aliased source. Never part of its identity.
    #[serde(skip)]
    pub(crate) import_extension: Option<Box<str>>,
    #[serde(skip)]
    pub(crate) manifest: Option<Box<crate::manifests::Declared>>,
    #[serde(skip)]
    pub(crate) kotlin: std::sync::OnceLock<std::sync::Arc<crate::syntax::kotlin_members::Facts>>,
    #[serde(skip)]
    pub(crate) namespace_sites:
        std::sync::OnceLock<Result<Box<crate::syntax::namespaces::Sites>, Box<Diagnostic>>>,
    #[serde(skip)]
    pub(crate) ocaml_types:
        std::sync::OnceLock<Result<Box<crate::syntax::ocaml_modules::TypeSites>, Box<Diagnostic>>>,
    // The dialect projection the relation scans read, computed once.
    #[serde(skip)]
    pub(crate) relation_text: std::sync::OnceLock<Option<String>>,
    /// Read through `File::sql`, which fills it when the parser did not.
    #[serde(skip)]
    pub(crate) sql: std::sync::OnceLock<crate::syntax::SqlDetected>,
    /// From the cache, until it is compared with what the neighbours say now.
    #[serde(skip)]
    pub(crate) decision: Option<crate::syntax::sql_fallback::Decision>,
    /// What the host found around a SQL file that this inventory lacks.
    #[serde(skip)]
    pub(crate) surroundings: Option<crate::syntax::sql_fallback::Surroundings>,
    /// The host sent this file as cached and it was read again.
    #[serde(skip)]
    pub(crate) reread: bool,
    #[serde(skip)]
    pub(crate) facts: Option<Box<LocalFacts>>,
    #[serde(skip)]
    pub objcpp: Option<Box<crate::syntax::c_family::objcpp::Facts>>,
    #[serde(skip)]
    pub solidity: Option<Box<crate::syntax::solidity::Facts>>,
    #[serde(skip)]
    pub blood: Option<Box<crate::syntax::blood::Facts>>,
    #[serde(skip)]
    pub module_sites: Option<Box<crate::syntax::module_sites::Sites>>,
    pub record_type: &'static str,
    pub id: String,
    pub path: String,
    pub blob: String,
    pub language: String,
    pub bytes: usize,
    #[serde(skip)]
    pub content: Vec<u8>,
    #[serde(skip)]
    pub(crate) import_sites: Option<Box<crate::syntax::import_context::Sites>>,
    #[serde(skip)]
    pub legacy: Option<Box<crate::legacy::References>>,
    #[serde(skip)]
    pub call_exclusions: crate::syntax::call_sites::Exclusions,
    #[serde(skip)]
    pub powershell: Option<Box<crate::syntax::powershell::Script>>,
    #[serde(skip)]
    pub script_sources: Vec<String>,
    #[serde(skip)]
    pub svelte_module: Option<std::ops::Range<usize>>,
    #[serde(skip)]
    pub template_tags: Vec<(usize, usize, String)>,
    /// Bare names a Svelte attribute takes as its value, with their offsets.
    #[serde(skip)]
    pub template_values: Vec<(usize, String)>,
    #[serde(skip)]
    pub vue_template: Vec<u8>,
    #[serde(skip)]
    pub vue_blocks: Vec<crate::fallback::vue::TemplateBlock>,
    #[serde(skip)]
    pub vue_setup: Option<std::ops::Range<usize>>,
    #[serde(skip)]
    pub skip: bool,
    #[serde(skip)]
    pub(crate) cached: bool,
    #[serde(skip)]
    pub(crate) resolution: Option<Box<crate::incremental::Resolution>>,
    #[serde(skip)]
    pub symbols: Vec<Symbol>,
    /// Python fields and their original ordinals during binding.
    #[serde(skip)]
    pub(crate) python_fields: Vec<(usize, Symbol)>,
    /// Temporary declaration and test ordinals, dropped with link inputs.
    #[serde(skip)]
    pub(crate) signature_jobs: Option<Box<[crate::edges::signature::Jobs]>>,
    #[serde(skip)]
    pub failures: Vec<Diagnostic>,
}

impl File {
    /// Drop syntax projections after binding. The final pass still needs
    /// declarations, source and any validated or newly captured resolution.
    pub(crate) fn release_link_inputs(&mut self) {
        let file = std::mem::take(self);
        *self = Self {
            record_type: file.record_type,
            id: file.id,
            path: file.path,
            blob: file.blob,
            language: file.language,
            bytes: file.bytes,
            content: file.content,
            skip: file.skip,
            cached: file.cached,
            resolution: file.resolution,
            symbols: file.symbols,
            failures: file.failures,
            sql: file.sql,
            ..Self::default()
        };
    }
}

#[derive(Default, Debug)]
pub struct Inventory {
    /// The language of each `.m` file, decided for the repository, a
    /// folder or the file (`inventory::m_verdict`).
    pub(crate) m_verdicts: std::collections::BTreeMap<String, crate::inventory::m_verdict::Verdict>,
    pub workers: usize,
    pub stream_flows: bool,
    pub scope_timeout: Option<(u64, String)>,
    pub full: bool,
    pub manifests: std::collections::BTreeMap<String, Vec<u8>>,
    /// Committed symlinks the host resolved to a listed file: link -> target.
    pub aliases: std::collections::BTreeMap<String, String>,
    pub root: String,
    pub key: String,
    pub commit: String,
    pub tree: String,
    pub files: Vec<File>,
    pub warnings: Vec<Diagnostic>,
    pub failures: Vec<Diagnostic>,
}
// Paths, languages, kinds and parent IDs repeat across many symbols in a file.
// A single pointer per field keeps symbols small. Empty values (in particular
// root container IDs) need neither an allocation nor a reference count.
#[derive(Default, Debug, Clone, Eq, PartialEq, PartialOrd, Ord, Hash, serde::Deserialize)]
#[serde(from = "String")]
pub struct SharedText(Option<std::sync::Arc<String>>);

impl SharedText {
    pub fn as_str(&self) -> &str {
        self.0.as_deref().map_or("", String::as_str)
    }
}
impl From<String> for SharedText {
    fn from(value: String) -> Self {
        Self((!value.is_empty()).then(|| std::sync::Arc::new(value)))
    }
}
impl From<&str> for SharedText {
    fn from(value: &str) -> Self {
        value.to_owned().into()
    }
}
impl std::ops::Deref for SharedText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl PartialEq<&str> for SharedText {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}
impl PartialEq<String> for SharedText {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}
impl PartialEq<SharedText> for String {
    fn eq(&self, other: &SharedText) -> bool {
        self == other.as_str()
    }
}
impl PartialEq<SharedText> for &str {
    fn eq(&self, other: &SharedText) -> bool {
        *self == other.as_str()
    }
}
impl std::fmt::Display for SharedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Default, Debug, Clone, serde::Deserialize)]
#[serde(default)]
pub struct Symbol {
    #[serde(skip)]
    pub vue: Option<Box<VueDeclaration>>,
    pub name_line: usize,
    pub declaration_line: usize,
    /// Preserves `Entity::signature_types` through overlays. For an interface
    /// port the pair is (interface name, internal signal or empty), and the
    /// callable signature pass skips it.
    pub signature_types: Option<Box<(String, String)>>,
    pub parameter_names: Option<Box<[String]>>,
    #[serde(skip)]
    pub cpp: Option<Box<CppMetadata>>,
    pub id: String,
    pub kind: SharedText,
    pub name: String,
    pub qualified_name: String,
    pub file_path: SharedText,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
    pub body_hash: Box<str>,
    pub language: SharedText,
    pub container_id: SharedText,
    pub aliases: Box<[String]>,
    pub recovered: bool,
    pub local: bool,
    pub bodyless: bool,
    pub source_start_byte: usize,
    pub source_end_byte: usize,
    pub js_block: std::ops::Range<u32>,
    pub js_object_owner: u32,
    /// `Entity::test_marker`; private parse metadata, never on the wire.
    #[serde(skip)]
    pub test_marker: bool,
}

impl Entity {
    pub fn relation_start(&self) -> usize {
        self.start_line.max(self.declaration_line)
    }
}
impl Symbol {
    pub fn relation_start(&self) -> usize {
        self.start_line.max(self.declaration_line)
    }

    // These are only used while constructing and serializing public records.
    pub fn release_wire_fields(&mut self) {
        self.body_hash = Box::default();
        self.aliases = Box::default();
    }
}

// Keep the wire order and omission rules stable without storing constant
// record and version strings on every symbol.
impl Serialize for Symbol {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let count = 12
            + usize::from(!self.container_id.is_empty())
            + usize::from(!self.aliases.is_empty())
            + usize::from(self.recovered);
        let mut row = serializer.serialize_struct("Symbol", count)?;
        row.serialize_field("record_type", "symbol")?;
        row.serialize_field("id", &self.id)?;
        row.serialize_field("stable_id_version", "compound-v1")?;
        row.serialize_field("kind", self.kind.as_str())?;
        row.serialize_field("name", &self.name)?;
        row.serialize_field("qualified_name", &self.qualified_name)?;
        row.serialize_field("file_path", self.file_path.as_str())?;
        row.serialize_field("start_line", &self.start_line)?;
        row.serialize_field("end_line", &self.end_line)?;
        row.serialize_field("signature", &self.signature)?;
        row.serialize_field("body_hash", &self.body_hash)?;
        row.serialize_field("language", self.language.as_str())?;
        if !self.container_id.is_empty() {
            row.serialize_field("container_id", self.container_id.as_str())?;
        }
        if !self.aliases.is_empty() {
            row.serialize_field("aliases", &self.aliases)?;
        }
        if self.recovered {
            row.serialize_field("recovered", &true)?;
        }
        row.end()
    }
}

// Raw, borrowed and interned rows share a single wire schema.
pub type Relation = RelationFields<String>;
#[derive(Default, Debug, Clone, Serialize, serde::Deserialize)]
#[serde(
    default,
    bound(
        serialize = "T: Serialize + AsRef<str>",
        deserialize = "T: serde::Deserialize<'de> + Default"
    )
)]
pub struct RelationFields<T> {
    // One-based ordinal on private provider frames only.
    #[serde(skip_serializing_if = "zero")]
    pub flow_file: usize,
    #[serde(skip_deserializing)]
    pub record_type: &'static str,
    pub from_id: T,
    pub to_id: T,
    #[serde(rename = "type")]
    pub kind: T,
    #[serde(serialize_with = "number")]
    pub confidence: f64,
    pub reason: T,
    pub relation_scope: T,
    pub resolution: T,
    pub target_kind: T,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<EvidenceFields<T>>,
    pub warning_codes: Vec<T>,
    #[serde(skip_serializing_if = "zero")]
    pub evidence_dropped: usize,
    pub provenance: T,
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

fn empty_text<T: AsRef<str>>(text: &T) -> bool {
    text.as_ref().is_empty()
}

pub type Evidence = EvidenceFields<String>;
#[derive(Default, Debug, Clone, Serialize, serde::Deserialize)]
#[serde(
    default,
    bound(
        serialize = "T: Serialize + AsRef<str>",
        deserialize = "T: serde::Deserialize<'de> + Default"
    )
)]
pub struct EvidenceFields<T> {
    pub kind: T,
    #[serde(skip_serializing_if = "empty_text")]
    pub file_path: T,
    #[serde(skip_serializing_if = "zero")]
    pub start_line: usize,
    #[serde(skip_serializing_if = "zero")]
    pub end_line: usize,
    #[serde(skip_serializing_if = "empty_text")]
    pub detail: T,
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
