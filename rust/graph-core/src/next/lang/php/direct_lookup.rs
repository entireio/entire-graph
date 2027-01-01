use super::*;

// Whether the caller spells a call to `name` bare (`name(`) and/or rooted
// (`\name(`). A namespace-qualified spelling (`A\name(`) counts as neither.
fn php_call_spellings(file: &File, from: Option<&Symbol>, name: &str) -> (bool, bool) {
    let range = from.map_or(0..file.content.len(), |s| {
        s.source_start_byte..s.source_end_byte
    });
    let Some(text) = file.content.get(range).map(String::from_utf8_lossy) else {
        return (false, false);
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut bare, mut rooted) = (false, false);
    for (at, _) in text.match_indices(name) {
        let after = &text[at + name.len()..];
        if after.starts_with(word) || !after.trim_start().starts_with('(') {
            continue;
        }
        let before = &text[..at];
        match before.chars().next_back() {
            Some(c) if word(c) || matches!(c, '$' | '>' | ':') => {}
            Some('\\') => {
                let qualifier = before[..before.len() - 1].chars().next_back();
                if qualifier.is_some_and(word) {
                    continue;
                }
                rooted = true;
            }
            _ => {
                // `function name(` declares, it does not call.
                if !before.trim_end().ends_with("function") {
                    bare = true;
                }
            }
        }
    }
    (bare, rooted)
}

impl Calls<'_> {
    pub(super) fn included_target<'s>(
        &self,
        from: Option<&Symbol>,
        name: &str,
        candidates: impl Iterator<Item = &'s Symbol>,
    ) -> Option<&'s Symbol> {
        // Including a file does not import its namespace. A bare call
        // in namespace N names N\f, else the global f.
        let caller = self
            .type_imports
            .namespace(&self.source.path, from.map_or(0, |s| s.source_start_byte));
        let namespace = |s: &Symbol| {
            self.type_imports
                .namespace(&s.file_path, s.source_start_byte)
        };
        let included: Vec<_> = candidates
            .filter(|s| {
                s.kind == "function"
                    && self
                        .php_included
                        .iter()
                        .any(|&i| self.modules.path(i) == s.file_path)
            })
            .filter(|s| namespace(s).eq_ignore_ascii_case(caller) || namespace(s).is_empty())
            .collect();
        let local: Vec<_> = included
            .iter()
            .copied()
            .filter(|s| !caller.is_empty() && namespace(s).eq_ignore_ascii_case(caller))
            .collect();
        // With both N\f and a global f included, the call site decides:
        // `f()` names N\f, `\f()` the global f. Read the caller's own
        // spellings; when both appear, do not guess.
        let global: Vec<_> = included
            .iter()
            .copied()
            .filter(|s| namespace(s).is_empty())
            .collect();
        let (bare, rooted) = php_call_spellings(self.source, from, name);
        let mut included = if local.is_empty() {
            if bare || rooted {
                included
            } else {
                vec![]
            }
        } else if global.is_empty() {
            // Only a bare `f()` names N\f; `\Other\f()` names neither.
            if bare && !rooted {
                local
            } else {
                vec![]
            }
        } else {
            match (bare, rooted) {
                (true, false) => local,
                (false, true) => global,
                _ => vec![],
            }
        }
        .into_iter();

        match (included.next(), included.next()) {
            (Some(to), None) => Some(to),
            _ => None,
        }
    }
}

impl Calls<'_> {
    // Flow and asynchronous sites can bypass the PHP scanner.
    pub(super) fn php_imported_call(
        &self,
        from: Option<&Symbol>,
        name: &str,
    ) -> Option<Vec<Relation>> {
        let from = from?;
        let spec = self.type_imports.php_function_import(
            &self.source.path,
            from.source_start_byte,
            name,
        )?;
        Some(
            self.modules
                .php_function(spec)
                .filter(|to| to.id != from.id)
                .map(|to| {
                    resolved_call(
                        from,
                        to,
                        0.86,
                        "direct call expression resolved through import path",
                        "module",
                        "import_resolved",
                    )
                })
                .into_iter()
                .collect(),
        )
    }
}
