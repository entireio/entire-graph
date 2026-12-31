//! Structural and registration projections of the current source views.
//!
//! Positions identify occurrences, not names: two equal declarations must
//! still count twice. The backing file owns the source, spans, published ids
//! and language-specific syntax. Index it instead of making a second copy.
//! Nothing here outlives this request or participates in cache identity.
pub(crate) mod structural;

use super::intern::{FileNames, Local, Name, Names, Remap};
use crate::{
    model::{Diagnostic, File, Inventory, Symbol},
    symbols,
};
use std::{collections::HashMap, num::TryFromIntError, sync::mpsc, thread};

#[derive(Clone, Copy)]
struct Position {
    file: u32,
    symbol: u32,
}

impl Position {
    fn symbol(self, inv: &Inventory) -> &Symbol {
        &inv.files[self.file as usize].symbols[self.symbol as usize]
    }
}

// A folded Pascal spelling never competes with another language's exact
// spelling. Fold before interning, once per occurrence, on the file worker.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TypeName<T> {
    Exact(T),
    Folded(T),
}

impl TypeName<Local> {
    fn read<'a>(
        fold: bool,
        name: &'a str,
        names: &mut FileNames<'a>,
    ) -> Result<Self, TryFromIntError> {
        if fold {
            Ok(Self::Folded(names.intern(name.to_lowercase())?))
        } else {
            Ok(Self::Exact(names.intern(name)?))
        }
    }

    fn resolve(self, map: &Remap) -> TypeName<Name> {
        match self {
            Self::Exact(n) => TypeName::Exact(map.resolve(n)),
            Self::Folded(n) => TypeName::Folded(map.resolve(n)),
        }
    }
}

#[derive(Default)]
struct Interface {
    types: Vec<(Position, TypeName<Local>)>,
    partials: Vec<(Position, [Local; 3])>,
    routes: Vec<Position>,
}

#[derive(Default)]
struct Body {
    // Unbound method and field owners, in source record order.
    owners: Vec<(Position, TypeName<Local>)>,
}

#[derive(Default)]
struct FileFacts<'a> {
    names: FileNames<'a>,
    interface: Interface,
    body: Body,
}

impl<'a> FileFacts<'a> {
    fn project(file: &'a File, index: usize, full: bool) -> Result<Self, TryFromIntError> {
        let mut facts = Self::default();
        let policy = symbols::rules(&file.language);
        let file_id = u32::try_from(index)?;
        for (ordinal, s) in file.symbols.iter().enumerate() {
            let pos = Position {
                file: file_id,
                symbol: u32::try_from(ordinal)?,
            };
            let names = &mut facts.names;
            if symbols::type_like(&s.kind) {
                let name = TypeName::read(policy.fold_names, &s.name, names)?;
                facts.interface.types.push((pos, name));
                if full
                    && policy.partial_types
                    && s.signature.split_whitespace().any(|t| t == "partial")
                {
                    let key = [
                        names.intern(s.language.as_str())?,
                        names.intern(s.kind.as_str())?,
                        names.intern(s.qualified_name.as_str())?,
                    ];
                    facts.interface.partials.push((pos, key));
                }
            } else if s.kind == "route" {
                facts.interface.routes.push(pos);
            } else if s.container_id.is_empty() && matches!(s.kind.as_str(), "method" | "field") {
                if let Some(owner) = symbols::parent(&s.qualified_name) {
                    let name = TypeName::read(policy.fold_names, owner, names)?;
                    facts.body.owners.push((pos, name));
                }
            }
        }
        Ok(facts)
    }
}

#[derive(Default)]
pub(super) struct Store {
    types: HashMap<TypeName<Name>, Vec<Position>>,
    partials: Vec<(Position, [Name; 3])>,
    anchors: HashMap<[Name; 3], Position>,
    owners: Vec<(Position, TypeName<Name>)>,
    routes: Vec<Position>,
}

impl Store {
    // Merge complete files, retaining order even for duplicates and shadows.
    fn extend<'a>(
        &mut self,
        inv: &Inventory,
        names: &mut Names<'a>,
        file: FileFacts<'a>,
    ) -> Result<(), TryFromIntError> {
        let map = names.merge(file.names)?;
        for (pos, name) in file.interface.types {
            self.types.entry(name.resolve(&map)).or_default().push(pos);
        }
        for (pos, local) in file.interface.partials {
            let key = local.map(|id| map.resolve(id));
            self.partials.push((pos, key));
            let anchor = self.anchors.entry(key).or_insert(pos);
            let candidate = pos.symbol(inv);
            let current = anchor.symbol(inv);
            if (&candidate.file_path, candidate.start_line)
                < (&current.file_path, current.start_line)
            {
                *anchor = pos;
            }
        }
        self.owners.extend(
            file.body
                .owners
                .into_iter()
                .map(|(pos, name)| (pos, name.resolve(&map))),
        );
        self.routes.extend(file.interface.routes);
        Ok(())
    }

    pub(super) fn collect(inv: &Inventory) -> Result<Self, Box<Diagnostic>> {
        let mut store = Self::default();
        let mut names = Names::default();
        let workers = inv.workers.max(1).min(inv.files.len().max(1));
        // One stripe runs on this thread. Each sibling can queue at most
        // one complete file while the reducer catches up. Dropping all
        // receivers on an error unblocks senders before the scope joins.
        thread::scope(|scope| {
            let mut queues = Vec::with_capacity(workers - 1);
            for stripe in 1..workers {
                let (tx, rx) = mpsc::sync_channel(1);
                queues.push(rx);
                scope.spawn(move || {
                    for i in (stripe..inv.files.len()).step_by(workers) {
                        let file = FileFacts::project(&inv.files[i], i, inv.full);
                        if tx.send(file).is_err() {
                            break;
                        }
                    }
                });
            }
            let mut symbol_count = 0usize;
            for (i, file) in inv.files.iter().enumerate() {
                let projected = match i % workers {
                    0 => FileFacts::project(file, i, inv.full),
                    stripe => queues[stripe - 1]
                        .recv()
                        .unwrap_or_else(|_| FileFacts::project(file, i, inv.full)),
                };
                symbol_count = symbol_count.saturating_add(file.symbols.len());
                projected.and_then(|facts| {
                    u32::try_from(symbol_count)?;
                    store.extend(inv, &mut names, facts)
                }).map_err(|_| {
                    Box::new(Diagnostic {
                        code: "E_FACTS_LIMIT_EXCEEDED".into(),
                        severity: "warning".into(),
                        file_path: file.path.clone(),
                        language: file.language.clone(),
                        effect_scope: "repository".into(),
                        effect_on_semantic_completeness: "resolution skipped because the request's facts exceed the index limit".into(),
                        detail: "a file, symbol or interned name exceeds the 32-bit address space".into(),
                    })
                })?;
            }
            Ok(store)
        })
    }

    pub(super) fn route_names<'a>(
        &'a self,
        inv: &'a Inventory,
    ) -> impl Iterator<Item = String> + 'a {
        self.routes.iter().map(|pos| pos.symbol(inv).name.clone())
    }
}
