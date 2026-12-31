//! Scala method selection on explicit and implicit `this` receivers.
#[path = "parents.rs"]
mod parents;
use super::*;
use crate::syntax::call_sites::{
    scala::{
        BoundKind, Declaration, Declarations, Form, Imports, Literal, Method, MethodDeclaration,
        PrivateScope, Receiver, ThisCall, TypeBound, TypeName,
    },
    Exclusions,
};
pub(in crate::edges) use parents::Parents;

#[derive(Default)]
pub(in crate::edges::full_calls) struct Dispatch<'a> {
    // Only the selected occurrences survive the hierarchy pass.
    calls: HashMap<&'a str, Vec<Selected<'a>>>,
    // An unresolved bare call may still construct a type or call a free
    // function. Check the actual target selected by the direct pass.
    non_member: HashSet<(&'a str, Option<usize>, &'a str)>,
    pub(in crate::edges::full_calls) consumed: HashMap<&'a str, HashSet<usize>>,
}

struct Selected<'a> {
    at: usize,
    spelling: &'a str,
    caller: Option<usize>,
    method: &'a Symbol,
    inherited: bool,
    parameter: Option<&'a str>,
    local: bool,
}

struct Owner<'a> {
    symbol: &'a Symbol,
    decl: &'a Declaration,
    facts: &'a Declarations,
    enclosing: Option<&'a str>,
    methods: HashMap<&'a str, Vec<(&'a Symbol, &'a MethodDeclaration)>>,
}

type Bases<'a> = HashMap<&'a str, Vec<Option<&'a str>>>;
type Arguments<'a> = HashMap<&'a str, ParameterType<'a>>;

impl<'a> Owner<'a> {
    // Private methods are not inherited. For imports from an object, walk
    // the actual enclosing templates so a namesake in a different block,
    // enclosing declaration or compilation unit cannot grant access.
    fn private_object_visible_to(&self, caller: &Self) -> bool {
        if !self.decl.singleton || self.symbol.file_path != caller.symbol.file_path {
            return false;
        }
        std::iter::successors(Some(caller.decl), |d| caller.facts.types.get(&d.enclosing?)).any(
            |d| {
                d.start == self.decl.start
                    || (!d.singleton
                        && d.path == self.decl.path
                        && d.enclosing == self.decl.enclosing
                        && d.local_scope == self.decl.local_scope)
            },
        )
    }

    // Apply the same access rules before overload selection and before
    // deciding whether a member competes with an import.
    fn accessible_methods<'b>(
        &'b self,
        name: &str,
        caller: &'b Self,
    ) -> impl Iterator<Item = (&'a Symbol, &'a MethodDeclaration)> + 'b {
        self.methods
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |(_, method)| {
                self.symbol.id == caller.symbol.id
                    || match &method.private_to {
                        None => true,
                        Some(PrivateScope::This) => false,
                        Some(PrivateScope::Template) => self.private_object_visible_to(caller),
                        Some(PrivateScope::Qualified(q)) => {
                            visible_from(q, &self.decl.path, &caller.decl.path)
                        }
                    }
            })
    }

    fn expand_alias(&self, ty: &'a TypeName, shadowed: &[String]) -> &'a TypeName {
        match ty.0.as_slice() {
            [name] if !shadowed.contains(name) => self
                .decl
                .type_members
                .get(name)
                .and_then(Option::as_ref)
                .unwrap_or(ty),
            _ => ty,
        }
    }
}

// Preserve the binding of each component across substitutions. Spelling
// alone would conflate Array[Item] in two different import scopes.
#[derive(Clone, Copy, PartialEq)]
enum TypePart<'a> {
    Builtin(&'static str),
    Declared(&'a str),
    Member(&'a str, &'a str),
    MethodParameter(usize),
    Punctuation(&'a str),
    Unknown(&'a str),
    Ambiguous,
}

#[derive(Clone, PartialEq)]
struct ParameterType<'a>(Vec<TypePart<'a>>);

impl<'a> ParameterType<'a> {
    // Only a direct use of a method parameter takes the actual type here.
    // A nested occurrence such as List[A] is not the type A itself.
    fn applied<'s>(&'s self, actual: &'s [Self]) -> &'s Self {
        match self.0.as_slice() {
            [TypePart::MethodParameter(slot)] => actual.get(*slot).unwrap_or(self),
            _ => self,
        }
    }

    // Split only the outer tuple. Substituted type arguments can themselves
    // contain tuples or applications with several arguments.
    fn tuple_inputs(&self) -> Option<Vec<Self>> {
        use TypePart::Punctuation;
        let [Punctuation("("), body @ .., Punctuation(")")] = self.0.as_slice() else {
            return None;
        };
        let mut inputs = Vec::new();
        let mut depth = 0usize;
        let mut start = 0;
        for (i, part) in body.iter().enumerate() {
            match part {
                Punctuation("(" | "[") => depth += 1,
                Punctuation(")" | "]") => depth = depth.checked_sub(1)?,
                Punctuation(",") if depth == 0 => {
                    if i == start {
                        return None;
                    }
                    inputs.push(Self(body[start..i].to_vec()));
                    start = i + 1;
                }
                _ => {}
            }
        }
        if depth != 0 || inputs.is_empty() || start == body.len() {
            return None;
        }
        inputs.push(Self(body[start..].to_vec()));
        Some(inputs)
    }

    // Scala arrays are invariant. Never infer this property for a
    // shadowing class called Array or an unresolved type constructor.
    fn concrete_array(&self) -> bool {
        matches!(
            self.0.as_slice(),
            [
                TypePart::Builtin("Array"),
                TypePart::Punctuation("["),
                ..,
                TypePart::Punctuation("]")
            ]
        ) && self.0.iter().all(|part| {
            matches!(
                part,
                TypePart::Builtin(_) | TypePart::Declared(_) | TypePart::Punctuation(_)
            )
        })
    }
}

// Resolve each type in the scope where it was written, before passing
// it through a parent which may bind the same name differently.
fn specialize<'a>(
    ty: &'a TypeName,
    args: Option<&Arguments<'a>>,
    shadowed: &[String],
    source: &Symbol,
    call_at: Option<usize>,
    types: &Parents<'a>,
) -> Option<ParameterType<'a>> {
    let mut parts = Vec::with_capacity(ty.0.len());
    for part in &ty.0 {
        if let Some(index) = shadowed.iter().position(|p| p == part) {
            parts.push(TypePart::MethodParameter(index));
        } else if let Some(bound) = args.and_then(|map| map.get(part.as_str())) {
            parts.extend_from_slice(&bound.0);
        } else if matches!(part.as_str(), "(" | ")" | "[" | "]" | ",") {
            parts.push(TypePart::Punctuation(part));
        } else {
            parts.push(types.parameter_type(source, part, call_at));
        }
        // Repeated nesting such as Pair[A, A] can grow exponentially.
        if parts.len() > 65536 {
            return None;
        }
    }
    Some(ParameterType(parts))
}

