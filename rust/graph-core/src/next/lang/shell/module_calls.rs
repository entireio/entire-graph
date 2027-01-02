//! Resolve sourced scripts with the caller's directory and shell effects.
use super::*;
use crate::syntax::bash_scopes::Need;
use crate::syntax::module_sites::Import;
// The checks of sourced files under way: a file, the `source` in it (none
// for the file as a whole), what it must leave alone, and whether the file
// is itself sourced.
type Seen = HashSet<(String, Option<usize>, Need, bool)>;

impl Modules<'_> {
    // A shell path in `language`. A literal path resolves beside the caller
    // or under the repository root. A path under the script's own directory
    // resolves beside the caller only, and only where it holds that
    // directory.
    pub(in crate::edges) fn shell_file(
        &self,
        f: &File,
        spec: &str,
        base: &Base,
        language: &str,
    ) -> Option<usize> {
        match base {
            Base::Unknown => None,
            Base::Caller => self.script_file(f, spec, language, true),
            Base::OwnDir { path, site } => {
                let trusted = self.trusted_sites(f).get(*site) == Some(&true);
                trusted
                    .then(|| self.script_file(f, path, language, false))
                    .flatten()
            }
        }
    }

    // Whether an import is in effect: always, unless it is a path under the
    // script's own directory that does not hold that directory.
    pub(in crate::edges) fn import_trusted(&self, f: &File, import: &Import) -> bool {
        if self.shell_hidden(f, import.runner.as_deref()) {
            return false;
        }
        match &import.base {
            Base::Unknown => false,
            Base::Caller => true,
            Base::OwnDir { site, .. } => self.trusted_sites(f).get(*site) == Some(&true),
        }
    }

    // The file an import names, through its base.
    pub(in crate::edges) fn import_file(&self, f: &File, import: &Import) -> Option<usize> {
        match &import.base {
            Base::Caller => self.module_file(f, import.target()),
            base => self.shell_file(f, &import.spec, base, &f.language),
        }
    }

    // Whether a shell function or alias named `runner`, defined in `f` or in
    // a file it sources, runs instead of that command.
    pub(in crate::edges) fn shell_hidden(&self, f: &File, runner: Option<&str>) -> bool {
        let Some(runner) = runner else {
            return false;
        };
        let slot = self
            .local
            .file(&f.path)
            .and_then(|i| self.shell_defines.get(&i));
        slot.is_some_and(|slot| {
            slot.get_or_init(|| {
                let mut names = HashSet::new();
                self.defines(f, &mut names, &mut HashSet::new());
                names
            })
            .contains(runner)
        })
    }

    // The functions and aliases `f` and every shell file it may source
    // define.
    fn defines(&self, f: &File, names: &mut HashSet<String>, seen: &mut HashSet<String>) {
        if seen.len() >= 64 || !seen.insert(f.path.clone()) {
            return;
        }
        let Some(shell) = shell(f) else {
            return;
        };
        names.extend(shell.effects.defines.iter().cloned());
        for (spec, base) in shell.sources.iter().filter_map(|s| s.target.as_ref()) {
            let found = match base {
                Base::Unknown => None,
                Base::Caller => self.script_file(f, spec, &f.language, true),
                Base::OwnDir { path, .. } => self.script_file(f, path, &f.language, false),
            };
            if let Some(i) = found {
                self.defines(&self.inv.files[i], names, seen);
            }
        }
    }

    // A script in `language` beside the caller or, with `root`, under the
    // repository root.
    fn script_file(&self, f: &File, spec: &str, language: &str, root: bool) -> Option<usize> {
        let local = |path: &str| {
            self.local
                .file(path)
                .filter(|&i| self.inv.files[i].language == language)
        };
        if spec.starts_with('/') || spec.is_empty() {
            return None;
        }
        local(&clean(directory(&f.path), spec))
            .or_else(|| root.then(|| local(&clean("", spec))).flatten())
    }

    // Which paths under the script's own directory in `f` hold that
    // directory, by site. Worked out once per file, then looked up.
    fn trusted_sites(&self, f: &File) -> &[bool] {
        let slot = self
            .local
            .file(&f.path)
            .and_then(|i| self.shell_sites.get(&i));
        let Some(slot) = slot else {
            return &[];
        };
        slot.get_or_init(|| {
            #[cfg(test)]
            self.shell_evaluations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let sites = shell(f).map_or(0, |s| s.sites.len());
            (0..sites)
                .map(|site| self.holds(f, site, false, &mut Seen::new(), 0))
                .collect()
        })
    }

    // Whether `site` of `f` holds the script's own directory: the file alone
    // trusts it, and each file sourced before it leaves alone what it needs.
    // `sourced`: `f` is itself sourced, so its `$0` names another script.
    fn holds(&self, f: &File, site: usize, sourced: bool, seen: &mut Seen, depth: usize) -> bool {
        let Some(site) = shell(f).and_then(|s| s.sites.get(site)) else {
            return false;
        };
        site.trusted
            && (site.guard.iter()).all(|(i, need)| self.leaves((f, sourced), *i, need, seen, depth))
    }

    // Whether the `index`th `source` of `f` leaves `need` alone: it runs a
    // shell file in the repository that changes nothing `need` names, and so
    // do the files that one sources in turn. A check already under way, as
    // in a cycle of files sourcing each other, is answered by that check.
    fn leaves(
        &self,
        (f, sourced): (&File, bool),
        index: usize,
        need: &Need,
        seen: &mut Seen,
        depth: usize,
    ) -> bool {
        const DEPTH: usize = 16;
        if depth >= DEPTH {
            return false;
        }
        if !seen.insert((f.path.clone(), Some(index), need.clone(), sourced)) {
            return true;
        }
        let Some(command) = shell(f).and_then(|s| s.sources.get(index)) else {
            return false;
        };
        let target = command
            .target
            .as_ref()
            .filter(|_| !(sourced && command.zero));
        let Some((spec, base)) = target else {
            return false;
        };
        let found = match base {
            Base::Unknown => None,
            Base::Caller => self.script_file(f, spec, &f.language, true),
            Base::OwnDir { path, site } => self
                .holds(f, *site, sourced, seen, depth + 1)
                .then(|| self.script_file(f, path, &f.language, false))
                .flatten(),
        };
        let Some(target) = found.map(|i| &self.inv.files[i]) else {
            return false;
        };
        if !seen.insert((target.path.clone(), None, need.clone(), true)) {
            return true;
        }
        let Some(shell) = shell(target) else {
            return false;
        };
        let effects = &shell.effects;
        !effects.opaque
            && !effects.redefines
            && !need
                .name
                .as_ref()
                .is_some_and(|n| effects.names.contains(n))
            && !(need.place && effects.moves)
            && (0..shell.sources.len())
                .all(|i| self.leaves((target, true), i, need, seen, depth + 1))
    }
}
// The own-directory analysis of a shell file.
fn shell(f: &File) -> Option<&crate::syntax::bash_scopes::Shell> {
    f.module_sites.as_deref().and_then(|s| s.shell.as_ref())
}

