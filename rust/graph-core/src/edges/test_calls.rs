//! TESTS relations from what a test calls, not only from its name. A test
//! function in a test file tests a symbol of another file when it calls the
//! symbol through an import the engine resolved, directly or through a
//! helper of its own file that it calls. Only resolved calls count: a name
//! in a string or comment is no call, and a call the engine could not
//! resolve, or resolved only by name, links nothing. JavaScript-family
//! specs are left to the spec pass, which links their test callbacks.

use crate::model::{Evidence, Inventory, Relation};
use crate::syntax::js_scopes::specs::test_path;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Evidence kind of a TESTS relation derived from a test's imported call.
pub(crate) const TEST_CALL: &str = "test_import_call";

const REASON: &str = "test calls the unit under test through a resolved import";
const PACKAGE_REASON: &str = "test calls the unit under test in its own package";

#[derive(Default)]
pub(crate) struct Calls {
    // Test functions by id, in a test file: whose name names a unit under
    // test, or that carry a test marker.
    tests: HashMap<String, (String, usize, usize)>,
    // The other functions of test files: helpers a test may call.
    helpers: HashSet<String>,
    // Every symbol of a test file, never a unit under test here.
    in_tests: HashSet<String>,
    // The symbols of Go test files.
    go: HashSet<String>,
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
                if f.language == "Go" {
                    this.go.insert(s.id.clone());
                }
                if !matches!(s.kind.as_str(), "function" | "method") {
                    continue;
                }
                // A marker makes a callable a test whatever its name.
                if s.test_marker || super::signature::subject(&s.name).is_some() {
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
            || super::recursive(r)
            || !(self.tests.contains_key(&r.from_id) || self.helpers.contains(&r.from_id))
        {
            return;
        }
        match r.resolution.as_str() {
            // A Go test reaches its own package's code by a resolved
            // `package` call; elsewhere `package` is a same-directory guess.
            "import_resolved" | "package"
                if !self.in_tests.contains(&r.to_id)
                    && (r.resolution == "import_resolved" || self.go.contains(&r.from_id)) =>
            {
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

    /// Emits one TESTS relation per test and target, in id order, resolved as
    /// the call that reached the target.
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
                    reason: if call.resolution == "package" {
                        PACKAGE_REASON
                    } else {
                        REASON
                    }
                    .into(),
                    relation_scope: "module".into(),
                    resolution: call.resolution.clone(),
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
    use super::{test_path, Calls, Relation, TEST_CALL};

    fn call(from: &str, to: &str, resolution: &str) -> Relation {
        Relation {
            from_id: from.into(),
            to_id: to.into(),
            kind: "CALLS".into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            ..Default::default()
        }
    }

    // A test links what it calls through a resolved import, directly or
    // through a helper of its own file; a Go test also what it calls in its
    // own package. A call resolved by name only, a same-directory guess of
    // another language, a self-call and a call of test code link nothing.
    #[test]
    fn observer_links_only_resolved_calls() {
        let mut calls = Calls::default();
        for (test, path) in [("py_test", "tests/test_a.py"), ("go_test", "a_test.go")] {
            calls.tests.insert(test.into(), (path.into(), 1, 3));
            calls.in_tests.insert(test.into());
        }
        calls.go.insert("go_test".into());
        calls.helpers.insert("helper".into());
        calls.in_tests.insert("helper".into());
        calls.in_tests.insert("fixture".into());
        for r in [
            call("py_test", "add", "import_resolved"),
            call("py_test", "helper", "exact"),
            call("helper", "mul", "import_resolved"),
            call("py_test", "guess", "name_only"),
            call("py_test", "near", "package"),
            call("py_test", "fixture", "import_resolved"),
            call("go_test", "sum", "package"),
            call("other", "div", "import_resolved"),
        ] {
            calls.observe(&r);
        }
        let mut rows = vec![];
        calls.finish(&mut |r| rows.push(r));
        let got: Vec<_> = rows
            .iter()
            .map(|r| {
                assert_eq!(
                    (r.kind.as_str(), r.evidence[0].kind.as_str()),
                    ("TESTS", TEST_CALL)
                );
                format!("{} {} {}", r.from_id, r.to_id, r.evidence[0].detail)
            })
            .collect();
        assert_eq!(
            got,
            [
                "go_test sum direct",
                "py_test add direct",
                "py_test mul helper"
            ]
        );
    }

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
