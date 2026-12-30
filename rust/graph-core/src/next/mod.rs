//! A route is fixed for the lifetime of the companion. Both halves of a
//! mixed request share the inventory, ordered link passes and wire writer.
pub(crate) mod emit;
pub(super) mod facts;
pub(crate) mod gpu;
mod intern;
pub(crate) mod inventory;
pub(super) mod link;
pub(crate) mod pattern;
use crate::syntax::families;
use std::{io, sync::LazyLock};

pub(super) use inventory::populate;

enum Route {
    Off,
    All,
    Some(Vec<&'static str>),
}

static ROUTE: LazyLock<Result<Route, String>> = LazyLock::new(|| {
    let value = match std::env::var("ENTIRE_GRAPH_NEXT") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => return Ok(Route::Off),
        Err(_) => return Err("ENTIRE_GRAPH_NEXT must be UTF-8".into()),
    };
    match value.as_str() {
        "" | "off" => Ok(Route::Off),
        "all" => Ok(Route::All),
        _ => value
            .split(',')
            .map(|name| {
                families::FAMILIES
                    .iter()
                    .copied()
                    .find(|&f| f == name)
                    .ok_or_else(|| format!("unknown ENTIRE_GRAPH_NEXT family {name:?}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Route::Some),
    }
});

pub(super) fn validate() -> io::Result<()> {
    ROUTE
        .as_ref()
        .map(|_| ())
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why.clone()))
}

pub(crate) fn enabled() -> bool {
    matches!(&*ROUTE, Ok(Route::Some(_) | Route::All))
}

pub(crate) fn backend(language: &str) -> Option<&'static families::Backend> {
    if !enabled() {
        return None;
    }
    let (family, backend) = families::lookup(language)?;
    match &*ROUTE {
        Ok(Route::All) => Some(backend),
        Ok(Route::Some(selected)) if selected.contains(&family) => Some(backend),
        _ => None,
    }
}

pub(crate) fn selected(language: &str) -> bool {
    backend(language).is_some()
}

/// Mixed requests also run shared passes for unselected languages.
/// Only apply new family semantics to opted-in inputs. Direct unit tests
/// of a family run without the companion's route selection by default.
pub(crate) fn use_family(language: &str) -> bool {
    selected(language) || (cfg!(test) && matches!(&*ROUTE, Ok(Route::Off)))
}

pub(crate) fn scans(language: &str) -> bool {
    backend(language).is_some_and(|b| b.scans)
}

// A source view exposes only the facts its downstream readers need. The
// tree and all borrowed nodes stay with the parser worker.
pub(crate) enum Projection {
    Go(crate::syntax::go_dispatch::Projection),
    Zig(std::sync::Mutex<Option<Box<crate::syntax::zig_paths::Facts>>>),
    Terraform(std::sync::Mutex<Option<Box<crate::syntax::hcl::Terraform>>>),
    Proto(std::sync::Mutex<Option<Box<crate::syntax::references::Facts>>>),
    Ruby(std::sync::Mutex<Option<Box<crate::syntax::ruby_scopes::Facts>>>),
    Php(Box<crate::syntax::php_scopes::Facts>),
    Swift(std::sync::Mutex<Option<Box<crate::syntax::swift_receivers::Facts>>>),
    Lexical(std::sync::Arc<crate::syntax::lexical::Scopes>),
    Http(std::sync::Arc<crate::syntax::http_routes::Facts>),
    ObjectiveC(Box<crate::syntax::objc::Facts>),
    Java {
        lexical: std::sync::Arc<crate::syntax::lexical::Scopes>,
        receivers: std::sync::Mutex<Option<Box<crate::syntax::java_scopes::Facts>>>,
        members: Option<std::sync::Arc<crate::syntax::java_scopes::Members>>,
    },
    Python {
        imports: std::sync::Arc<crate::syntax::python_scopes::ModuleImports>,
        classes: std::collections::HashMap<String, usize>,
    },
}

impl std::fmt::Debug for Projection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Go(_) => f.write_str("Go"),
            Self::Zig(_) => f.write_str("Zig"),
            Self::Terraform(_) => f.write_str("Terraform"),
            Self::Proto(_) => f.write_str("Proto"),
            Self::Ruby(_) => f.write_str("Ruby"),
            Self::Php(_) => f.write_str("Php"),
            Self::Swift(_) => f.write_str("Swift"),
            Self::Lexical(_) => f.write_str("Lexical"),
            Self::Http(_) => f.write_str("Http"),
            Self::ObjectiveC(_) => f.write_str("ObjectiveC"),
            Self::Java { .. } => f.write_str("Java"),
            Self::Python { .. } => f.write_str("Python"),
        }
    }
}

impl crate::model::File {
    pub(crate) fn projection(&self) -> Option<&Projection> {
        self.facts.as_ref()?.projection.as_deref()
    }

    pub(crate) fn project(&mut self, projection: Projection) {
        self.facts.get_or_insert_with(Default::default).projection = Some(Box::new(projection));
    }
}

pub(crate) struct Guard(pub &'static [u8]);

impl Guard {
    // The host already keys the enclosing declaration pack by extraction identity,
    // profile and policy. Additionally bind this optional projection to its exact
    // parser input and payload, independently of the declaration and answer hits.
    pub(crate) fn stamp(&self, file: &crate::model::File, data: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(self.0);
        for field in [
            file.language.as_bytes(),
            file.path.as_bytes(),
            file.import_extension
                .as_deref()
                .unwrap_or_default()
                .as_bytes(),
            file.content.as_slice(),
            data.as_bytes(),
        ] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field);
        }
        crate::model::digest_hex(&hash.finalize())
    }

    pub(crate) fn pack<T: serde::Serialize>(
        &self,
        file: &crate::model::File,
        value: &T,
    ) -> Option<Box<serde_json::value::RawValue>> {
        let data = serde_json::to_string(value).ok()?;
        // A string preserves bytes across checkpoint encoders which reorder keys.
        serde_json::value::to_raw_value(&(self.stamp(file, &data), data)).ok()
    }

    pub(crate) fn unpack<T: serde::de::DeserializeOwned>(
        &self,
        file: &crate::model::File,
        raw: &serde_json::value::RawValue,
    ) -> Option<T> {
        let (key, data): (String, String) = serde_json::from_str(raw.get()).ok()?;
        if self.stamp(file, &data) != key {
            return None;
        }
        serde_json::from_str(&data).ok()
    }
}
