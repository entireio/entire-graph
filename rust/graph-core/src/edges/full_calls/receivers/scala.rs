//! Scala method selection on explicit and implicit `this` receivers.
mod parents;
use super::*;
use crate::syntax::call_sites::{
    scala::{Argument, Declaration, Form, Imports, Method, ThisCall, TypeName},
    Exclusions,
};
pub(in crate::edges::full_calls) use parents::Parents;

#[derive(Default)]
pub(in crate::edges::full_calls) struct Dispatch<'a> {
    // Only the selected occurrences survive the hierarchy pass.
    calls: HashMap<&'a str, Vec<Selected<'a>>>,
    pub(in crate::edges::full_calls) consumed: HashMap<&'a str, HashSet<usize>>,
}

struct Selected<'a> {
    at: usize,
    caller: Option<usize>,
    method: &'a Symbol,
    local: bool,
}

struct Owner<'a> {
    decl: &'a Declaration,
    methods: HashMap<&'a str, Vec<(&'a Symbol, &'a Method)>>,
}

type Bases<'a> = HashMap<&'a str, Vec<Option<&'a str>>>;
type Arguments<'a> = HashMap<&'a str, String>;

fn specialize(ty: &TypeName, args: Option<&Arguments>, shadowed: &[String]) -> Option<String> {
    let mut text = String::new();
    for part in &ty.0 {
        let bound = args
            .and_then(|map| map.get(part.as_str()))
            .filter(|_| !shadowed.contains(part));
        text.push_str(bound.unwrap_or(part));
        // Repeated nesting such as Pair[A, A] can grow exponentially.
        if text.len() > 65536 {
            return None;
        }
    }
    Some(text)
}

// Reverse postorder visits a child before each of its parents. Compose
// type arguments along these same edges, including through a diamond.
fn substitutions<'a>(
    order: &[&'a str],
    owners: &HashMap<&'a str, Owner<'a>>,
    bases: &Bases<'a>,
) -> Option<HashMap<&'a str, Arguments<'a>>> {
    let mut result = HashMap::new();
    for &id in order {
        let Some(owner) = owners.get(id) else {
            continue;
        };
        let direct = bases.get(id).into_iter().flatten();
        for (base, parent) in direct.zip(owner.decl.parents.iter().flatten()) {
            let Some(base) = base else { continue };
            let Some(target) = owners.get(base) else {
                continue;
            };
            let names = &target.decl.formals;
            if names.is_empty() || names.len() != parent.args.len() {
                continue;
            }
            let mut values = Arguments::new();
            for (name, ty) in names.iter().zip(&parent.args) {
                values.insert(name, specialize(ty, result.get(id), &[])?);
            }
            if result.get(base).is_some_and(|existing| *existing != values) {
                return None;
            }
            result.insert(*base, values);
        }
    }
    Some(result)
}

struct Candidate<'a> {
    symbol: &'a Symbol,
    method: &'a Method,
    types: Vec<String>,
}

impl Candidate<'_> {
    fn same_signature(&self, other: &Self) -> bool {
        self.types == other.types
            && self.method.params.iter().map(|p| p.repeated).eq(other
                .method
                .params
                .iter()
                .map(|p| p.repeated))
    }
}

