//! TESTS relations from what a test calls, not only from its name. A test
//! function in a test file tests a symbol of another file when it calls the
//! symbol through an import the engine resolved, directly or through a
//! helper of its own file that it calls. Only resolved calls count: a name
//! in a string or comment is no call, and a call the engine could not
//! resolve, or resolved only by name, links nothing. JavaScript-family
//! specs are left to the spec pass, which links their test callbacks.

use crate::model::{Evidence, Inventory, Relation};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Evidence kind of a TESTS relation derived from a test's imported call.
pub(crate) const TEST_CALL: &str = "test_import_call";

const REASON: &str = "test calls the unit under test through a resolved import";

/// Whether `path` is a conventional test file, the rule
/// `IsConventionalTestPath` applies in the host.
pub(crate) fn test_path(path: &str) -> bool {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let Some((base, dirs)) = parts.split_last() else {
        return false;
    };
    if dirs.iter().any(|d| {
        matches!(
            d.to_ascii_lowercase().as_str(),
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testdata"
        )
    }) {
        return true;
    }
    let lower = base.to_ascii_lowercase();
    if lower.contains(".test.") || lower.contains(".spec.") {
        return true;
    }
    if ["_test.go", "_test.py", "_spec.rb", "_test.rs", "_tests.rs"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        || lower.starts_with("test_") && lower.ends_with(".py")
        || matches!(lower.as_str(), "test.rs" | "tests.rs")
    {
        return true;
    }
    let stem = base.rsplit_once('.').map_or(*base, |(stem, _)| stem);
    stem.ends_with("Test") || stem.ends_with("Tests") || stem.ends_with("TestCase")
}

#[derive(Default)]
pub(crate) struct Calls {
    // Test functions by id: whose name names a unit under test, in a test file.
    tests: HashMap<String, (String, usize, usize)>,
    // The other functions of test files: helpers a test may call.
    helpers: HashSet<String>,
    // Every symbol of a test file, never a unit under test here.
    in_tests: HashSet<String>,
    // A test's calls of helpers in its own file.
    local: BTreeMap<String, BTreeSet<String>>,
    // The import-resolved calls of each test or helper, by target.
    imported: HashMap<String, BTreeMap<String, Relation>>,
}

impl Calls {
    pub(crate) fn new(inv: &Inventory) -> Self {
        let mut this = Self::default();
        // A JavaScript-family test is a callback the spec pass links from
        // its file; a named function in a spec file is a helper.
        for f in inv.files.iter().filter(|f| {
            test_path(&f.path) && !super::js(&f.language) && !super::js_importer(&f.path)
        }) {
            for s in &f.symbols {
                this.in_tests.insert(s.id.clone());
                if !matches!(s.kind.as_str(), "function" | "method") {
                    continue;
                }
                if super::signature::subject(&s.name).is_some() {
                    this.tests
                        .insert(s.id.clone(), (f.path.clone(), s.start_line, s.end_line));
                } else {
                    this.helpers.insert(s.id.clone());
                }
            }
        }
        this
    }

    /// Records a resolved call from a test or a test-file helper. The edge
    /// itself is not changed.
    pub(crate) fn observe(&mut self, r: &Relation) {
        if self.in_tests.is_empty()
            || !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
            || r.target_kind != "symbol"
            || r.from_id == r.to_id
            || !(self.tests.contains_key(&r.from_id) || self.helpers.contains(&r.from_id))
        {
            return;
        }
        match r.resolution.as_str() {
            "import_resolved" if !self.in_tests.contains(&r.to_id) => {
                self.imported
                    .entry(r.from_id.clone())
                    .or_default()
                    .entry(r.to_id.clone())
                    .or_insert_with(|| r.clone());
            }
            "exact" if self.tests.contains_key(&r.from_id) && self.helpers.contains(&r.to_id) => {
                self.local
                    .entry(r.from_id.clone())
                    .or_default()
                    .insert(r.to_id.clone());
            }
            _ => {}
        }
    }

    /// Emits one TESTS relation per test and imported target, in id order.
    /// Run after the naming-convention pass: a pair it already relates keeps
    /// its relation, because the first relation of a pair is the one kept.
    pub(crate) fn finish(self, emit: &mut dyn FnMut(Relation)) {
        let mut tests: Vec<_> = self.tests.iter().collect();
        tests.sort();
        for (test, (path, start, end)) in tests {
            let mut targets = BTreeMap::new();
            let callers = std::iter::once(test).chain(self.local.get(test).into_iter().flatten());
            for caller in callers {
                for (to, call) in self.imported.get(caller).into_iter().flatten() {
                    targets.entry(to).or_insert((caller, call));
                }
            }
            for (to, (caller, call)) in targets {
                let detail = if caller == test { "direct" } else { "helper" };
                let mut evidence = vec![Evidence::new(TEST_CALL, path, *start, *end, detail)];
                evidence.extend(call.evidence.iter().cloned());
                emit(Relation {
                    record_type: "relation",
                    from_id: test.clone(),
                    to_id: to.clone(),
                    kind: "TESTS".into(),
                    confidence: 0.8,
                    reason: REASON.into(),
                    relation_scope: "module".into(),
                    resolution: "import_resolved".into(),
                    target_kind: "symbol".into(),
                    evidence,
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_path;

    #[test]
    fn conventional_test_paths_match_the_host_rule() {
        for path in [
            "tests/test_math.py",
            "pkg/calc_test.go",
            "src/test/java/CalcTest.java",
            "web/a.spec.ts",
            "lib/x_spec.rb",
            "CalcTests.cs",
        ] {
            assert!(test_path(path), "{path}");
        }
        for path in ["calc.go", "src/latest.py", "contest/app.py", "Testing.java"] {
            assert!(!test_path(path), "{path}");
        }
    }
}
