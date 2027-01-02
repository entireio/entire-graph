// Shared by both Rust registries. Edition belongs to a source root, not a
// crate name (which can be renamed or repeated in another workspace).
use super::{directory, Manifest, Registry};
use toml::de::{DeTable, DeValue};

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize)]
pub(super) enum Edition {
    #[default]
    Unknown,
    Inherit,
    Legacy,
    Modern,
}

fn child<'a, 'b>(table: &'a DeTable<'b>, key: &str) -> Option<&'a DeTable<'b>> {
    match table.get(key)?.get_ref() {
        DeValue::Table(t) => Some(t),
        _ => None,
    }
}

impl Manifest {
    pub(super) fn read_editions(&mut self, table: &DeTable<'_>) {
        let read = |t: &DeTable<'_>| match t.get("edition").map(toml::Spanned::get_ref) {
            Some(DeValue::String(ed)) => match ed.as_ref() {
                "2015" | "2018" => Edition::Legacy,
                "2021" | "2024" => Edition::Modern,
                _ => Edition::Unknown,
            },
            _ => Edition::Unknown,
        };
        self.workspace_edition =
            child(table, "workspace").map(|ws| child(ws, "package").map(read).unwrap_or_default());
        if let Some(p) = child(table, "package") {
            self.edition = if !p.contains_key("edition") {
                Edition::Legacy // Cargo defaults an omitted edition to 2015.
            } else if child(p, "edition")
                .and_then(|e| e.get("workspace"))
                .is_some_and(|v| matches!(v.get_ref(), DeValue::Boolean(true)))
            {
                Edition::Inherit
            } else {
                read(p)
            };
        }
    }
}

pub(super) fn workspace<'a>(
    manifests: &'a [(&str, Manifest)],
    dir: &str,
    declares: impl Fn(&Manifest) -> bool,
) -> Option<&'a Manifest> {
    manifests
        .iter()
        .filter(|(path, m)| {
            let root = directory(path);
            declares(m)
                && (root.is_empty()
                    || dir == root
                    || dir.strip_prefix(root).is_some_and(|r| r.starts_with('/')))
        })
        .max_by_key(|(path, _)| path.len())
        .map(|(_, m)| m)
}

impl Registry {
    pub(super) fn record_edition(&mut self, root: String, edition: Edition) {
        self.editions
            .entry(root)
            .and_modify(|old| {
                if *old != edition {
                    *old = Edition::Unknown;
                }
            })
            .or_insert(edition);
    }

    pub(in crate::edges) fn array_borrows(&self, path: &str) -> Option<bool> {
        let key = if self.editions.contains_key(path) {
            path
        } else if let Some(owner) = self.reached.get(path) {
            owner.as_ref()?.1.split_once('#')?.1
        } else if let Some((_, target)) = self.target(path) {
            &target.dir
        } else {
            &self
                .roots
                .iter()
                .find(|(prefix, _)| path.starts_with(prefix))?
                .0
        };
        match self.editions.get(key)? {
            Edition::Legacy => Some(true),
            Edition::Modern => Some(false),
            _ => None,
        }
    }
}