// Reverse postorder visits a child before each of its parents. Compose
// type arguments along these same edges, including through a diamond.
fn substitutions<'a>(
    order: &[&'a str],
    owners: &HashMap<&'a str, Owner<'a>>,
    bases: &Bases<'a>,
    types: &Parents<'a>,
) -> Option<HashMap<&'a str, Arguments<'a>>> {
    let mut result = HashMap::new();
    for &id in order {
        let Some(owner) = owners.get(id) else {
            continue;
        };
        let direct = bases.get(id).into_iter().flatten();
        for (base, parent) in direct.zip(&owner.decl.parents) {
            let (Some(base), Some(parent)) = (base, parent) else {
                continue;
            };
            let Some(target) = owners.get(base) else {
                continue;
            };
            let names = &target.decl.formals;
            if names.is_empty() || names.len() != parent.args.len() {
                continue;
            }
            let mut values = Arguments::new();
            for (name, ty) in names.iter().zip(&parent.args) {
                values.insert(
                    name,
                    specialize(ty, result.get(id), &[], owner.symbol, None, types)?,
                );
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
    types: Vec<ParameterType<'a>>,
    result_inputs: Option<Vec<ParameterType<'a>>>,
    bounds: Vec<TypeBound<ParameterType<'a>>>,
}

impl<'a> Candidate<'a> {
    // Scala 2 allows a parameterless method to override an empty clause.
    // Compare the declared parameters here, before deciding what is applied.
    fn same_signature(&self, other: &Self) -> bool {
        self.method.formals.len() == other.method.formals.len()
            && self.method.constrained == other.method.constrained
            && self.bounds == other.bounds
            && self.types == other.types
            && self.method.parameters().iter().map(|p| p.repeated).eq(other
                .method
                .parameters()
                .iter()
                .map(|p| p.repeated))
    }

    // Both forms of adaptation require a matching positional input list.
    // A known mismatch excludes this candidate, an uncertain literal blocks
    // selection of a different candidate.
    fn accepts_inputs(
        &self,
        inputs: &[ParameterType<'a>],
        site: &Application,
        bases: &Bases<'a>,
    ) -> Option<bool> {
        if inputs.len() != site.call.args.len()
            || site.call.args.iter().any(|arg| arg.name.is_some())
        {
            return Some(false);
        }
        let type_args = site.type_args.as_deref();
        if let Some(actual) = type_args {
            if !self.accepts_types(actual, bases)? {
                return Some(false);
            }
        }
        for (position, input) in inputs.iter().enumerate() {
            let ty = input.applied(type_args.unwrap_or_default());
            if ty.0.contains(&TypePart::Ambiguous) {
                return None;
            }
            match conversion(site, position, ty) {
                None => return Some(false),
                Some(Conversion::Uncertain) if site.call.args[position].literal.is_some() => {
                    return None
                }
                _ => {}
            }
        }
        Some(true)
    }

    // A missing parent can hide a body without severing a known override.
    // Beyond that boundary only a proven ancestor of this declaration can
    // supply defaults. A sibling with a matching signature is insufficient.
    fn defaults(&self, later: &[Self], hidden: &[Self], bases: &Bases<'a>) -> Vec<bool> {
        let mut defaults: Vec<_> = self.method.parameters().iter().map(|p| p.default).collect();
        let mut ancestors = None;
        let visible = later.iter().filter(|base| self.same_signature(base));
        let inherited = hidden.iter().filter(|base| {
            self.same_signature(base)
                && ancestors
                    .get_or_insert_with(|| linearize(&self.symbol.container_id, bases).0)
                    .contains(&base.symbol.container_id.as_str())
        });
        for base in visible.chain(inherited) {
            // Parameter names may change in the override.
            for (default, param) in defaults.iter_mut().zip(base.method.parameters()) {
                *default |= param.default;
            }
        }
        defaults
    }

    fn known_signature(&self) -> bool {
        let known = |ty: &ParameterType| {
            !ty.0.is_empty()
                && ty
                    .0
                    .iter()
                    .all(|part| !matches!(part, TypePart::Ambiguous | TypePart::Unknown(_)))
        };
        (!self.method.constrained || !self.bounds.is_empty())
            && self.types.iter().all(known)
            && self.bounds.iter().all(|b| known(&b.ty))
    }

    // Only a proven mismatch can eliminate a competitor. An unresolved
    // type or an incomplete ancestry cannot establish a negative result.
    fn accepts_types(&self, actual: &[ParameterType<'a>], bases: &Bases<'a>) -> Option<bool> {
        if self.method.constrained && self.bounds.is_empty() {
            return None;
        }
        for bound in &self.bounds {
            let argument = actual.get(bound.parameter)?;
            let limit = bound.ty.applied(actual);
            let (sub, sup) = match bound.kind {
                BoundKind::Upper => (argument, limit),
                BoundKind::Lower => (limit, argument),
                // Context evidence distinguishes signatures but does not
                // require a subtype relationship with the argument.
                BoundKind::Context => continue,
            };
            let matches = match (sub.0.as_slice(), sup.0.as_slice()) {
                (_, [TypePart::Builtin("Any")]) => true,
                ([TypePart::Builtin(a)], [TypePart::Builtin(b)]) => a == b,
                ([TypePart::Declared(from)], [TypePart::Declared(to)]) if from == to => true,
                ([TypePart::Declared(from)], [TypePart::Declared(to)]) => {
                    let (ancestors, _, incomplete) = linearize(from, bases);
                    let found = ancestors.contains(to);
                    if !found && incomplete {
                        return None;
                    }
                    found
                }
                ([TypePart::Builtin(_)], [TypePart::Declared(_)])
                | ([TypePart::Declared(_)], [TypePart::Builtin(_)]) => false,
                _ => return None,
            };
            if !matches {
                return Some(false);
            }
        }
        Some(true)
    }
}

// Scala keeps a repeated base at its last occurrence. Finish the written
// parents once each, from left to right, then search reverse postorder.
// A missing parent blocks only the portion behind it. Keep those names
// for rejecting speculative bare calls, but never select a body there.
fn linearize<'a>(start: &'a str, bases: &Bases<'a>) -> (Vec<&'a str>, usize, bool) {
    enum Step<'a> {
        Visit(Option<&'a str>),
        Finish(&'a str, bool),
    }
    let mut stack = vec![Step::Visit(Some(start))];
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut order = Vec::new();
    let mut blocked = 0;
    let mut incomplete = false;
    while let Some(step) = stack.pop() {
        match step {
            Step::Visit(None) => {
                incomplete = true;
                blocked = order.len();
            }
            Step::Visit(Some(id)) => {
                if done.contains(id) {
                    continue;
                }
                if !active.insert(id) {
                    return (vec![start], 1, true);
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
    (order, visible, incomplete)
}

fn visible_from(qualifier: &str, owner: &str, caller: &str) -> bool {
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

struct Applicability<'a> {
    constrained: bool,
    omitted: bool,
    repeated: bool,
    discarded: Vec<usize>,
    widened: Vec<(usize, &'a str)>,
    // Candidates can be compared only when the unverified conversions
    // are the same at each argument position.
    uncertain: Vec<(usize, &'a ParameterType<'a>)>,
}

impl Applicability<'_> {
    fn outranks(&self, other: &Self) -> bool {
        // An explicit bound need not obscure a unique declaration, but
        // we cannot infer precedence between competing constrained calls.
        if self.constrained || other.constrained || self.uncertain != other.uncertain {
            return false;
        }
        // Discarding a value to Unit is a last resort. If two methods
        // discard different arguments neither is a proven winner.
        if self.discarded != other.discarded {
            return self.discarded.is_empty();
        }
        // Discard alternatives needing a default before comparing arity.
        if self.omitted != other.omitted {
            return !self.omitted;
        }
        // At equal default use, a repeated parameter cannot displace an
        // applicable fixed alternative even when only it matches exactly.
        if self.repeated && !other.repeated {
            return false;
        }
        if self.widened.is_empty() != other.widened.is_empty() {
            return self.widened.is_empty();
        }
        // Only equivalent direct matches can be separated by arity.
        // Widening different arguments does not give either method priority.
        !self.repeated
            && other.repeated
            && self.uncertain.is_empty()
            && self.widened == other.widened
    }
}

// Literal narrowing depends on the value, even when another overload
// would need a default argument. Check it before ranking candidates.
fn converts(literal: Literal, target: &str) -> bool {
    use Literal::{Int, Other};
    match (literal, target) {
        (Int(n), "Byte") => i8::try_from(n).is_ok(),
        (Int(n), "Short") => i16::try_from(n).is_ok(),
        (Int(n), "Char") => u16::try_from(n).is_ok(),
        (Int(_), "Long" | "Float" | "Double")
        | (Other("Long"), "Float" | "Double")
        | (Other("Float"), "Double")
        | (Other("Char"), "Int" | "Long" | "Float" | "Double")
        | (_, "Any") => true,
        _ => false,
    }
}

enum Conversion {
    Exact,
    Discarded,
    Widened(&'static str),
    Uncertain,
}

// The argument must have survived lexical shadow checks in sites.rs and
// type resolution in its caller. Never apply literal narrowing to a variable.
fn scalar(ty: &ParameterType<'_>) -> Option<&'static str> {
    match ty.0.as_slice() {
        [TypePart::Builtin(
            name @ ("Int" | "Long" | "Float" | "Double" | "Short" | "Byte" | "Char" | "String"
            | "Boolean"),
        )] => Some(name),
        _ => None,
    }
}

fn forwarded_conversion(source: &str, ty: &ParameterType<'_>) -> Option<Conversion> {
    match ty.0.as_slice() {
        [TypePart::Builtin("Unit")] => return Some(Conversion::Discarded),
        [TypePart::Builtin("Any")] => return Some(Conversion::Widened("Any")),
        _ => {}
    }
    let Some(target) = scalar(ty) else {
        return Some(Conversion::Uncertain);
    };
    if target == source {
        return Some(Conversion::Exact);
    }
    matches!(
        (source, target),
        ("Byte", "Short")
            | ("Byte" | "Short" | "Char", "Int")
            | ("Byte" | "Short" | "Char" | "Int", "Long")
            | ("Byte" | "Short" | "Char" | "Int" | "Long", "Float")
            | (
                "Byte" | "Short" | "Char" | "Int" | "Long" | "Float",
                "Double"
            )
    )
    .then_some(Conversion::Widened(target))
}

fn conversion(site: &Application, position: usize, ty: &ParameterType) -> Option<Conversion> {
    let Some(literal) = site.call.args[position].literal else {
        if let Some(actual) = site.parameters.get(&position) {
            if let Some(source) = scalar(actual) {
                return forwarded_conversion(source, ty);
            }
            if ty.concrete_array() && ty != actual {
                return None;
            }
        }
        return Some(Conversion::Uncertain);
    };
    match ty.0.as_slice() {
        [TypePart::Builtin(name)] if *name == literal.name() => Some(Conversion::Exact),
        [TypePart::Builtin("Unit")] => Some(Conversion::Discarded),
        [TypePart::Builtin(name)] if converts(literal, name) => Some(Conversion::Widened(name)),
        [TypePart::Builtin(_) | TypePart::Declared(_)] => None,
        _ => Some(Conversion::Uncertain),
    }
}

fn applicable<'a>(
    candidate: &'a Candidate,
    defaults: &[bool],
    site: &'a Application,
) -> Option<Applicability<'a>> {
    let args = &site.call.args;
    let type_args = site.type_args.as_deref();
    let params = candidate.method.parameters();
    let mut used = vec![false; params.len()];
    let mut discarded = Vec::new();
    let mut widened = Vec::new();
    let mut uncertain = Vec::new();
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
        let ty = candidate.types[i].applied(type_args.unwrap_or_default());
        match conversion(site, position, ty)? {
            Conversion::Exact => {}
            Conversion::Discarded => discarded.push(position),
            Conversion::Widened(name) => widened.push((position, name)),
            Conversion::Uncertain => uncertain.push((position, ty)),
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
    Some(Applicability {
        constrained: type_args.is_some() && candidate.method.constrained,
        omitted,
        repeated: params.last().is_some_and(|p| p.repeated),
        discarded,
        widened,
        uncertain,
    })
}

// Concrete methods take priority over abstract declarations of the same
// signature. A unique abstract declaration is itself a valid call target.
fn select<'a>(
    methods: &[Candidate<'a>],
    defaults_only: &[Candidate<'a>],
    site: &Application,
    bases: &Bases<'a>,
) -> Option<&'a Symbol> {
    let type_args = site.type_args.as_deref();
    let mut best: Option<(&Symbol, Applicability)> = None;
    let mut others = Vec::new();
    let mut parameterless = Vec::new();
    let mut single = Vec::new();
    for (i, current) in methods.iter().enumerate() {
        let method = current.method;
        if type_args.is_some_and(|types| types.len() != method.formals.len()) {
            continue;
        }
        if methods.iter().enumerate().any(|(j, other)| {
            other.symbol.container_id != current.symbol.container_id
                && (other.method.abstract_decl, j) < (method.abstract_decl, i)
                && other.same_signature(current)
        }) {
            continue;
        }
        if method.params.is_none() {
            // An inherited () still invokes the winning override. It cannot
            // consume a nonempty argument list meant for a returned function.
            let inherited_empty = site.call.args.is_empty()
                && methods[i + 1..].iter().any(|base| {
                    base.symbol.container_id != current.symbol.container_id
                        && matches!(base.method.params.as_deref(), Some([]))
                        && current.same_signature(base)
                });
            if !inherited_empty {
                parameterless.push(current);
                continue;
            }
        }
        if site.call.args.len() > 1 && matches!(method.parameters(), [p] if !p.repeated) {
            single.push(current);
            continue;
        }
        let defaults = current.defaults(&methods[i + 1..], defaults_only, bases);
        let Some(score) = applicable(current, &defaults, site) else {
            continue;
        };
        if let Some(actual) = type_args {
            if !current.accepts_types(actual, bases)? {
                continue;
            }
        }
        // A unique declaration cannot prove a conversion involving an
        // explicit type argument or an ambiguous type binding.
        if score.uncertain.iter().any(|(position, ty)| {
            ty.0.contains(&TypePart::Ambiguous)
                || (type_args.is_some() && site.call.args[*position].literal.is_some())
        }) {
            return None;
        }
        let Some((symbol, prior)) = &mut best else {
            best = Some((current.symbol, score));
            continue;
        };
        if score.outranks(prior) {
            *symbol = current.symbol;
            others.push(std::mem::replace(prior, score));
        } else {
            others.push(score);
        }
    }
    // A later declaration may beat an earlier tie. Only emit a target
    // when it wins against every other applicable overload.
    let Some((symbol, score)) = best else {
        // Scala 2 can pack several arguments into a single tuple. Never
        // let this break a tie between directly applicable overloads.
        let mut adapted = None;
        for candidate in single {
            let ty = candidate.types[0].applied(type_args.unwrap_or_default());
            let Some(inputs) = ty.tuple_inputs() else {
                // Only a known non-tuple constructor excludes a competitor.
                // An unresolved name can denote Tuple2 or a tuple alias.
                if matches!(
                    ty.0.first(),
                    Some(TypePart::Builtin(_) | TypePart::Declared(_))
                ) {
                    continue;
                }
                return None;
            };
            if candidate.accepts_inputs(&inputs, site, bases)?
                && adapted.replace(candidate.symbol).is_some()
            {
                return None;
            }
        }
        if adapted.is_some() {
            return adapted;
        }
        // The arguments may instead apply to a returned function.
        let [winner] = parameterless.as_slice() else {
            return None;
        };
        return winner
            .accepts_inputs(winner.result_inputs.as_deref()?, site, bases)?
            .then_some(winner.symbol);
    };
    others
        .iter()
        .all(|other| score.outranks(other))
        .then_some(symbol)
}

struct Application<'a> {
    call: &'a ThisCall,
    type_args: Option<Vec<ParameterType<'a>>>,
    parameters: HashMap<usize, ParameterType<'a>>,
    name: &'a str,
    file: &'a str,
    direct: bool,
    unique: bool,
    local: Option<&'a Symbol>,
}

struct Lookup<'i, 'a> {
    index: &'i Index<'a>,
    types: &'i Parents<'a>,
    bases: Bases<'a>,
    owners: HashMap<&'a str, Owner<'a>>,
    objects: HashMap<&'a str, Option<&'a str>>,
    overloaded: HashSet<(&'a str, &'a str)>,
}

impl<'i, 'a> Lookup<'i, 'a> {
    fn new(inv: &'a Inventory, index: &'i Index<'a>, types: &'i Parents<'a>) -> Self {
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
            types,
            bases: Bases::new(),
            owners: HashMap::new(),
            objects: HashMap::new(),
            overloaded,
        }
    }

    fn receiver(&self, owner: &'a str, receiver: &Receiver, src: &[u8]) -> Option<&'a str> {
        match receiver {
            Receiver::Current => Some(owner),
            Receiver::Unresolved => None,
            Receiver::Qualified(range) => {
                let name = std::str::from_utf8(&src[range.clone()]).ok()?;
                std::iter::successors(Some(owner), |id| self.owners[id].enclosing).find(|id| {
                    self.owners[id].symbol.name.trim_matches('`') == name.trim_matches('`')
                })
            }
        }
    }

    // The flag identifies a single declaration, for which the ordinary
    // direct-call pass can retain its existing file-level evidence.
    fn method(
        &self,
        order: &[&'a str],
        visible: usize,
        id: &str,
        name: &str,
        site: &Application,
        bindings: &HashMap<&str, Arguments<'a>>,
    ) -> Option<(&'a Symbol, bool)> {
        if site.type_args.as_ref().is_some_and(Vec::is_empty) {
            return None;
        }
        let mut methods: Vec<Candidate> = Vec::new();
        let mut defaults_only = Vec::new();
        for (position, &ty) in order.iter().enumerate() {
            // Stop at the dispatch boundary unless a visible method could
            // use an omitted argument.
            if position == visible
                && methods
                    .iter()
                    .all(|m| m.method.parameters().len() <= site.call.args.len())
            {
                break;
            }
            let hidden = position >= visible;
            let Some(owner) = self.owners.get(ty) else {
                if hidden {
                    continue;
                }
                // A known JVM parent participates at its actual position,
                // never as a fallback past an unresolved mixin.
                if let Some(method) = self.index.methods.get(ty).and_then(|m| m.get(name)) {
                    if methods.is_empty() {
                        // Type application cannot change the identity of
                        // a unique member. A JVM overload set is opaque.
                        return (!self.overloaded.contains(&(ty, name)))
                            .then_some((*method, false));
                    }
                    break;
                }
                continue;
            };
            for (symbol, declaration) in owner.accessible_methods(name, &self.owners[id]) {
                // A visible overload with an unknown signature could beat
                // any parsed candidate. Hidden bases can only supply defaults.
                let Some(method) = &declaration.signature else {
                    if hidden {
                        continue;
                    }
                    return None;
                };
                if hidden
                    && (method.parameters().len() <= site.call.args.len()
                        || !method.parameters().iter().any(|p| p.default))
                {
                    continue;
                }
                let resolve = |param: &'a TypeName| {
                    specialize(
                        owner.expand_alias(param, &method.formals),
                        bindings.get(ty),
                        &method.formals,
                        symbol,
                        None,
                        self.types,
                    )
                };
                let types = method
                    .parameters()
                    .iter()
                    .map(|p| resolve(&p.ty))
                    .collect::<Option<_>>();
                let bounds = method
                    .bounds
                    .iter()
                    .map(|b| {
                        Some(TypeBound {
                            parameter: b.parameter,
                            kind: b.kind,
                            ty: resolve(&b.ty)?,
                        })
                    })
                    .collect::<Option<_>>();
                let (Some(types), Some(bounds)) = (types, bounds) else {
                    if hidden {
                        continue;
                    }
                    return None;
                };
                let result_inputs = method
                    .result_inputs
                    .as_ref()
                    .and_then(|inputs| inputs.iter().map(resolve).collect());
                let candidate = Candidate {
                    symbol,
                    method,
                    types,
                    result_inputs,
                    bounds,
                };
                if !hidden {
                    methods.push(candidate);
                } else if candidate.known_signature() {
                    defaults_only.push(candidate);
                }
            }
        }
        select(&methods, &defaults_only, site, &self.bases).map(|s| (s, methods.len() == 1))
    }

    // A block import and an accessible member have competing bindings:
    // the import is nearer, but the member has higher precedence. A
    // private base method is not an inherited binding.
    fn conflicts_with_import(
        &self,
        order: &[&str],
        id: &str,
        name: &str,
        imported: &Symbol,
    ) -> bool {
        order.iter().any(|&ty| {
            let Some(member) = self.index.methods.get(ty).and_then(|m| m.get(name)) else {
                return false;
            };
            let Some(owner) = self.owners.get(ty) else {
                return member.id != imported.id;
            };
            owner
                .accessible_methods(name, &self.owners[id])
                .any(|(symbol, _)| symbol.id != imported.id)
        })
    }

    // Template imports and outer scopes cannot displace a member.
    fn helper(
        &self,
        id: &'a str,
        site: &Application,
        has_member: bool,
    ) -> Option<Option<&'a Symbol>> {
        use parents::ImportMatch::{Binding, Inaccessible};
        let caller = &self.owners[id];
        if caller.facts.imports.is_empty() && caller.enclosing.is_none() {
            return None;
        }
        let mut outer = caller.enclosing;
        let resolve = |owner, caller, name: &str| {
            let source = &self.owners[owner];
            source.methods.get(name)?;
            if source
                .accessible_methods(name, &self.owners[caller])
                .next()
                .is_none()
            {
                return Some(Inaccessible);
            }
            Some(Binding(
                self.method(&[owner], 1, caller, name, site, &HashMap::new())
                    .map(|(s, _)| s),
            ))
        };
        let imported = |scope: &str, path: &str| {
            let (prefix, method) = path.rsplit_once('.')?;
            let local = std::iter::successors(Some(id), |owner| self.owners[owner].enclosing)
                .map(|owner| &self.owners[owner])
                .find(|owner| owner.decl.path == scope)
                .and_then(|owner| {
                    self.types.local_object(
                        owner.symbol,
                        prefix,
                        site.call.method.start,
                        &caller.decl.path,
                    )
                });
            let Some(object) = local.or_else(|| {
                self.objects
                    .get(parents::qualified(scope, prefix).as_str())
                    .copied()
            })?
            else {
                return Some(Binding(None));
            };
            if caller.decl.in_package && !self.owners[object].decl.in_package {
                return None;
            }
            resolve(object, id, method)
        };
        let in_scope = |scope: &str, local_only| {
            parents::import_target(
                &caller.facts.imports,
                scope,
                site.call.method.start,
                site.name,
                local_only,
                imported,
                |symbol| symbol.id.as_str(),
            )
        };
        if has_member {
            return match in_scope(&caller.decl.path, true) {
                Some(Binding(target)) => Some(target),
                Some(Inaccessible) | None => None,
            };
        }
        let mut inaccessible = false;
        for scope in parents::scopes(&caller.decl.path) {
            if let Some(owner) = outer.filter(|&t| self.owners[t].decl.path == scope) {
                if let Some(Binding(found)) = resolve(owner, owner, site.name) {
                    return Some(found);
                }
                outer = self.owners[owner].enclosing;
            }
            match in_scope(scope, false) {
                Some(Binding(found)) => return Some(found),
                Some(Inaccessible) => inaccessible = true,
                None => {}
            }
        }
        // Keep looking for visible outer bindings, but never let the
        // direct pass recover a private method by name alone.
        inaccessible.then_some(None)
    }
}

impl<'a> Dispatch<'a> {
    pub(in crate::edges::full_calls) fn new(
        inv: &'a Inventory,
        index: &Index<'a>,
        types: &Parents<'a>,
        parents: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        let files = inv.files.iter().filter_map(|file| {
            if file.language != "Scala" {
                return None;
            }
            let declarations = file.facts.as_ref()?.scala.as_ref()?;
            let sites = match &file.call_exclusions {
                Exclusions::ScalaCalls(sites) => Some(sites),
                _ => None,
            };
            Some((file, declarations, sites))
        });
        if !files.clone().any(|(_, _, sites)| {
            sites.is_some_and(|s| {
                !s.this_calls.is_empty() || !s.selections.is_empty() || !s.bare.is_empty()
            })
        }) {
            return Self::default();
        }
        let forwarded = crate::next::selected("Scala");
        let mut lookup = Lookup::new(inv, index, types);
        for (from, to) in parents {
            lookup.bases.entry(from).or_default().push(to);
        }
        let mut result = Self::default();
        let mut sites = HashMap::new();
        let mut selections = Vec::new();
        for (file, facts, calls) in files {
            let mut by_start = HashMap::new();
            let mut unique = HashMap::new();
            let mut functions = HashMap::new();
            for s in &file.symbols {
                if matches!(s.kind.as_str(), "method" | "function") {
                    functions.insert(s.source_start_byte, s);
                }
                if matches!(s.kind.as_str(), "method" | "function") || is_type(s) {
                    unique
                        .entry(s.name.as_str())
                        .and_modify(|one| *one = false)
                        .or_insert(true);
                }
                let Some(decl) = facts.types.get(&s.source_start_byte) else {
                    continue;
                };
                let id = s.id.as_str();
                if decl.parents.iter().any(Option::is_none) {
                    // The hierarchy emits only named bases. Restore the
                    // undecidable slots before computing dispatch order.
                    let mut known = lookup.bases.remove(id).into_iter().flatten();
                    let ordered = decl
                        .parents
                        .iter()
                        .map(|parent| parent.as_ref().and_then(|_| known.next().flatten()));
                    lookup.bases.insert(id, ordered.collect());
                }
                by_start.insert(s.source_start_byte, id);
                if decl.singleton && !facts.in_block(decl) {
                    lookup
                        .objects
                        .entry(&decl.path)
                        .and_modify(|id| *id = None)
                        .or_insert(Some(id));
                }
                lookup.owners.insert(
                    id,
                    Owner {
                        symbol: s,
                        decl,
                        facts,
                        enclosing: None,
                        methods: HashMap::new(),
                    },
                );
            }
            for &id in by_start.values() {
                if let Some(owner) = lookup.owners.get_mut(id) {
                    owner.enclosing = owner
                        .decl
                        .enclosing
                        .and_then(|at| by_start.get(&at).copied());
                }
            }
            for s in &file.symbols {
                let Some(method) = facts.methods.get(&s.source_start_byte) else {
                    continue;
                };
                // Parsed method declarations exclude local functions. A member
                // of a block-local template is also marked local on the symbol.
                if s.kind != "method" {
                    continue;
                }
                if let Some(owner) = lookup.owners.get_mut(s.container_id.as_str()) {
                    owner.methods.entry(&s.name).or_default().push((s, method));
                }
            }
            let Some(calls) = calls else { continue };
            if forwarded {
                // A declaration on the enclosing template supplies the
                // statically selected symbol, even for an abstract def.
                // Never guess which concrete subclass will implement it.
                for (owner, caller, span) in &calls.bare {
                    let Some(&id) = by_start.get(owner) else {
                        continue;
                    };
                    let Some(name) = file
                        .content
                        .get(span.clone())
                        .and_then(|t| std::str::from_utf8(t).ok())
                    else {
                        continue;
                    };
                    let Some([(method, decl)]) =
                        lookup.owners[id].methods.get(name).map(Vec::as_slice)
                    else {
                        continue;
                    };
                    if decl
                        .signature
                        .as_ref()
                        .is_some_and(|sig| sig.params.is_none() && sig.formals.is_empty())
                    {
                        result.calls.entry(id).or_default().push(Selected {
                            at: span.start,
                            spelling: name,
                            caller: Some(*caller),
                            method,
                            inherited: false,
                            local: false,
                            parameter: None,
                        });
                    }
                }
                for selection in &calls.selections {
                    let Some(&id) = by_start.get(&selection.owner) else {
                        continue;
                    };
                    let Some(caller) = facts
                        .methods
                        .get(&selection.caller)
                        .and_then(|m| m.signature.as_ref())
                    else {
                        continue;
                    };
                    let Some(receiver) = file
                        .content
                        .get(selection.receiver.clone())
                        .and_then(|b| std::str::from_utf8(b).ok())
                    else {
                        continue;
                    };
                    let Some(name) = file
                        .content
                        .get(selection.method.clone())
                        .and_then(|b| std::str::from_utf8(b).ok())
                    else {
                        continue;
                    };
                    let Some(param) = caller
                        .parameters()
                        .iter()
                        .find(|p| p.name == receiver && !p.repeated)
                    else {
                        continue;
                    };
                    let owner = &lookup.owners[id];
                    let [ty] = owner.expand_alias(&param.ty, &caller.formals).0.as_slice() else {
                        continue;
                    };
                    if caller.formals.contains(ty) {
                        continue;
                    }
                    if let TypePart::Declared(target) =
                        types.parameter_type(owner.symbol, ty, Some(selection.caller))
                    {
                        selections.push((id, selection, receiver, target, name));
                    }
                }
            }
            for call in &calls.this_calls {
                let Some(&id) = by_start.get(&call.owner) else {
                    continue;
                };
                let Ok(name) = std::str::from_utf8(&file.content[call.method.clone()]) else {
                    continue;
                };
                let direct = call.form != Form::Selected
                    && calls
                        .direct
                        .binary_search_by_key(&call.method.start, |d| d.name.start)
                        .is_ok();
                let Some(receiver) = lookup.receiver(id, &call.receiver, &file.content) else {
                    if direct {
                        result
                            .consumed
                            .entry(file.path.as_str())
                            .or_default()
                            .insert(call.method.start);
                    }
                    continue;
                };
                let local = match call.form {
                    Form::Local(at) => functions.get(&at).copied().filter(|s| s.name == name),
                    _ => None,
                };
                let caller = call
                    .caller
                    .and_then(|at| facts.methods.get(&at)?.signature.as_ref());
                let shadowed = caller.map_or(&[][..], |method| method.formals.as_slice());
                let owner = &lookup.owners[id];
                let parameters = call
                    .args
                    .iter()
                    .enumerate()
                    .filter_map(|(i, arg)| {
                        let name = arg.parameter.as_ref()?;
                        let param = caller?
                            .parameters()
                            .iter()
                            .find(|p| p.name == *name && !p.repeated)?;
                        let ty = owner.expand_alias(&param.ty, shadowed);
                        if ty.0.len() == 1 && !forwarded {
                            return None;
                        }
                        let actual =
                            specialize(ty, None, shadowed, owner.symbol, call.caller, types)?;
                        (actual.concrete_array() || forwarded && scalar(&actual).is_some())
                            .then_some((i, actual))
                    })
                    .collect();
                let type_args = call.type_args.as_ref().map(|args| {
                    args.iter()
                        .map(|ty| {
                            let (ty, at) = calls.type_argument(ty, call.method.start)?;
                            specialize(
                                owner.expand_alias(ty, shadowed),
                                None,
                                shadowed,
                                owner.symbol,
                                Some(at),
                                types,
                            )
                        })
                        .collect::<Option<Vec<_>>>()
                        .unwrap_or_default()
                });
                // Resolve argument types in the caller, but dispatch on the
                // selected template's linearization.
                sites.entry(receiver).or_insert_with(Vec::new).push((
                    id,
                    Application {
                        call,
                        type_args,
                        parameters,
                        name,
                        file: &file.path,
                        direct,
                        unique: unique.get(name) == Some(&true),
                        local,
                    },
                ));
            }
        }
        // Resolve after loading every template, including those declared
        // in later files. A val, an overload set, or a def with an explicit
        // argument list (even empty) cannot establish a parameterless call.
        for (id, selection, receiver, target, name) in selections {
            let Some([(method, decl)]) = lookup
                .owners
                .get(target)
                .and_then(|owner| owner.methods.get(name))
                .map(Vec::as_slice)
            else {
                continue;
            };
            if decl.private_to.is_some()
                || !decl
                    .signature
                    .as_ref()
                    .is_some_and(|m| m.params.is_none() && m.formals.is_empty() && !m.abstract_decl)
            {
                continue;
            }
            result.calls.entry(id).or_default().push(Selected {
                at: selection.method.start,
                spelling: name,
                caller: Some(selection.caller),
                method,
                inherited: false,
                local: false,
                parameter: Some(receiver),
            });
        }
        for (id, calls) in sites {
            let (order, visible, incomplete) = linearize(id, &lookup.bases);
            let bindings = substitutions(&order, &lookup.owners, &lookup.bases, types);
            for (caller_owner, site) in calls {
                let Application {
                    call,
                    name,
                    file,
                    direct,
                    unique,
                    local,
                    ..
                } = site;
                let mut lexical = local.is_some();
                let member = || {
                    bindings
                        .as_ref()
                        .and_then(|b| lookup.method(&order, visible, id, name, &site, b))
                };
                let target = match call.form {
                    Form::Local(_) => local.map(|s| (s, false)),
                    Form::Shadowed => None,
                    Form::Bare => {
                        // The shared index also lists local defs under their
                        // template. They must still block name-only fallback,
                        // but only template members compete with imports.
                        let mut indexed = false;
                        let has_member = order.iter().any(|&ty| {
                            if !index.methods.get(ty).is_some_and(|m| m.contains_key(name)) {
                                return false;
                            }
                            indexed = true;
                            lookup.owners.get(ty).is_none_or(|owner| {
                                owner
                                    .accessible_methods(name, &lookup.owners[id])
                                    .next()
                                    .is_some()
                            })
                        });
                        match lookup.helper(id, &site, has_member) {
                            Some(Some(helper))
                                if has_member
                                    && lookup.conflicts_with_import(&order, id, name, helper) =>
                            {
                                None
                            }
                            Some(Some(helper)) => {
                                lexical = true;
                                Some((helper, false))
                            }
                            Some(None) if indexed => None,
                            None if indexed => member(),
                            None if !incomplete => continue,
                            _ => {
                                result.non_member.insert((file, call.caller, name));
                                continue;
                            }
                        }
                    }
                    _ => member(),
                };
                if direct {
                    // Consume undecidable calls and known losers before
                    // the name-only fallback sees them.
                    if target.is_some_and(|(s, single)| {
                        single
                            && !s.local
                            && ((s.container_id == id
                                && id == caller_owner
                                && call.form != Form::Bare)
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
                    result
                        .calls
                        .entry(caller_owner)
                        .or_default()
                        .push(Selected {
                            at: call.method.start,
                            spelling: name,
                            caller: call.caller,
                            method,
                            inherited: method.container_id != id,
                            parameter: None,
                            local: lexical
                                || (single && call.form == Form::Bare && method.container_id == id),
                        });
                }
            }
        }
        // Calls from different receiver groups can interleave in one body.
        // emit searches each caller's sites by byte offset.
        for selected in result.calls.values_mut() {
            selected.sort_unstable_by_key(|site| site.at);
        }
        result
    }

    pub(in crate::edges::full_calls) fn filter_direct(
        &self,
        calls: &Calls<'_>,
        from: Option<&Symbol>,
        name: &str,
        targets: &mut Vec<Relation>,
    ) {
        let site = (
            calls.source.path.as_str(),
            from.map(|s| s.source_start_byte),
            name,
        );
        if !self.non_member.contains(&site) {
            return;
        }
        if let Some(candidates) = calls.global.get(name) {
            targets.retain(|r| {
                !candidates
                    .iter()
                    .any(|s| s.kind == "method" && s.id == r.to_id)
            });
        }
    }

    // Explicit this calls are selected by Scala dispatch, outside the
    // generic receiver pass. Keep that overload choice for chained calls.
    pub(super) fn selected_at(&self, from: &Symbol, at: usize) -> Option<&'a Symbol> {
        let calls = self.calls.get(from.container_id.as_str())?;
        let index = calls.binary_search_by_key(&at, |site| site.at).ok()?;
        Some(calls[index].method)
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
            spelling,
            caller,
            method,
            inherited,
            parameter,
            local,
        } in &sites[first..]
        {
            if at >= offset + block.len() {
                break;
            }
            let start = at - offset;
            if caller.is_some_and(|start| start != from.source_start_byte)
                || from.id == method.id
                || block.get(start..start + spelling.len()) != Some(spelling)
            {
                continue;
            }
            let edge = if local {
                // Keep existing evidence for correct direct calls. A nearer
                // namesake cannot replace a parsed lexical declaration.
                let mut edge = calls
                    .targets(Some(from), spelling, false)
                    .into_iter()
                    // A cross-file lexical binding proves the import even
                    // when a name-only guess happens to pick the same target.
                    .find(|r| {
                        r.to_id == method.id
                            && (method.file_path == from.file_path || r.resolution != "name_only")
                    })
                    .unwrap_or_else(|| {
                        if method.file_path != from.file_path || spelling != method.name {
                            return resolved_call(
                                from,
                                method,
                                0.86,
                                "direct call expression resolved through import path",
                                "module",
                                "import_resolved",
                            );
                        }
                        resolved_call(
                            from,
                            method,
                            0.92,
                            call_forms::local_reason("Scala", method),
                            "file",
                            "exact",
                        )
                    });
                calls.call_site(&mut edge, Some(from), spelling);
                edge
            } else {
                let call = Site {
                    receiver: parameter.unwrap_or("this"),
                    method: &method.name,
                    arg_open: None,
                    resolved: true,
                };
                let (confidence, reason) = if parameter.is_some() {
                    (0.9, "parameterless method selected on a typed parameter")
                } else if !inherited {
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
                output.token(&edge, spelling, at);
            }
            if seen.insert(&method.id) {
                emit(edge);
            }
        }
    }
}

#[test]
fn scala_forwarded_parameter_conversion_preserves_uncertainty() {
    let builtin = |name| ParameterType(vec![TypePart::Builtin(name)]);
    assert!(matches!(
        forwarded_conversion("Int", &builtin("Int")),
        Some(Conversion::Exact)
    ));
    assert!(matches!(
        forwarded_conversion("Int", &builtin("Long")),
        Some(Conversion::Widened("Long"))
    ));
    assert!(forwarded_conversion("Int", &builtin("Byte")).is_none());
    assert!(forwarded_conversion("String", &builtin("Int")).is_none());
    assert!(forwarded_conversion("Int", &builtin("String")).is_none());
    let shadow = ParameterType(vec![TypePart::MethodParameter(0)]);
    assert!(scalar(&shadow).is_none());
    assert!(matches!(
        forwarded_conversion("Int", &shadow),
        Some(Conversion::Uncertain)
    ));
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
