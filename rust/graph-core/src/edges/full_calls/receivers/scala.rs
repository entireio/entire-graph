//! Scala method selection on an explicit `this` receiver.
use super::*;
use crate::syntax::call_sites::{
    scala::{Argument, Declaration, Form, Imports, Method},
    Exclusions,
};

#[derive(Default)]
pub(in crate::edges::full_calls) struct Dispatch<'a> {
    // Only the selected occurrences survive the hierarchy pass.
    calls: HashMap<&'a str, Vec<(usize, Option<usize>, &'a Symbol)>>,
    pub(in crate::edges::full_calls) consumed: HashMap<&'a str, HashSet<usize>>,
}

struct Owner<'a> {
    decl: &'a Declaration,
    imports: &'a Imports,
    methods: HashMap<&'a str, Vec<(&'a Symbol, &'a Method)>>,
}

type Names<'a> = HashMap<&'a str, Option<&'a str>>;

fn lookup<'a>(names: &Names<'a>, scope: &str, name: &str) -> Option<&'a str> {
    let mut scope = scope;
    while !scope.is_empty() {
        if let Some(target) = names.get(format!("{scope}.{name}").as_str()) {
            return *target;
        }
        scope = scope.rsplit_once('.').map_or("", |(outer, _)| outer);
    }
    names.get(name).copied().flatten()
}

fn parent<'a>(names: &Names<'a>, owner: &Owner, name: &str) -> Option<&'a str> {
    let decl = owner.decl;
    let mut scope = decl.path.as_str();
    loop {
        scope = scope.rsplit_once('.').map_or("", |(outer, _)| outer);
        if scope.is_empty() && decl.in_package && !name.contains('.') {
            return None;
        }
        let key = if scope.is_empty() {
            name.to_owned()
        } else {
            format!("{scope}.{name}")
        };
        // Only consider imports at the current scope. A nearer declaration
        // has already won before an enclosing import is reached.
        if let Some(bindings) = owner.imports.get(&key) {
            let mut visible = bindings.iter().filter(|(at, _)| *at < decl.start);
            if let Some((_, target)) = visible.next() {
                if visible.any(|(_, other)| other != target) {
                    return None;
                }
                return lookup(names, scope, target);
            }
        }
        if let Some(target) = names.get(key.as_str()) {
            return *target;
        }
        if scope.is_empty() {
            return None;
        }
    }
}

// Scala keeps a repeated base at its last occurrence. Finish the written
// parents once each, from left to right, then search reverse postorder.
// A missing parent blocks only the portion behind it. Keep those names
// for rejecting speculative bare calls, but never select a body there.
fn linearize<'a>(
    start: &'a str,
    owners: &HashMap<&'a str, Owner<'a>>,
    names: &Names<'a>,
) -> (Vec<&'a str>, usize) {
    enum Step<'a> {
        Visit(Option<&'a str>),
        Finish(&'a str, bool),
    }
    let mut stack = vec![Step::Visit(Some(start))];
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut order = Vec::new();
    let mut blocked = 0;
    while let Some(step) = stack.pop() {
        match step {
            Step::Visit(None) => blocked = order.len(),
            Step::Visit(Some(id)) => {
                if done.contains(id) {
                    continue;
                }
                if !active.insert(id) {
                    return (vec![start], 1);
                }
                let owner = &owners[id];
                let Some(parents) = &owner.decl.parents else {
                    blocked = order.len();
                    stack.push(Step::Finish(id, false));
                    continue;
                };
                let direct: Vec<_> = parents
                    .iter()
                    .map(|name| parent(names, owner, name))
                    .collect();
                stack.push(Step::Finish(id, direct.contains(&None)));
                stack.extend(direct.into_iter().rev().map(Step::Visit));
            }
            Step::Finish(id, missing) => {
                if missing && blocked < order.len() {
                    // A missing sibling could itself extend a later trait's
                    // base. Only the later traits' own bodies are certain.
                    let owner = &owners[id];
                    let direct: HashSet<_> = owner
                        .decl
                        .parents
                        .iter()
                        .flatten()
                        .filter_map(|name| parent(names, owner, name))
                        .collect();
                    if let Some(i) = order[blocked..].iter().rposition(|ty| !direct.contains(ty)) {
                        blocked += i + 1;
                    }
                }
                active.remove(id);
                done.insert(id);
                order.push(id);
            }
        }
    }
    order.reverse();
    let visible = order.len() - blocked;
    (order, visible)
}

fn accessible(method: &Method, owner: &str, caller: &str) -> bool {
    let Some(qualifier) = &method.private_to else {
        return true;
    };
    let mut scope = owner;
    while let Some((outer, name)) = scope.rsplit_once('.') {
        if name == qualifier {
            break;
        }
        scope = outer;
    }
    scope.rsplit('.').next() == Some(qualifier)
        && caller
            .strip_prefix(scope)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('.'))
}

