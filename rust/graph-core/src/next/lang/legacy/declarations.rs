//! Structural COBOL and Fortran scanners. References use declaration ordinals
//! until symbols::records assigns compound IDs, including duplicate suffixes.
use crate::model::*;
use std::collections::{HashMap, HashSet};

macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::LazyLock<crate::next::pattern::Regex> =
            std::sync::LazyLock::new(|| crate::next::pattern::Regex::new($pattern));
        &*RE
    }};
}

#[path = "cobol.rs"]
mod cobol;
#[path = "fortran.rs"]
mod fortran;
#[path = "bindings.rs"]
mod resolve;
pub use resolve::resolve;

#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct References {
    copies: Vec<(usize, String)>,
    uses: Vec<Use>,
    access: HashMap<usize, Access>,
    calls: Vec<Call>,
    parents: Vec<Option<Scope>>,
    block_parents: Vec<Scope>,
    // A separate submodule's host is named, not a same-file parent.
    hosts: HashMap<usize, String>,
    #[serde(with = "scope_names")]
    names: HashMap<Scope, Names>,
}

// A Fortran BLOCK introduces lexical bindings without introducing a symbol.
// Keep the enclosing symbol as the source of every call in the block.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
struct Scope {
    symbol: usize,
    block: Option<usize>,
}

impl Scope {
    fn unit(symbol: usize) -> Self {
        Self {
            symbol,
            block: None,
        }
    }
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Names {
    bindings: HashMap<String, Binding>,
    uses: Vec<usize>,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
enum Binding {
    Dummy,
    ProcedurePointer,
    StatementFunction,
    Array,
    Intrinsic,
    External,
}

#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
struct Access {
    private: bool,
    public_names: HashMap<String, bool>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Use {
    line: usize,
    module: String,
    only: bool,
    names: HashMap<String, String>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Call {
    scope: Scope,
    line: usize,
    #[serde(deserialize_with = "call_kind")]
    kind: CallKind,
    name: String,
}

#[derive(Default)]
struct Source {
    entities: Vec<Entity>,
    refs: References,
    stack: Vec<usize>,
    blocks: Vec<(Scope, String)>,
    error: Option<usize>,
}

impl Source {
    fn scope(&self) -> Option<Scope> {
        let symbol = *self.stack.last()?;
        match self.blocks.last() {
            Some((scope, _)) if scope.symbol == symbol => Some(*scope),
            _ => Some(Scope::unit(symbol)),
        }
    }

    fn open(&mut self, kind: &str, name: &str, signature: &str, line: usize) {
        let parent = self.scope();
        let qualified = match parent {
            Some(scope) => format!("{}.{}", self.entities[scope.symbol].name, name),
            None => name.to_owned(),
        };
        self.refs.parents.push(parent);
        self.stack.push(self.entities.len());
        self.entities.push(Entity {
            kind: kind.into(),
            name: qualified,
            signature: normalize(signature),
            start_line: line,
            ..Default::default()
        });
    }

    fn close_to(&mut self, depth: usize, end: usize) {
        while self.stack.len() > depth {
            let Some(symbol) = self.stack.pop() else {
                break;
            };
            while self
                .blocks
                .last()
                .is_some_and(|(scope, _)| scope.symbol == symbol)
            {
                self.error.get_or_insert(end);
                self.blocks.pop();
            }
            let entity = &mut self.entities[symbol];
            entity.end_line = end.max(entity.start_line);
        }
    }

    fn call(&mut self, kind: &'static str, name: &str, line: usize) {
        if let Some(scope) = self.scope() {
            self.refs.calls.push(Call {
                scope,
                line,
                kind,
                name: name.to_ascii_lowercase(),
            });
        }
    }
}

fn scan(file: &File, lines: &[&str]) -> Source {
    let mut src = Source::default();
    if file.language == "COBOL" {
        cobol::scan(&file.path, lines, &mut src);
    } else {
        fortran::scan(&file.path, lines, &mut src);
    }
    src.close_to(0, lines.len());
    src
}

pub fn parse(file: &File) -> Parsed {
    let text = String::from_utf8_lossy(&file.content);
    let lines: Vec<_> = text.lines().collect();
    let mut src = scan(file, &lines);
    for e in &mut src.entities {
        let block = lines[e.start_line - 1..e.end_line].join("\n");
        e.body_hash = hash(&normalize(&block));
        e.fingerprint = crate::syntax::fingerprint(e, &block);
    }
    let mut parsed = Parsed {
        entities: src.entities,
        legacy: Some(Box::new(src.refs)),
        ..Default::default()
    };
    if let Some(line) = src.error {
        parsed.failures.push(crate::syntax::diagnostic(
            &file.path,
            "E_PARSE_ERROR",
            format!("invalid {} declaration at line {line}", file.language),
        ));
    }
    parsed
}

type CallKind = &'static str;

fn call_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let value = <String as serde::Deserialize>::deserialize(d)?;
    ["program", "perform", "io_handler", "function", "subroutine"]
        .into_iter()
        .find(|s| *s == value)
        .ok_or_else(|| serde::de::Error::custom("invalid cached call kind"))
}

mod scope_names {
    use super::*;
    use serde::{Deserialize, Serialize};

    pub(super) fn serialize<S: serde::Serializer>(
        names: &HashMap<Scope, Names>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        names.iter().collect::<Vec<_>>().serialize(s)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<HashMap<Scope, Names>, D::Error> {
        Ok(Vec::<(Scope, Names)>::deserialize(d)?.into_iter().collect())
    }
}

#[cfg(test)]
#[path = "../../../legacy/tests.rs"]
mod tests;

#[cfg(test)]
pub fn cached_references(file: &File) -> std::io::Result<Box<References>> {
    let text = String::from_utf8_lossy(&file.content);
    let src = scan(file, &text.lines().collect::<Vec<_>>());
    // Boundary symbols such as tool handlers follow the scanned declarations.
    if src.entities.len() > file.symbols.len()
        || src
            .entities
            .iter()
            .zip(&file.symbols)
            .any(|(e, s)| e.kind != s.kind.as_str() || e.name != s.qualified_name)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cached declaration mismatch",
        ));
    }
    Ok(Box::new(src.refs))
}