// Scala keeps a repeated base at its last occurrence. Finish the written
// parents once each, from left to right, then search reverse postorder.
// A missing parent blocks only the portion behind it. Keep those names
// for rejecting speculative bare calls, but never select a body there.
fn linearize<'a>(start: &'a str, bases: &Bases<'a>) -> (Vec<&'a str>, usize) {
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
                let direct = bases.get(id).map_or(&[][..], Vec::as_slice);
                stack.push(Step::Finish(id, direct.contains(&None)));
                stack.extend(direct.iter().copied().rev().map(Step::Visit));
            }
            Step::Finish(id, missing) => {
                if missing && blocked < order.len() {
                    // A missing sibling could itself extend a later trait's
                    // base. Only the later traits' own bodies are certain.
                    let direct: HashSet<_> = bases[id].iter().flatten().copied().collect();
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

fn applicable(candidate: &Candidate, defaults: &[bool], args: &[Argument]) -> Option<(bool, bool)> {
    let params = &candidate.method.params;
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
            let ty = candidate.types[i].as_str();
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

// Concrete methods take priority over abstract declarations of the same
// signature. A unique abstract declaration is itself a valid call target.
fn select<'a>(methods: &[Candidate<'a>], args: &[Argument]) -> Option<&'a Symbol> {
    let mut best = None;
    let mut winner = None;
    for (i, current) in methods.iter().enumerate() {
        let method = current.method;
        if methods.iter().enumerate().any(|(j, other)| {
            other.symbol.container_id != current.symbol.container_id
                && (other.method.abstract_decl, j) < (method.abstract_decl, i)
                && other.same_signature(current)
        }) {
            continue;
        }
        // Defaults follow the override chain by position, not by name.
        let mut defaults: Vec<_> = method.params.iter().map(|p| p.default).collect();
        for base in &methods[i + 1..] {
            if base.same_signature(current) {
                for (default, param) in defaults.iter_mut().zip(&base.method.params) {
                    *default |= param.default;
                }
            }
        }
        let Some(score) = applicable(current, &defaults, args) else {
            continue;
        };
        if best == Some(score) {
            winner = None;
        } else if best.is_none_or(|prior| score < prior) {
            best = Some(score);
            winner = Some(current.symbol);
        }
    }
    winner
}

struct Application<'a> {
    call: &'a ThisCall,
    name: &'a str,
    file: &'a str,
    direct: bool,
    unique: bool,
    local: Option<&'a Symbol>,
}

struct Lookup<'i, 'a> {
    index: &'i Index<'a>,
    owners: HashMap<&'a str, Owner<'a>>,
    overloaded: HashSet<(&'a str, &'a str)>,
}

impl<'i, 'a> Lookup<'i, 'a> {
    fn new(inv: &'a Inventory, index: &'i Index<'a>) -> Self {
        // The shared method index keeps one member per name. Never use
        // that representative to decide between distinct JVM overloads.
        let mut overloaded = HashSet::new();
        for file in inv
            .files
            .iter()
            .filter(|f| f.language != "Scala" && jvm(&f.language))
        {
            for s in file.symbols.iter().filter(|s| s.kind == "method") {
                let owner = s.container_id.as_str();
                let name = s.name.as_str();
                if index
                    .methods
                    .get(owner)
                    .and_then(|m| m.get(name))
                    .is_some_and(|m| m.id != s.id)
                {
                    overloaded.insert((owner, name));
                }
            }
        }
        Self {
            index,
            owners: HashMap::new(),
            overloaded,
        }
    }

