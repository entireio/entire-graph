//! Scala method selection on an explicit `this` receiver.
use super::*;
use crate::syntax::call_sites::{
    scala::{Declaration, Method},
    Exclusions,
};

#[derive(Default)]
pub(in crate::edges::full_calls) struct Dispatch<'a> {
    // Only the selected occurrences survive the hierarchy pass.
    calls: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
}

struct Owner<'a> {
    decl: &'a Declaration,
    methods: HashMap<&'a str, Vec<(&'a Symbol, &'a Method)>>,
}

type Names<'a> = HashMap<&'a str, Option<&'a str>>;

fn parent<'a>(names: &Names<'a>, decl: &Declaration, name: &str) -> Option<&'a str> {
    let mut scope = decl.path.as_str();
    while let Some((outer, _)) = scope.rsplit_once('.') {
        if let Some(target) = names.get(format!("{outer}.{name}").as_str()) {
            return *target;
        }
        scope = outer;
    }
    // An unqualified name in a named package cannot see the empty package.
    if decl.in_package && !name.contains('.') {
        return None;
    }
    names.get(name).copied().flatten()
}

// Scala's right-biased concatenation keeps a repeated base at its last
// occurrence. Equivalently, finish the written parents from left to right
// once each, then search the reverse postorder. A right-hand trait sharing
// Root with Left must not bring Root ahead of Left.
fn linearize<'a>(
    start: &'a str,
    owners: &HashMap<&'a str, Owner<'a>>,
    names: &Names<'a>,
) -> Vec<&'a str> {
    let mut stack = vec![(start, false)];
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut order = Vec::new();
    // Until the first fork every parent is unconditionally next. A missing
    // base farther up cannot hide a body on that single chain.
    let mut prefix = Vec::new();
    let mut single = true;
    while let Some((id, finish)) = stack.pop() {
        if finish {
            active.remove(id);
            done.insert(id);
            order.push(id);
        } else if !done.contains(id) {
            if !active.insert(id) {
                return vec![start];
            }
            if single {
                prefix.push(id);
            }
            let decl = owners[id].decl;
            let Some(parents) = &decl.parents else {
                return prefix;
            };
            single &= parents.len() == 1;
            stack.push((id, true));
            for name in parents.iter().rev() {
                let Some(next) = parent(names, decl, name) else {
                    return prefix;
                };
                stack.push((next, false));
            }
        }
    }
    order.reverse();
    order
}

impl<'a> Dispatch<'a> {
    pub(in crate::edges::full_calls) fn new(inv: &'a Inventory) -> Self {
        let files = inv.files.iter().filter_map(|file| {
            let Exclusions::ScalaCalls(facts) = &file.call_exclusions else {
                return None;
            };
            Some((file, facts))
        });
        if !files.clone().any(|(_, facts)| !facts.this_calls.is_empty()) {
            return Self::default();
        }
        let mut names = Names::new();
        let mut owners = HashMap::new();
        let mut sites = HashMap::new();
        for (file, facts) in files {
            let mut by_start = HashMap::new();
            for s in &file.symbols {
                let Some(decl) = facts.types.get(&s.source_start_byte) else {
                    continue;
                };
                let id = s.id.as_str();
                if !decl.singleton {
                    names
                        .entry(&decl.path)
                        .and_modify(|name| *name = None)
                        .or_insert(Some(id));
                }
                by_start.insert(s.source_start_byte, id);
                owners.insert(
                    id,
                    Owner {
                        decl,
                        methods: HashMap::new(),
                    },
                );
            }
            for s in &file.symbols {
                // An abstract declaration cannot displace an inherited body.
                let Some(method) = facts.methods.get(&s.source_start_byte) else {
                    continue;
                };
                if s.kind != "method" || s.local {
                    continue;
                }
                if let Some(owner) = owners.get_mut(s.container_id.as_str()) {
                    owner.methods.entry(&s.name).or_default().push((s, method));
                }
            }
            for call in &facts.this_calls {
                if let Some(&id) = by_start.get(&call.owner) {
                    if let Ok(name) = std::str::from_utf8(&file.content[call.method.clone()]) {
                        sites.entry(id).or_insert_with(Vec::new).push((call, name));
                    }
                }
            }
        }
        let mut result = Self::default();
        for (id, calls) in sites {
            let order = linearize(id, &owners, &names);
            for (call, name) in calls {
                for ty in &order {
                    let Some(methods) = owners[ty].methods.get(name) else {
                        continue;
                    };
                    let mut matches = methods
                        .iter()
                        .filter(|(_, m)| (*ty == id || !m.private) && m.arity.contains(&call.args));
                    let Some((method, _)) = matches.next() else {
                        continue;
                    };
                    // Two applicable overloads at one level require type information.
                    if matches.next().is_none() {
                        result
                            .calls
                            .entry(id)
                            .or_default()
                            .push((call.method.start, *method));
                    }
                    break;
                }
            }
        }
        result
    }