use std::ops::Range;
pub(super) struct Sources<'a> {
    unknown: Vec<&'a Range<usize>>,
    child: Vec<(&'a Range<usize>, &'a str)>,
}
impl Sources<'_> {
    pub(super) fn unknown_at(&self, at: usize) -> bool {
        self.unknown.iter().any(|scope| scope.contains(&at))
    }

    // Do not recover a child-only function by name outside its shell.
    pub(super) fn child_only<'s>(
        &self,
        at: usize,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> bool {
        self.child.iter().any(|(scope, path)| {
            !scope.contains(&at) && candidates.clone().any(|s| s.file_path == *path)
        })
    }
}
impl Modules<'_> {
    pub(super) fn shell_sources<'a>(
        &'a self,
        f: &File,
        sites: &'a crate::syntax::module_sites::Sites,
    ) -> Sources<'a> {
        let mut unknown_sources = Vec::new();
        let mut child_sources = Vec::new();
        if f.language == "Zsh" {
            for import in &sites.imports {
                match self.import_file(f, import) {
                    None => unknown_sources.push(&import.scope),
                    Some(i) if import.child_shell => {
                        child_sources.push((&import.scope, self.path(i)))
                    }
                    Some(_) => {}
                }
            }
        }

        Sources {
            unknown: unknown_sources,
            child: child_sources,
        }
    }

    pub(super) fn script_target(
        &self,
        f: &File,
        call: &crate::syntax::module_sites::Call,
    ) -> Option<&File> {
        // `python3() { ...; }` runs instead of the interpreter.
        if self.shell_hidden(f, call.runner.as_deref()) {
            return None;
        }
        let found = match (&call.base, call.language) {
            (Base::Caller, None) => self.module_file(f, &call.name),
            (base, language) => {
                self.shell_file(f, &call.name, base, language.unwrap_or(&f.language))
            }
        };

        let target = &self.inv.files[found?];
        (target.id != f.id).then_some(target)
    }
}
