//! TESTS relations from what a test calls, not only from its name. A test
//! function in a test file tests a symbol of another file when it calls the
//! symbol through an import the engine resolved, directly or through a
//! helper of its own file that it calls. Only resolved calls count: a name
//! in a string or comment is no call, and a call the engine could not
//! resolve, or resolved only by name, links nothing. JavaScript-family
//! specs are left to the spec pass, which links their test callbacks.

use crate::model::{Evidence, Inventory, Relation, SharedText};
use crate::syntax::js_scopes::specs::test_path;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Evidence kind of a TESTS relation derived from a test's imported call.
pub(crate) const TEST_CALL: &str = "test_import_call";

const REASON: &str = "test calls the unit under test through a resolved import";
const PACKAGE_REASON: &str = "test calls the unit under test in its own package";

// Caller ordinals follow public ID order, so helper priority is independent
// of worker scheduling. A resolved import needs only its first witness.
#[derive(Default)]
struct Entry {
    test: Option<(SharedText, usize, usize)>,
    helper: bool,
    go: bool,
}

struct Witness {
    package: bool,
    evidence: Box<[Evidence]>,
}

#[derive(Default)]
pub(crate) struct Calls {
    ids: HashMap<String, u32>,
    entries: Vec<Entry>,
    local: HashMap<u32, BTreeSet<u32>>,
    imported: HashMap<u32, BTreeMap<String, Witness>>,
}

impl Calls {
    pub(crate) fn new(inv: &Inventory) -> Self {
        let mut records = BTreeMap::<&str, Entry>::new();
        // JavaScript spec callbacks belong to the spec pass.
        for f in inv.files.iter().filter(|f| {
            test_path(&f.path) && !super::js(&f.language) && !super::js_importer(&f.path)
        }) {
            for s in &f.symbols {
                let entry = records.entry(&s.id).or_default();
                entry.go |= f.language == "Go";
                if matches!(s.kind.as_str(), "function" | "method") {
                    if s.test_marker || super::signature::subject(&s.name).is_some() {
                        entry.test = Some((s.file_path.clone(), s.start_line, s.end_line));
                    } else {
                        entry.helper = true;
                    }
                }
            }
        }
        let mut this = Self::default();
        this.entries.reserve(records.len());
        this.ids.reserve(records.len());
        for (name, entry) in records {
            // The request facts store has bounded the total symbol count.
            this.ids.insert(name.into(), this.entries.len() as u32);
            this.entries.push(entry);
        }
        this
    }

    pub(crate) fn observe(&mut self, r: &Relation) {
        if self.ids.is_empty()
            || !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
            || r.target_kind != "symbol"
            || super::recursive(r)
        {
            return;
        }
        let Some(&from) = self.ids.get(&r.from_id) else {
            return;
        };
        let caller = &self.entries[from as usize];
        if caller.test.is_none() && !caller.helper {
            return;
        }
        match (r.resolution.as_str(), self.ids.get(&r.to_id)) {
            ("import_resolved", None) | ("package", None)
                if r.resolution != "package" || caller.go =>
            {
                self.imported
                    .entry(from)
                    .or_default()
                    .entry(r.to_id.clone())
                    .or_insert_with(|| Witness {
                        package: r.resolution == "package",
                        evidence: r.evidence.clone().into_boxed_slice(),
                    });
            }
            ("exact", Some(&to)) if caller.test.is_some() && self.entries[to as usize].helper => {
                self.local.entry(from).or_default().insert(to);
            }
            _ => {}
        }
    }

    pub(crate) fn finish(self, emit: &mut dyn FnMut(Relation)) {
        let mut tests = self
            .ids
            .iter()
            .filter_map(|(id, &ordinal)| {
                Some((ordinal, id, self.entries[ordinal as usize].test.as_ref()?))
            })
            .collect::<Vec<_>>();
        tests.sort_unstable_by_key(|t| t.0);
        for (test, id, (path, start, end)) in tests {
            let mut targets = BTreeMap::new();
            // A direct call takes precedence, followed by helpers in ID order.
            let callers =
                std::iter::once(test).chain(self.local.get(&test).into_iter().flatten().copied());
            for caller in callers {
                for (to, call) in self.imported.get(&caller).into_iter().flatten() {
                    targets.entry(to).or_insert((caller, call));
                }
            }
            for (to, (caller, call)) in targets {
                let detail = if caller == test { "direct" } else { "helper" };
                let mut evidence = vec![Evidence::new(TEST_CALL, path, *start, *end, detail)];
                evidence.extend(call.evidence.iter().cloned());
                emit(Relation {
                    record_type: "relation",
                    from_id: id.clone(),
                    to_id: to.clone(),
                    kind: "TESTS".into(),
                    confidence: 0.8,
                    reason: if call.package { PACKAGE_REASON } else { REASON }.into(),
                    relation_scope: "module".into(),
                    resolution: if call.package {
                        "package"
                    } else {
                        "import_resolved"
                    }
                    .into(),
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
        for (test, path) in [("go_test", "a_test.go"), ("py_test", "tests/test_a.py")] {
            calls.ids.insert(test.into(), calls.entries.len() as u32);
            calls.entries.push(super::Entry {
                test: Some((path.into(), 1, 3)),
                go: test == "go_test",
                helper: false,
            });
        }
        for name in ["helper", "fixture"] {
            calls.ids.insert(name.into(), calls.entries.len() as u32);
            calls.entries.push(super::Entry {
                helper: name == "helper",
                ..Default::default()
            });
        }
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