    pub(super) fn emit(
        &self,
        calls: &Calls<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(sites) = self.calls.get(from.container_id.as_str()) else {
            return;
        };
        let first = sites.partition_point(|(at, _)| *at < offset);
        let mut seen = HashSet::new();
        for &(at, method) in &sites[first..] {
            if at >= offset + block.len() {
                break;
            }
            let start = at - offset;
            if from.id == method.id
                || block.get(start..start + method.name.len()) != Some(method.name.as_str())
            {
                continue;
            }
            let call = Site {
                receiver: "this",
                method: &method.name,
                arg_open: None,
                resolved: true,
            };
            let (confidence, reason) = if from.container_id == method.container_id {
                (
                    0.9,
                    "method call on this/self resolved to the enclosing type",
                )
            } else {
                (0.82, "method call on this/self resolved to the enclosing type (inherited from a base type)")
            };
            let edge = call.call(from, method, confidence, reason, "type_inferred");
            if let Some(output) = calls.sites {
                output.token(&edge, &method.name, at);
            }
            if seen.insert(&method.id) {
                emit(edge);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    fn dispatch(files: &[(&str, &str)], want: &[(&str, &str)]) {
        let files: Vec<_> = files
            .iter()
            .map(|&(path, src)| (path.into(), src.into()))
            .collect();
        let mut inv = crate::inventory::fixture_files(&files);
        inv.full = true;
        for cached in [false, true] {
            for file in &mut inv.files {
                file.cached = cached;
                file.call_exclusions = Default::default();
            }
            crate::populate_with_options(&mut inv, 1, false);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut got = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" && r.from_id.ends_with(".run") {
                    assert_eq!(r.resolution, "type_inferred");
                    got.push((r.from_id, r.to_id));
                }
            });
            got.sort();
            assert_eq!(got.len(), want.len(), "cached={cached}: {got:?}");
            for &(from, to) in want {
                assert!(
                    got.iter()
                        .any(|(a, b)| a.ends_with(from) && b.ends_with(to)),
                    "cached={cached}, missing {from} -> {to}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn scala_known_chain_before_an_unresolved_parent() {
        dispatch(
            &[(
                "Known.scala",
                r#"
            class Base extends External { def go(): Int = 1 }
            class Child extends Base { def run() = this.go() }
            class Grandchild extends Child { override def run() = this.go() }
            class Mixed extends Base with Unknown { def run() = this.go() }
            class Local extends Base with Unknown { override def go(): Int = 3; def run() = this.go() }
        "#,
            )],
            &[
                (":Child.run", "Base.go"),
                (":Grandchild.run", "Base.go"),
                (":Local.run", "Local.go"),
            ],
        );
    }

    #[test]
    fn scala_linearization_defers_shared_ancestors() {
        dispatch(&[
            ("Base.scala", "class Root { def go(): Int = 0 }\ntrait Left extends Root { override def go(): Int = 1 }"),
            ("Other.scala", "trait Right extends Root { override def go(): Int = 2 }"),
            ("Parents.scala", "trait Via extends Right\ntrait Pass extends Root"),
            ("App.scala", r#"
                class Both extends Root with Left with Right { def run() = this.go() }
                class Reverse extends Root with Right with Left { def run() = this.go() }
                class Indirect extends Root with Left with Via { def run() = this.go() }
                class Diamond extends Root with Left with Pass { def run() = this.go() }
                class Own extends Both { override def go(): Int = 3; override def run() = this.go() }
                class Plain extends Root { def run() = this.go() }
            "#),
        ], &[
            ("Both.run", "Right.go"), ("Reverse.run", "Left.go"), ("Indirect.run", "Right.go"),
            ("Diamond.run", "Left.go"), ("Own.run", "Own.go"), ("Plain.run", "Root.go"),
        ]);
    }

    #[test]
    fn scala_parsed_parents_and_receivers_exclude_decoys() {
        dispatch(
            &[(
                "Types.scala",
                r#"
                class Root[A](s: String) { def go(): Int = 0 }
                trait Left extends Root[String] { override def go(): Int = 1 }
                trait Right extends Root[String] { override def go(): Int = 2 }
                trait Trap extends Root[String] { override def go(): Int = 3 }
                class Both extends Root[String]("with Trap") with Left with
                    /* with Trap */ Right /* with Left */ {
                    def run() = this.go()
                }
                class Text extends Root[String]("") with Right { def run() = "this.go()" }
                class Missing extends Root[String]("") with Unknown { def run() = this.go() }
                class Comment extends Root[String]("") with Left { def run() = { /* this.go() */ 0 } }
            "#,
            )],
            &[("Both.run", "Right.go")],
        );
    }

    #[test]
    fn scala_parent_paths_distinguish_packages_and_nested_traits() {
        dispatch(
            &[
                (
                    "Other.scala",
                    "package other\ntrait Right { def go(): Int = 7 }",
                ),
                ("Loose.scala", "trait Loose { def go(): Int = 9 }"),
                (
                    "Scope.scala",
                    "package demo\nobject Scope { trait Right { def go(): Int = 8 } }",
                ),
                (
                    "App.scala",
                    r#"
                package demo
                trait Root { def go(): Int = 0 }
                trait Left extends Root { override def go(): Int = 1 }
                trait Right extends Root { override def go(): Int = 2 }
                class Both extends Root with Left with Right { def run() = this.go() }
                class Qualified extends Scope.Right { def run() = this.go() }
                class External extends other.Right { def run() = this.go() }
                class Unknown extends missing.Right { def run() = this.go() }
                class NoImport extends Loose { def run() = this.go() }
            "#,
                ),
            ],
            &[
                ("Both.run", "App.scala:method:Right.go"),
                ("Qualified.run", "Scope.scala:method:Right.go"),
                ("External.run", "Other.scala:method:Right.go"),
            ],
        );
    }

    #[test]
    fn scala_imports_do_not_fall_through_to_unrelated_namesakes() {
        dispatch(
            &[
                (
                    "Decoy.scala",
                    "package trap\ntrait Right { def go(): Int = 7 }",
                ),
                (
                    "Real.scala",
                    "package real\ntrait Right { def go(): Int = 8 }",
                ),
                (
                    "App.scala",
                    r#"
                package app
                class TooEarly extends Right { def run() = this.go() }
                import real.Right
                class Imported extends Right { def run() = this.go() }
            "#,
                ),
                (
                    "Missing.scala",
                    r#"
                package app
                import missing.Right
                class Unavailable extends Right { def run() = this.go() }
            "#,
                ),
            ],
            &[("Imported.run", "Real.scala:method:Right.go")],
        );
    }

    #[test]
    fn scala_distinguishes_overloads_from_overrides() {
        dispatch(
            &[(
                "Types.scala",
                r#"
            class Root { def go(): Int = 0 }
            trait Overload extends Root { def go(x: Int): Int = x }
            trait Abstract { def go(): Int }
            trait Hidden { private def go(): Int = 2; def run() = this.go() }
            class Empty extends Root with Overload { def run() = this.go() }
            class One extends Root with Overload { def run() = this.go(1) }
            class Concrete extends Root with Abstract { def run() = this.go() }
            class Visible extends Root with Hidden { override def run() = this.go() }
            class Ambiguous extends Root {
                def go(x: Int): Int = x
                def go(x: String): Int = x.size
                def run() = this.go(unknown)
            }
        "#,
            )],
            &[
                ("Empty.run", "Root.go"),
                ("One.run", "Overload.go"),
                ("Concrete.run", "Root.go"),
                ("Hidden.run", "Hidden.go"),
                ("Visible.run", "Root.go"),
            ],
        );
    }

    #[test]
    fn scala_unknown_order_does_not_fall_back_to_a_base() {
        dispatch(
            &[
                ("One.scala", "trait Duplicate { def go(): Int = 1 }"),
                ("Two.scala", "trait Duplicate { def go(): Int = 2 }"),
                (
                    "App.scala",
                    r#"
                class Root { def go(): Int = 0 }
                trait A extends B
                trait B extends A
                class Cyclic extends Root with A { def run() = this.go() }
                class Ambiguous extends Root with Duplicate { def run() = this.go() }
                class Local extends Root with Unknown { override def go(): Int = 1; def run() = this.go() }
            "#,
                ),
            ],
            &[("Local.run", "Local.go")],
        );
    }
}