    // The flag identifies a single declaration, for which the ordinary
    // direct-call pass can retain its existing file-level evidence.
    fn method(
        &self,
        order: &[&'a str],
        site: &Application,
        bindings: &HashMap<&str, Arguments>,
    ) -> Option<(&'a Symbol, bool)> {
        let id = *order.first()?;
        let name = site.name;
        let mut methods = Vec::new();
        for &ty in order {
            let Some(owner) = self.owners.get(ty) else {
                // A known JVM parent participates at its actual position,
                // never as a fallback past an unresolved mixin.
                if let Some(method) = self.index.methods.get(ty).and_then(|m| m.get(name)) {
                    if methods.is_empty() {
                        return (!self.overloaded.contains(&(ty, name)))
                            .then_some((*method, false));
                    }
                    break;
                }
                continue;
            };
            for &(symbol, method) in owner.methods.get(name).into_iter().flatten() {
                if ty != id && !accessible(method, &owner.decl.path, &self.owners[id].decl.path) {
                    continue;
                }
                let types = method
                    .params
                    .iter()
                    .map(|p| specialize(&p.ty, bindings.get(ty), &method.formals))
                    .collect::<Option<_>>()?;
                methods.push(Candidate {
                    symbol,
                    method,
                    types,
                });
            }
        }
        select(&methods, &site.call.args).map(|s| (s, methods.len() == 1))
    }
}

impl<'a> Dispatch<'a> {
    pub(in crate::edges::full_calls) fn new(
        inv: &'a Inventory,
        index: &Index<'a>,
        parents: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        let files = inv.files.iter().filter_map(|file| {
            let Exclusions::ScalaCalls(facts) = &file.call_exclusions else {
                return None;
            };
            Some((file, facts))
        });
        if !files.clone().any(|(_, facts)| !facts.this_calls.is_empty()) {
            return Self::default();
        }
        let mut bases = Bases::new();
        for (from, to) in parents {
            bases.entry(from).or_default().push(to);
        }
        let mut lookup = Lookup::new(inv, index);
        let mut method_only = HashMap::new();
        let mut sites = HashMap::new();
        for (file, facts) in files {
            let mut by_start = HashMap::new();
            let mut unique = HashMap::new();
            let mut functions = HashMap::new();
            for s in &file.symbols {
                if matches!(s.kind.as_str(), "method" | "function") {
                    functions.insert(s.source_start_byte, s);
                }
                if matches!(s.kind.as_str(), "method" | "function") || is_type(s) {
                    let member = s.kind == "method";
                    method_only
                        .entry(s.name.as_str())
                        .and_modify(|only| *only &= member)
                        .or_insert(member);
                    unique
                        .entry(s.name.as_str())
                        .and_modify(|one| *one = false)
                        .or_insert(true);
                }
                let Some(decl) = facts.types.get(&s.source_start_byte) else {
                    continue;
                };
                let id = s.id.as_str();
                if decl.parents.is_none() {
                    bases.insert(id, vec![None]);
                }
                by_start.insert(s.source_start_byte, id);
                lookup.owners.insert(
                    id,
                    Owner {
                        decl,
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
                if let Some(owner) = lookup.owners.get_mut(s.container_id.as_str()) {
                    owner.methods.entry(&s.name).or_default().push((s, method));
                }
            }
            for call in &facts.this_calls {
                let Some(&id) = by_start.get(&call.owner) else {
                    continue;
                };
                let Ok(name) = std::str::from_utf8(&file.content[call.method.clone()]) else {
                    continue;
                };
                let direct = call.form != Form::Selected
                    && facts
                        .direct
                        .binary_search_by_key(&call.method.start, |d| d.name.start)
                        .is_ok();
                let local = match call.form {
                    Form::Local(at) => functions.get(&at).copied().filter(|s| s.name == name),
                    _ => None,
                };
                sites.entry(id).or_insert_with(Vec::new).push(Application {
                    call,
                    name,
                    file: &file.path,
                    direct,
                    unique: unique.get(name) == Some(&true),
                    local,
                });
            }
        }
        let mut result = Self::default();
        for (id, calls) in sites {
            let (order, visible) = linearize(id, &bases);
            let bindings = substitutions(&order, &lookup.owners, &bases);
            let incomplete = order
                .iter()
                .any(|ty| bases.get(ty).is_some_and(|b| b.contains(&None)));
            for site in calls {
                let Application {
                    call,
                    name,
                    file,
                    direct,
                    unique,
                    local,
                } = site;
                // An unrelated workspace method is not evidence for a
                // missing parent. Leave free functions and constructors
                // to the ordinary pass.
                if call.form == Form::Bare
                    && !order
                        .iter()
                        .any(|ty| index.methods.get(ty).is_some_and(|m| m.contains_key(name)))
                    && (!incomplete || method_only.get(name) != Some(&true))
                {
                    continue;
                }
                let target = match call.form {
                    Form::Local(_) => local.map(|s| (s, false)),
                    Form::Shadowed => None,
                    _ => bindings
                        .as_ref()
                        .and_then(|b| lookup.method(&order[..visible], &site, b)),
                };
                if direct {
                    // Consume undecidable calls and known losers before
                    // the name-only fallback sees them.
                    if target.is_some_and(|(s, single)| {
                        single
                            && ((s.container_id == id && call.form != Form::Bare)
                                || (unique && call.form == Form::Bare && s.file_path == file))
                    }) {
                        continue;
                    }
                    result
                        .consumed
                        .entry(file)
                        .or_default()
                        .insert(call.method.start);
                }
                if let Some((method, single)) = target {
                    result.calls.entry(id).or_default().push(Selected {
                        at: call.method.start,
                        caller: call.caller,
                        method,
                        local: local.is_some()
                            || (single && call.form == Form::Bare && method.container_id == id),
                    });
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
        let first = sites.partition_point(|s| s.at < offset);
        let mut seen = HashSet::new();
        for &Selected {
            at,
            caller,
            method,
            local,
        } in &sites[first..]
        {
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
            let edge = if local {
                // Keep existing evidence for correct direct calls. A nearer
                // namesake cannot replace a parsed lexical declaration.
                let mut edge = calls
                    .targets(Some(from), &method.name, false)
                    .into_iter()
                    .find(|r| r.to_id == method.id)
                    .unwrap_or_else(|| {
                        resolved_call(
                            from,
                            method,
                            0.92,
                            call_forms::local_reason("Scala", method),
                            "file",
                            "exact",
                        )
                    });
                calls.call_site(&mut edge, Some(from), &method.name);
                edge
            } else {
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
                call.call(from, method, confidence, reason, "type_inferred")
            };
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
    fn check(files: &[(&str, &str)], verify: impl Fn(&[super::Relation])) {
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
            let mut rows = Vec::new();
            crate::edges::resolve(&inv, &mut |r| rows.push(r));
            verify(&rows);
        }
    }

    fn call_pairs(
        rows: &[super::Relation],
        keep: impl Fn(&super::Relation) -> bool,
    ) -> Vec<(&str, &str)> {
        let mut pairs: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && keep(r))
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        pairs.sort_unstable();
        pairs
    }

    fn dispatch(files: &[(&str, &str)], want: &[(&str, &str)]) {
        check(files, |rows| {
            let mut got = Vec::new();
            for r in rows {
                if r.kind == "CALLS" && r.from_id.ends_with(".run") {
                    assert_eq!(r.resolution, "type_inferred");
                    got.push((&r.from_id, &r.to_id));
                }
            }
            got.sort();
            assert_eq!(got.len(), want.len(), "{got:?}");
            for &(from, to) in want {
                assert!(
                    got.iter()
                        .any(|(a, b)| a.ends_with(from) && b.ends_with(to)),
                    "missing {from} -> {to}: {got:?}"
                );
            }
        });
    }

    #[test]
    fn scala_abstract_methods_are_targets_until_a_concrete_override_wins() {
        dispatch(
            &[(
                "Abstract.scala",
                r#"
                trait Contract { def go(): Int; def run() = this.go() }
                abstract class Derived extends Contract { override def go(): Int; override def run() = this.go() }
                trait First extends Contract { def go(): Int = 1 }
                trait Last extends Contract { def go(): Int }
                class Both extends First with Last { override def run() = this.go() }
                trait Overloaded { def go(n: Int): Int; def go(s: String): Int; def run() = this.go(unknown) }
            "#,
            )],
            &[
                ("Contract.run", "Contract.go"),
                ("Derived.run", "Derived.go"),
                ("Both.run", "First.go"),
            ],
        );
    }

    #[test]
    fn scala_specializes_inherited_parameters_before_comparing_overrides() {
        dispatch(
            &[(
                "Applied.scala",
                r#"
                class Root[A] { def go(x: A): Int = 0 }
                class Direct extends Root[Int] { override def go(x: Int) = x; def run() = this.go(1) }
                class Mid[B] extends Root[B]
                class Via extends Mid[scala.Int] { override def go(x: Int) = x; def run() = this.go(1) }
                class SeqBase[A] extends Root[List[A]]
                class SeqChild extends SeqBase[String] {
                    override def go(x: List[String]) = 1
                    def run(xs: List[String]) = this.go(xs)
                }
                class Extra extends Root[String] { def go(x: Int) = x; def run() = this.go("s") }
                class Other extends Root[String] { def go(x: Int) = x; def run() = this.go(1) }
                class Unsure extends Root[String] { def go(x: Int) = x; def run() = this.go(value) }
                trait Default[A] { def foo(x: A = ???): Int = 0 }
                class Chosen extends Default[Int] { override def foo(value: Int) = value; def run() = this.foo() }
            "#,
            )],
            &[
                ("Direct.run", "Direct.go"),
                ("Via.run", "Via.go"),
                ("SeqChild.run", "SeqChild.go"),
                ("Extra.run", "Root.go"),
                ("Other.run", "Other.go"),
                ("Chosen.run", "Chosen.foo"),
            ],
        );
    }

    #[test]
    fn scala_unresolved_parents_never_borrow_an_unrelated_method() {
        check(
            &[(
                "Unknown.scala",
                r#"
                class Trap { def go(x: Int): Int = x }
                class Opaque extends Missing { def run() = go(1) }
                class Selected extends Missing { def run() = this.go(1) }
                class Local extends Missing { def run() = { def go(x: Int) = x; go(1) } }
                class Known extends Missing { def go(x: Int): Int = x; def run() = go(1) }
                def helper(x: Int): Int = x
                class Free extends Missing { def run() = helper(1) }
            "#,
            )],
            |rows| {
                let calls = call_pairs(rows, |r| r.from_id.ends_with(".run"));
                assert_eq!(
                    calls,
                    [
                        ("Free.run", "helper"),
                        ("Known.run", "Known.go"),
                        ("Local.run", "Local.go")
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_local_function_uses_its_declaration_and_actual_caller() {
        check(
            &[(
                "Local.scala",
                r#"
                trait Base { def go(x: Int): Int = x }
                class Early extends Base {
                    def run() = {
                        val a = go(1)
                        val b = a + 2
                        def go(x: Int) = x + 1
                        b
                    }
                }
                class Later extends Base {
                    def run() = {
                        def go(x: Int) = x
                        def use() = go(1)
                        use()
                    }
                }
                class Both extends Base { def run() = { { def go(x: Int) = x; go(1) }; go(2) } }
            "#,
            )],
            |rows| {
                let calls = call_pairs(rows, |r| r.to_id.ends_with(".go"));
                assert_eq!(
                    calls,
                    [
                        ("Both.run", "Base.go"),
                        ("Both.run", "Both.go"),
                        ("Early.run", "Early.go"),
                        ("Later.use", "Later.go")
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_local_bindings_shadow_only_within_their_lexical_ranges() {
        check(
            &[(
                "Scopes.scala",
                r#"
                trait Base { def go(x: Int): Int = x }
                class Member extends Base { val go = (x: Int) => x; def run() = go(1) }
                class Param(go: Int => Int) extends Base { def run() = go(1) }
                class Local extends Base { def run() = { def go(x: Int) = x; go(1) } }
                class Outer extends Base { def run(go: Int => Int) = { def inner() = go(1); inner() } }
                class Lambda extends Base { def run(xs: List[Int => Int]) = xs.map(go => go(1)) }
                class Typed extends Base { def run(xs: List[Int => Int]) = xs.map((go: Int => Int) => go(1)) }
                class Match extends Base { def run(x: Option[Int => Int]) = x match {
                    case Some(go) if go(1) > 0 => go(2)
                    case _ => 0
                } }
                class Yield extends Base { def run(xs: List[Int => Int]) = for (go <- xs; if go(1)>0) yield go(2) }
                class Block extends Base { def run() = { { val go = (x: Int) => x; go(1) }; go(2) } }
                class Sibling extends Base { def run(xs: List[Int => Int]) = { xs.map(go => go(1)); go(2) } }
                class Explicit extends Base { def run(go: Int => Int) = this.go(1) }
                class Caller { def go(x: Int) = x; def run() = { { val go = (x: Int) => x; go(1) }; go(2) } }
            "#,
            )],
            |rows| {
                let calls = call_pairs(rows, |r| r.to_id.ends_with(".go"));
                assert_eq!(
                    calls,
                    [
                        ("Block.run", "Base.go"),
                        ("Caller.run", "Caller.go"),
                        ("Explicit.run", "Base.go"),
                        ("Local.run", "Local.go"),
                        ("Sibling.run", "Base.go")
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_parents_and_calls_share_package_import_and_template_visibility() {
        check(
            &[
                ("Empty.scala", "object Scope { trait Right { def go() = 0 } }"),
                ("Lib.scala", "package lib\nobject Scope { trait Right { def go() = 1 } }\ntrait Service { def go() = 2 }"),
                ("Trap.scala", "package trap\ntrait Service { def go() = 3 }"),
                ("Client.scala", r#"
                    package app
                    class Hidden extends Scope.Right { def run() = this.go() }
                    object Inside {
                        import lib.Service
                        trait Service { def go() = 4 }
                        class Local extends Service { def run() = this.go() }
                    }
                    object Via {
                        import lib.Scope
                        class Qualified extends Scope.Right { def run() = this.go() }
                    }
                    object Miss {
                        import missing.Scope
                        class Unknown extends Scope.Right { def run() = this.go() }
                    }
                    object Star {
                        import lib._
                        class Wild extends Service { def run() = this.go() }
                    }
                    object Excluded {
                        import lib.{Service => _, _}
                        class Exclude extends Service { def run() = this.go() }
                    }
                    object Renamed {
                        import lib.{Service => Alias, _}
                        class Original extends Service { def run() = this.go() }
                        class Chosen extends Alias { def run() = this.go() }
                    }
                    object Clash {
                        import lib._
                        import trap._
                        class Ambiguous extends Service { def run() = this.go() }
                    }
                "#),
            ],
            |rows| {
                let targets = |kind: &str, from: &str| {
                    let suffix = format!(":{from}");
                    rows.iter()
                        .filter(|r| r.kind == kind && r.from_id.ends_with(&suffix))
                        .map(|r| r.to_id.as_str())
                        .collect::<Vec<_>>()
                };
                for (owner, file, base) in [
                    ("Local", "Client", "Service"),
                    ("Qualified", "Lib", "Right"),
                    ("Wild", "Lib", "Service"),
                    ("Chosen", "Lib", "Service"),
                ] {
                    assert_eq!(targets("IMPLEMENTS", owner),
                        [format!("fixture:Scala:{file}.scala:trait:{base}")]);
                    assert_eq!(targets("CALLS", &format!("{owner}.run")),
                        [format!("fixture:Scala:{file}.scala:method:{base}.go")]);
                }
                for blocked in ["Hidden", "Unknown", "Ambiguous", "Exclude", "Original"] {
                    assert!(targets("CALLS", &format!("{blocked}.run")).is_empty());
                    for kind in ["IMPLEMENTS", "EXTENDS", "INHERITS"] {
                        assert!(targets(kind, blocked).iter().all(|id| id.starts_with("external:")));
                    }
                }
            },
        );
    }

    #[test]
    fn scala_jvm_parents_preserve_known_methods_and_block_unknown_mixins() {
        dispatch(
            &[
                ("Over.java", "package app;\nclass Over { int pick(int x) {return 1;} int pick(String x) {return 2;} }"),
                (
                    "J.java",
                    "package app;\npublic class J { public int help() { return 1; } }",
                ),
                (
                    "Decoys.java",
                    "package app;\nclass Home { int go() { return 0; } }\nclass Twin { int go() { return 0; } }",
                ),
                ("K.kt", "package app\nopen class K { fun kHelp(): Int = 1 }\nopen class Twin { fun go(): Int = 2 }"),
                (
                    "G.groovy",
                    "package app\nclass G { int gHelp() { return 1 } }",
                ),
                (
                    "Trap.java",
                    "package trap;\nclass J { public int help() { return 0; } }",
                ),
                (
                    "Child.scala",
                    r#"
                    package app
                    class Home { def go(): Int = 1 }
                    class Local extends Home { def run() = this.go() }
                    class UnknownParent extends Twin { def run() = this.go() }
                    class Ambiguous extends Over { def run() = this.pick(value) }
                    class Direct extends J { def run() = this.help() }
                    class Mid extends J
                    class Via extends Mid { def run() = this.help() }
                    class Mixed extends J with Unknown { def run() = this.help() }
                    class KChild extends K { def run() = this.kHelp() }
                    class GChild extends G { def run() = this.gHelp() }
                "#,
                ),
            ],
            &[
                ("Local.run", "Child.scala:method:Home.go"),
                ("Direct.run", "J.java:method:J.help"),
                ("Via.run", "J.java:method:J.help"),
                ("KChild.run", "K.kHelp"),
                ("GChild.run", "G.gHelp"),
            ],
        );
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