// A default belongs to a parameter position in an override chain. Names
// belong to the selected declaration and need not agree with its bases.
fn same_signature(a: &Method, b: &Method) -> bool {
    a.params
        .iter()
        .map(|p| (&p.ty, p.repeated))
        .eq(b.params.iter().map(|p| (&p.ty, p.repeated)))
}

fn applicable(method: &Method, defaults: &[bool], args: &[Argument]) -> Option<(bool, bool)> {
    let params = &method.params;
    let mut used = vec![false; params.len()];
    let mut widened = false;
    for (position, arg) in args.iter().enumerate() {
        let i = if let Some(name) = &arg.name {
            params.iter().position(|p| &p.name == name)?
        } else if position >= params.len() && params.last()?.repeated {
            params.len() - 1
        } else {
            position
        };
        let param = params.get(i)?;
        if used[i] && (!param.repeated || arg.name.is_some()) {
            return None;
        }
        used[i] = true;
        if let Some(literal) = arg.literal {
            // Only exclude incompatible built-in literal types. An arbitrary
            // expression or user type cannot decide between two overloads.
            let ty = param.ty.as_str();
            if ty != literal {
                match (literal, ty) {
                    ("Int", "Long" | "Float" | "Double" | "Byte" | "Short" | "Char")
                    | ("Long", "Float" | "Double")
                    | ("Float", "Double")
                    | ("Char", "Int" | "Long" | "Float" | "Double")
                    | (_, "Any") => widened = true,
                    (
                        _,
                        "String" | "Boolean" | "Char" | "Byte" | "Short" | "Int" | "Long" | "Float"
                        | "Double",
                    ) => return None,
                    _ => {}
                }
            }
        }
    }
    let mut omitted = false;
    for (i, p) in params.iter().enumerate() {
        if !used[i] && !p.repeated {
            if !defaults[i] {
                return None;
            }
            omitted = true;
        }
    }
    Some((omitted, widened))
}

fn select<'a>(methods: &[(&'a Symbol, &'a Method)], args: &[Argument]) -> Option<&'a Symbol> {
    let mut best = None;
    let mut winner = None;
    for (i, &(symbol, method)) in methods.iter().enumerate() {
        if method.abstract_decl
            || methods[..i].iter().any(|(upper, m)| {
                !m.abstract_decl
                    && upper.container_id != symbol.container_id
                    && same_signature(m, method)
            })
        {
            continue;
        }
        let mut defaults: Vec<_> = method.params.iter().map(|p| p.default).collect();
        for (_, base) in &methods[i + 1..] {
            if same_signature(base, method) {
                for (default, param) in defaults.iter_mut().zip(&base.params) {
                    *default |= param.default;
                }
            }
        }
        let Some(score) = applicable(method, &defaults, args) else {
            continue;
        };
        if best == Some(score) {
            winner = None;
        } else if best.is_none_or(|prior| score < prior) {
            best = Some(score);
            winner = Some(symbol);
        }
    }
    winner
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
                        imports: &facts.imports,
                        methods: HashMap::new(),
                    },
                );
            }
            for s in &file.symbols {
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
                        let direct = call.form != Form::Selected
                            && facts
                                .direct
                                .binary_search_by_key(&call.method.start, |d| d.name.start)
                                .is_ok();
                        sites.entry(id).or_insert_with(Vec::new).push((
                            call,
                            name,
                            file.path.as_str(),
                            direct,
                        ));
                    }
                }
            }
        }
        let mut result = Self::default();
        for (id, calls) in sites {
            let (order, visible) = linearize(id, &owners, &names);
            for (call, name, file, direct) in calls {
                if matches!(call.form, Form::Bare | Form::Shadowed)
                    && !order.iter().any(|ty| owners[ty].methods.contains_key(name))
                {
                    continue;
                }
                let methods: Vec<_> = order[..visible]
                    .iter()
                    .flat_map(|ty| {
                        owners[ty]
                            .methods
                            .get(name)
                            .into_iter()
                            .flatten()
                            .filter(|(_, m)| {
                                *ty == id
                                    || accessible(m, &owners[ty].decl.path, &owners[id].decl.path)
                            })
                            .copied()
                    })
                    .collect();
                let winner = if call.form == Form::Shadowed {
                    None
                } else {
                    select(&methods, &call.args)
                };
                if direct {
                    // The ordinary pass retains exact same-owner calls. Once
                    // inheritance participates, never let its name-only
                    // fallback revive a known loser or an undecidable call.
                    if methods.len() == 1 && winner.is_some_and(|s| s.container_id == id) {
                        continue;
                    }
                    result
                        .consumed
                        .entry(file)
                        .or_default()
                        .insert(call.method.start);
                }
                if let Some(method) = winner {
                    result.calls.entry(id).or_default().push((
                        call.method.start,
                        call.caller,
                        method,
                    ));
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
        let first = sites.partition_point(|(at, ..)| *at < offset);
        let mut seen = HashSet::new();
        for &(at, caller, method) in &sites[first..] {
            if at >= offset + block.len() {
                break;
            }
            let start = at - offset;
            if caller.is_some_and(|start| start != from.source_start_byte)
                || from.id == method.id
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
    fn scala_inherits_defaults_only_for_the_overridden_signature() {
        dispatch(
            &[(
                "Defaults.scala",
                r#"
            class Root { def go(x: Int = 0): Int = 1 }
            trait Left extends Root { override def go(x: Int): Int = 2 }
            trait Right extends Root { override def go(x: Int): Int = 3 }
            trait Overload extends Root { def go(s: String): Int = 4 }
            trait Qualified extends Root { override def go(x: scala.Int): Int = 5 }
            class Omitted extends Root with Left with Right { def run() = this.go() }
            class Annotated extends Root with Qualified { def run() = this.go() }
            class Explicit extends Root with Left with Right { def run() = this.go(10) }
            class Reverse extends Root with Right with Left { def run() = this.go() }
            class Different extends Root with Overload { def run() = this.go() }
            class Pair { def pair(a: Int = 2, b: String): Int = a }
            class Child extends Pair { override def pair(a: Int, b: String) = a; def run() = this.pair(b = "ok") }
        "#,
            )],
            &[
                ("Omitted.run", "Right.go"),
                ("Annotated.run", "Qualified.go"),
                ("Explicit.run", "Right.go"),
                ("Reverse.run", "Left.go"),
                ("Different.run", "Root.go"),
                ("Child.run", "Child.pair"),
            ],
        );
    }

    #[test]
    fn scala_checks_named_and_literal_arguments_across_overloads() {
        dispatch(
            &[(
                "Overload.scala",
                r#"
            class Root { def go(label: String): Int = 0 }
            trait Right extends Root { def go(count: Int): Int = 1 }
            class Named extends Root with Right { def run() = this.go(label = "cat") }
            class Text extends Root with Right { def run() = this.go("cat") }
            class Number extends Root with Right { def run() = this.go(3) }
            class Label extends Root with Right { def run(value: String) = this.go(label = value) }
            class Ambiguous extends Root with Right { def run() = this.go(unknown) }
            class Neither extends Root with Right { def run() = this.go(other = 0) }
            class Same extends Root with Right { def run() = this.go(count = 3) }
        "#,
            )],
            &[
                ("Named.run", "Root.go"),
                ("Text.run", "Root.go"),
                ("Number.run", "Right.go"),
                ("Label.run", "Root.go"),
                ("Same.run", "Right.go"),
            ],
        );
    }

    #[test]
    fn scala_external_ancestors_do_not_hide_known_mixin_winners() {
        dispatch(
            &[(
                "Ancestry.scala",
                r#"
            class Root extends java.io.Serializable { def go(): Int = 0 }
            trait Empty
            trait Right extends Root { override def go(): Int = 2 }
            trait Pass extends Root
            trait Partial extends Missing
            class Mixed extends Root with Empty { def run() = this.go() }
            class Winner extends Root with Right { def run() = this.go() }
            class Diamond extends Root with Right with Pass { def run() = this.go() }
            class Opaque extends Root with Unknown { def run() = this.go() }
            class Other extends Root with Partial { def run() = this.go() }
            class Last extends Root with Unknown with Right { def run() = this.go() }
            class Masked extends Root with Unknown with Pass { def run() = this.go() }
            class Shared extends Unknown with Pass { def run() = this.go() }
            class Body extends Unknown with Right { def run() = this.go() }
        "#,
            )],
            &[
                ("Mixed.run", "Root.go"),
                ("Winner.run", "Right.go"),
                ("Diamond.run", "Right.go"),
                ("Last.run", "Right.go"),
                ("Body.run", "Right.go"),
            ],
        );
    }

    #[test]
    fn scala_private_qualifiers_ignore_trivia() {
        dispatch(
            &[(
                "Private.scala",
                r#"
            class Root { def go(): Int = 0 }
            trait Hidden { private[this] def go(): Int = 1 }
            trait Spaced { private [this] def go(): Int = 2 }
            trait Commented { private /* hidden */ [this] def go(): Int = 3 }
            trait Plain { private def go(): Int = 4 }
            class Control extends Root with Hidden { def run() = this.go() }
            class Space extends Root with Spaced { def run() = this.go() }
            class Comment extends Root with Commented { def run() = this.go() }
            class Simple extends Root with Plain { def run() = this.go() }
            class Own { private [this] def go() = 1; def run() = this.go() }
            trait Guard { protected[this] def go(): Int = 4 }
            trait Inside { private[Inside] def go(): Int = 5 }
            class Access extends Guard { def run() = this.go() }
            class Outside extends Root with Inside { def run() = this.go() }
        "#,
            )],
            &[
                ("Control.run", "Root.go"),
                ("Space.run", "Root.go"),
                ("Comment.run", "Root.go"),
                ("Simple.run", "Root.go"),
                ("Own.run", "Own.go"),
                ("Access.run", "Guard.go"),
                ("Outside.run", "Root.go"),
            ],
        );
    }

    #[test]
    fn scala_nearest_parent_scope_precedes_outer_imports() {
        dispatch(
            &[
                (
                    "Foreign.scala",
                    "package demo\nobject Foreign { trait Service { def go(): Int = 0 } }",
                ),
                (
                    "Sibling.scala",
                    "package demo\ntrait Service { def go(): Int = 2 }",
                ),
                (
                    "Local.scala",
                    r#"
                package demo
                import Foreign.Service
                object Local {
                    trait Service { def go(): Int = 1 }
                    class Implicit extends Service { def run() = this.go() }
                    class Explicit extends Local.Service { def run() = this.go() }
                    object Inner {
                        class Nested extends Service { def run() = this.go() }
                        import Foreign.{Service => Alias}
                        class Chosen extends Alias { def run() = this.go() }
                    }
                }
                class Outside extends Service { def run() = this.go() }
            "#,
                ),
            ],
            &[
                ("Implicit.run", "Local.scala:method:Service.go"),
                ("Explicit.run", "Local.scala:method:Service.go"),
                ("Nested.run", "Local.scala:method:Service.go"),
                ("Outside.run", "Foreign.scala:method:Service.go"),
                ("Chosen.run", "Foreign.scala:method:Service.go"),
            ],
        );
    }

    #[test]
    fn scala_infix_and_parenthesized_this_use_the_same_order() {
        dispatch(
            &[(
                "Explicit.scala",
                r#"
            class Base { def save(x: Int): Int = 0 }
            trait First extends Base { override def save(x: Int): Int = 1 }
            trait Last extends Base { override def save(x: Int): Int = 2 }
            class Reverse extends Base with Last with First { def run() = this save(1) }
            class Forward extends Base with First with Last { def run() = (this).save(1) }
            class Wrapped extends Base with Last with First { def run() = ((this)) save (2) }
            class Infix extends Base with First with Last { def run() = this save 3 }
            class Bare extends Base with Last with First { def run() = save(1) }
            class Chained extends Base with Last with First { def run() = this save(1).toInt }
            class Shadow extends Base with Last { def run(save: Int => Int) = save(1) }
            class Zero { def ping(): Int = 0 }
            trait Pinger extends Zero { override def ping(): Int = 1 }
            class UnitCall extends Zero with Pinger { def run() = this ping ().toInt }
            class Opaque extends Base with Last with Missing { def run() = this save(1) }
            class Unsure extends Base with Last with Missing { def run() = (this).save(1) }
            class Unknown extends Base with Last with Missing { def run() = save(1) }
            class Nested extends Base with Last { def run() = { def unused() = this.save(1); 0 } }
        "#,
            )],
            &[
                ("Reverse.run", "First.save"),
                ("Forward.run", "Last.save"),
                ("Wrapped.run", "First.save"),
                ("Infix.run", "Last.save"),
                ("Bare.run", "First.save"),
                ("Chained.run", "First.save"),
                ("UnitCall.run", "Pinger.ping"),
            ],
        );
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
