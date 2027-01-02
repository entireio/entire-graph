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
            {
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
                        let actual =
                            specialize(ty, None, shadowed, owner.symbol, call.caller, types)?;
                        (actual.concrete_array() || scalar(&actual).is_some())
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

#[cfg(test)]
mod tests {
    fn check(files: &[(&str, &str)], verify: impl Fn(&[super::Relation])) {
        check_with_inventory(files, |_, rows| verify(rows));
    }

    fn check_with_inventory(
        files: &[(&str, &str)],
        verify: impl Fn(&super::Inventory, &[super::Relation]),
    ) {
        check_profile(files, true, verify);
    }

    fn check_profile(
        files: &[(&str, &str)],
        full: bool,
        verify: impl Fn(&super::Inventory, &[super::Relation]),
    ) {
        let files: Vec<_> = files
            .iter()
            .map(|&(path, src)| (path.into(), src.into()))
            .collect();
        let mut inv = crate::inventory::fixture_files(&files);
        inv.full = full;
        for cached in [false, true] {
            for file in &mut inv.files {
                if cached {
                    crate::provider::round_trip(file);
                }
            }
            crate::populate_with_options(&mut inv, 1, false);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut rows = Vec::new();
            crate::edges::resolve(&inv, &mut |r| rows.push(r));
            verify(&inv, &rows);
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
    fn scala_cyclic_ancestry_never_selects_a_bare_namesake() {
        for extra in ["", "package unrelated\ndef go() = 7"] {
            check(
                &[
                    ("Other.scala", extra),
                    (
                        "Cycle.scala",
                        r#"
                trait A extends B
                trait B extends A
                class Trap { def go(): Int = 1 }
                class Cyclic extends A { def run() = this.go(); def bare() = go() }
                class Mixed extends Trap with A { def run() = this.go(); def bare() = go() }
                class Clean extends Trap { def bare() = go() }
                class Local extends A { def use() = { def local() = 2; local() } }
                class Own extends A { def own() = 3; def use() = own() }
            "#,
                    ),
                ],
                |rows| {
                    assert_eq!(
                        call_pairs(rows, |_| true),
                        [
                            ("Clean.bare", "Trap.go"),
                            ("Local.use", "Local.local"),
                            ("Own.use", "Own.own")
                        ]
                    );
                },
            );
        }
    }

    #[test]
    fn scala_root_paths_bypass_lexical_and_imported_decoys() {
        check(
            &[
                (
                    "Root.scala",
                    "package lib\nclass Base { def go(): Int = 1 }",
                ),
                (
                    "Decoy.scala",
                    "package app.lib\nclass Base { def go(): Int = 2 }",
                ),
                (
                    "Client.scala",
                    r#"
                    package app
                    class Direct extends _root_.lib.Base { def run() = this.go() }
                    class Relative extends lib.Base { def run() = this.go() }
                    object Explicit {
                        import _root_.lib.{Base => Parent}
                        class Via extends Parent { def run() = this.go() }
                    }
                    object Wild {
                        import _root_.lib._
                        class Star extends Base { def run() = this.go() }
                    }
                    class Missing extends _root_.absent.Base { def run() = this.go() }
                "#,
                ),
            ],
            |rows| {
                for (name, file) in [
                    ("Direct", "Root"),
                    ("Relative", "Decoy"),
                    ("Via", "Root"),
                    ("Star", "Root"),
                ] {
                    for (kind, from, target) in [
                        ("EXTENDS", name.to_owned(), "class:Base"),
                        ("CALLS", format!("{name}.run"), "method:Base.go"),
                    ] {
                        let actual = rows
                            .iter()
                            .filter(|r| r.kind == kind && r.from_id.ends_with(&format!(":{from}")))
                            .map(|r| r.to_id.as_str())
                            .collect::<Vec<_>>();
                        assert_eq!(
                            actual,
                            [format!("fixture:Scala:{file}.scala:{target}")],
                            "{from}"
                        );
                    }
                }
                assert!(call_pairs(rows, |r| r.from_id.ends_with("Missing.run")).is_empty());
            },
        );
    }

    #[test]
    fn scala_right_associative_operators_use_the_right_receiver() {
        check(
            &[(
                "Operators.scala",
                r#"
                class C {
                    def +:(xs: List[C]) = 0
                    def run(xs: List[C]) = this +: xs
                    def grouped(xs: List[C]) = (this) +: (xs)
                    def dot(xs: List[C]) = this.+:(xs)
                    def append_:(i: Int) = i
                    def wrong(i: Int) = this append_: (i)
                    def reversed(i: Int) = this append_: i
                    def right(i: Int) = i append_: this
                    def ++(xs: List[C]) = 1
                    def left(xs: List[C]) = this ++ xs
                }
                class Stack {
                    def ::(x: Int) = 0
                    def push() = 1 :: (this)
                    def direct() = this.::(1)
                }
            "#,
            )],
            |rows| {
                let short = |id: &str| id.split_once(":method:").unwrap().1.to_owned();
                let mut calls = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS")
                    .map(|r| (short(&r.from_id), short(&r.to_id)))
                    .collect::<Vec<_>>();
                calls.sort();
                assert_eq!(
                    calls,
                    [
                        ("C.dot".into(), "C.+:".into()),
                        ("C.left".into(), "C.++".into()),
                        ("C.right".into(), "C.append_:".into()),
                        ("Stack.direct".into(), "Stack.::".into()),
                        ("Stack.push".into(), "Stack.::".into()),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_field_initializer_functions_stay_in_their_block() {
        let src = r#"
            class C {
                def go(x: Int) = x
                val init = { def go(x: Int) = x; go(1) }
                def run() = this.go(1)
                def bare() = go(1)
            }
            class First {
                val init = { def go(x: Int) = 2; def use() = go(1); use() }
                def go(x: Int) = 3
                def run() = this.go(1)
            }
            trait Base { def go(x: Int) = 4 }
            class Child extends Base {
                val init =
                    def go(x: Int) = 5
                    def local() = go(1)
                    def member() = this.go(1)
                    local()
                def run() = this.go(1)
                def bare() = go(1)
            }
            class Absent {
                val init = { def go(x: Int) = 6; go(1) }
                def run() = this.go(1)
                def bare() = go(1)
            }
        "#;
        check_with_inventory(&[("Initializer.scala", src)], |inv, rows| {
            // The local and member can have identical names and signatures.
            let symbols = &inv.files[0].symbols;
            let mut got = Vec::new();
            for call in rows.iter().filter(|r| r.kind == "CALLS") {
                let from = symbols.iter().find(|s| s.id == call.from_id).unwrap();
                let to = symbols.iter().find(|s| s.id == call.to_id).unwrap();
                got.push((from.qualified_name.as_str(), to.source_start_byte));
            }
            got.sort_unstable();
            let at = |body| src.find(&format!("def go(x: Int) = {body}")).unwrap();
            assert_eq!(
                got,
                [
                    ("C.bare", at("x")),
                    ("C.run", at("x")),
                    ("Child.bare", at("4")),
                    ("Child.local", at("5")),
                    ("Child.member", at("4")),
                    ("Child.run", at("4")),
                    ("First.run", at("3")),
                    ("First.use", at("2")),
                ]
            );
        });
    }

    #[test]
    fn scala_initializer_imports_compete_only_inside_their_block() {
        // Initializers have no method symbol. Inspect dispatch before the
        // caller filter so a missing caller cannot mask a wrong selection.
        let src = r#"
            class Base { def go() = 0 }
            object Utils { def go() = 1; def helper() = 2 }
            class Field extends Base {
                val x = { import Utils.go; go() }
                val y = { import Utils._; go() }
                val indented =
                    import Utils.go
                    go()
                val z = { import Utils.helper; helper() }
                val direct = go()
            }
        "#;
        let mut inv = crate::inventory::fixture_files(&[("Fields.scala".into(), src.into())]);
        inv.full = true;
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        let id = |name: &str| symbols.iter().find(|s| s.name == name).unwrap().id.as_str();
        let mut index = super::Index::default();
        for s in symbols.iter().filter(|s| s.kind == "method") {
            index
                .methods
                .entry(&s.container_id)
                .or_default()
                .insert(&s.name, s);
        }
        let field = id("Field");
        let dispatch = super::Dispatch::new(
            &inv,
            &index,
            &super::Parents::default(),
            std::iter::once((field, Some(id("Base")))),
        );
        let selected = dispatch.calls[field]
            .iter()
            .map(|s| (s.at, s.method.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            selected,
            [
                (src.rfind("helper()").unwrap(), "helper"),
                (src.rfind("go()").unwrap(), "go"),
            ]
        );
    }

    #[test]
    fn scala_block_imports_and_inherited_members_are_ambiguous() {
        check(
            &[
                ("Base.scala", "class Base { def go(): Int = 0 }"),
                (
                    "Client.scala",
                    r#"
                    object Utils { def go(): Int = 1; def other(): Int = 2 }
                    object More { def go(): Int = 3 }
                    class C extends Base {
                        def run() = { import Utils.go; go() }
                        def plain() = go()
                        def selected() = { import Utils.go; this.go() }
                        def scoped() = { { import Utils.go; go() }; go() }
                        def early() = { go(); import Utils.go; 0 }
                        def aliased() = { import Utils.{other => go}; go() }
                        def wildcard() = { import Utils._; go() }
                        def renamed() = { import Utils.{go => other}; other() }
                        def hidden() = { import Utils.{go => _, _}; go() }
                        def ambiguous() = { import Utils.go; import More.go; go() }
                        def missing() = { import Unknown.go; go() }
                    }
                    class D extends Base { import Utils.go; def run() = go() }
                    class Plain {
                        def run() = { import Utils.go; go() }
                        def wildcard() = { import Utils._; go() }
                        def aliased() = { import Utils.{other => go}; go() }
                    }
                    class Private { private def go() = 0 }
                    class Child extends Private { def run() = { import Utils.go; go() } }
                "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.early", "Base.go"),
                        ("C.hidden", "Base.go"),
                        ("C.plain", "Base.go"),
                        ("C.renamed", "Utils.go"),
                        ("C.scoped", "Base.go"),
                        ("C.selected", "Base.go"),
                        ("Child.run", "Utils.go"),
                        ("D.run", "Base.go"),
                        ("Plain.aliased", "Utils.other"),
                        ("Plain.run", "Utils.go"),
                        ("Plain.wildcard", "Utils.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_bare_helpers_require_a_visible_import_or_enclosing_method() {
        check(
            &[
                (
                    "Helpers.scala",
                    "package lib\nobject More { def helper(n: Int) = n }",
                ),
                (
                    "App.scala",
                    r#"
                    package app
                    object Utils { def helper(n: Int) = n }
                    object Main extends App { import Utils._; def run() = helper(1) }
                    object Named extends App { import Utils.helper; def run() = helper(2) }
                    object Local extends App {
                        def run() = { import _root_.lib.More.helper; helper(3) }
                        def outside() = helper(3)
                    }
                    object Aliased extends App { import lib.More.{helper => other}; def run() = other(4) }
                    object Hidden extends App { import Utils.{helper => _, _}; def run() = helper(1) }
                    object Later extends App { def run() = helper(1); import Utils._ }
                    object Ambiguous extends App { import Utils._; import lib.More._; def run() = helper(1) }
                    object Outer {
                        def helper(n: Int) = n
                        class Inner extends Missing { def run() = helper(5) }
                    }
                    object Normal { import Utils._; def run() = helper(6) }
                    class Trap { def helper(n: Int) = n }
                "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Aliased.run", "More.helper"),
                        ("Inner.run", "Outer.helper"),
                        ("Local.run", "More.helper"),
                        ("Main.run", "Utils.helper"),
                        ("Named.run", "Utils.helper"),
                        ("Normal.run", "Utils.helper"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_sibling_local_functions_do_not_hide_imports() {
        let utils = "object Utils { def helper(n: Int): Int = n }";
        let named = "import Utils.helper";
        let wildcard = "import Utils._";
        let renamed = "import Utils.{helper => importedHelper}";
        for (template, block, call, local) in [
            (named, "", "helper", "helper"),
            ("", named, "helper", "helper"),
            (wildcard, "", "helper", "helper"),
            ("", wildcard, "helper", "helper"),
            ("", "", "Utils.helper", "helper"),
            ("", renamed, "importedHelper", "helper"),
            (renamed, "", "importedHelper", "helper"),
            ("", named, "helper", "inner"),
        ] {
            let other =
                format!("def other(): Int = {{ def {local}(n: Int): Int = n + 1; {local}(2) }}");
            let target = format!("Main.{local}");
            let run = format!("def run(): Int = {{ {block}\n{call}(1) }}");
            for (first, second) in [(&run, &other), (&other, &run)] {
                for parent in ["", " extends App"] {
                    let main = format!("object Main{parent} {{ {template}\n{first}\n{second}\n}}");
                    let both = format!("{utils}\n{main}");
                    for files in [
                        &[("Main.scala", both.as_str())][..],
                        &[("Main.scala", main.as_str()), ("Utils.scala", utils)][..],
                    ] {
                        check(files, |rows| {
                            // Qualified calls can carry more than one piece of
                            // evidence for the same caller and target.
                            let mut calls = call_pairs(rows, |_| true);
                            calls.dedup();
                            if files.len() == 2 && call != "Utils.helper" {
                                for edge in rows
                                    .iter()
                                    .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(".run"))
                                {
                                    assert_eq!(edge.resolution, "import_resolved", "{files:?}");
                                }
                            }
                            assert_eq!(
                                calls,
                                [
                                    ("Main.other", target.as_str()),
                                    ("Main.run", "Utils.helper")
                                ],
                                "{files:?}"
                            );
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn scala_companion_private_imports_obey_the_callers_scope() {
        // A wildcard with one visible helper selects it. With two it must
        // not pick either, regardless of import order.
        for (modifier, companion, other) in [
            ("private", true, false),
            ("private[this]", false, false),
            ("private /* scoped */ [this]", false, false),
            ("private[Hidden]", true, false),
            ("private[p]", true, true),
            ("", true, true),
        ] {
            for imports in [
                "import Hidden._; import Utils._",
                "import Utils._; import Hidden._",
            ] {
                for (template, block) in [(imports, ""), ("", imports)] {
                    let methods = format!(
                        r#"{template}
                        def run() = {{ {block}
                            helper(1) }}
                        def named() = {{ import Hidden.{{helper => h}}; h(1) }}"#
                    );
                    let src = format!(
                        r#"package p
                        object Utils {{ def helper(n: Int): Int = n }}
                        object Hidden {{ {modifier} def helper(n: Int): Int = n + 1 }}
                        class Hidden {{ {methods} }}
                        class Other {{ {methods} }}"#
                    );
                    check(&[("Test.scala", &src)], |rows| {
                        let expected = [
                            if companion {
                                ("Hidden.named", "Hidden.helper")
                            } else {
                                ("Hidden.run", "Utils.helper")
                            },
                            if other {
                                ("Other.named", "Hidden.helper")
                            } else {
                                ("Other.run", "Utils.helper")
                            },
                        ];
                        assert_eq!(call_pairs(rows, |_| true), expected, "{src}");
                    });
                }
            }
        }
    }

    #[test]
    fn scala_companion_private_imports_follow_enclosing_templates() {
        check(
            &[(
                "Overload.scala",
                r#"
                object Utils { def helper(n: Int) = n }
                object Hidden { private def helper(+ : Int) = 0 }
                class Hidden {
                    import Utils._
                    import Hidden._
                    def run() = helper(1)
                }
                "#,
            )],
            |rows| assert!(call_pairs(rows, |_| true).is_empty()),
        );
        check(
            &[(
                "Test.scala",
                r#"
                object Utils { def helper(n: Int): Int = n }
                object Hidden {
                    private def helper(n: Int): Int = n
                    class Inside { import Hidden._; import Utils._; def run() = helper(1) }
                }
                class Hidden {
                    class Nested {
                        import Hidden._
                        import Utils._
                        def run() = helper(1)
                        def direct() = { import Hidden.{helper => h}; h(2) }
                    }
                }
                object Other {
                    class Hidden { import _root_.Hidden._; import Utils._; def unrelated() = helper(3) }
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Hidden.unrelated", "Utils.helper"),
                        ("Nested.direct", "Hidden.helper")
                    ]
                )
            },
        );
    }

    #[test]
    fn scala_companion_private_access_requires_the_same_scope_and_file() {
        // Both declarations have the path Outer.Hidden, but their enclosing
        // templates are distinct.
        check(
            &[(
                "Scopes.scala",
                r#"
                object Outer { object Hidden { private def helper(n: Int) = n } }
                class Outer {
                    class Hidden { import _root_.Outer.Hidden._; def run() = helper(1) }
                }
                "#,
            )],
            |rows| assert!(call_pairs(rows, |_| true).is_empty()),
        );
        check(
            &[
                (
                    "Defs.scala",
                    "object Hidden { private def helper(n: Int) = n }",
                ),
                (
                    "Client.scala",
                    "class Hidden { import Hidden._; def run() = helper(1) }",
                ),
            ],
            |rows| assert!(call_pairs(rows, |_| true).is_empty()),
        );
    }

    #[test]
    fn scala_wildcard_imports_only_compete_for_accessible_methods() {
        let utils = "object Utils { def helper(n: Int): Int = n }";
        let other = "def other(): Int = { def helper(n: Int): Int = n + 1; helper(2) }";
        for (candidate, visible) in [
            ("private def helper(+ : Int): Int = 0", false),
            ("private def helper(n: Int): Int = 0", false),
            ("def helper(+ : Int): Int = 0", true),
            ("def helper(n: Int): Int = 0", true),
        ] {
            let defs = format!("{utils}\nobject Hidden {{ {candidate} }}");
            for imports in [
                "import Utils._; import Hidden._",
                "import Hidden._; import Utils._",
            ] {
                for (template, block) in [(imports, ""), ("", imports)] {
                    for sibling in ["", other] {
                        let main = format!(
                            "object Main {{ {template}\ndef run(): Int = {{ {block}\nhelper(1) }}\n{sibling}\n}}"
                        );
                        let together = format!("{defs}\n{main}");
                        for files in [
                            &[("Main.scala", together.as_str())][..],
                            &[("Main.scala", main.as_str()), ("Defs.scala", defs.as_str())][..],
                        ] {
                            check(files, |rows| {
                                let mut expected = Vec::new();
                                if !sibling.is_empty() {
                                    expected.push(("Main.other", "Main.helper"));
                                }
                                if !visible {
                                    expected.push(("Main.run", "Utils.helper"));
                                }
                                assert_eq!(call_pairs(rows, |_| true), expected, "{files:?}");
                                for edge in rows
                                    .iter()
                                    .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(".run"))
                                {
                                    if files.len() == 2 {
                                        assert_eq!(edge.resolution, "import_resolved", "{files:?}");
                                    }
                                }
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn scala_wildcard_private_matches_do_not_leak_to_name_fallback() {
        check(
            &[(
                "Outer.scala",
                r#"
                object Hidden { private def helper(+ : Int) = 0 }
                object Utils { def helper(n: Int) = n }
                object Outer {
                    import Utils._
                    object Inner { import Hidden._; def run() = helper(1) }
                }
                class Base { def helper(n: Int) = n }
                class Child extends Base {
                    def run() = { import Hidden._; helper(1) }
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [("Child.run", "Base.helper"), ("Inner.run", "Utils.helper")]
                )
            },
        );
        check(
            &[(
                "Only.scala",
                r#"
                object Hidden { private def helper(+ : Int): Int = 0 }
                object Only {
                    def wildcard() = { import Hidden._; helper(1) }
                    def named() = { import Hidden.helper; helper(1) }
                    def alias() = { import Hidden.{helper => h}; h(1) }
                }
                "#,
            )],
            |rows| assert!(call_pairs(rows, |_| true).is_empty()),
        );
        check(
            &[(
                "Nested.scala",
                r#"
                object Hidden { def helper(n: Int) = 2 }
                object Main {
                    object Hidden { private def helper(+ : Int) = 3 }
                    import Hidden._
                    def run() = helper(1)
                }
                "#,
            )],
            |rows| assert!(call_pairs(rows, |_| true).is_empty()),
        );
    }

    #[test]
    fn scala_inaccessible_overloads_do_not_hide_inherited_calls() {
        check(
            &[(
                "Mixins.scala",
                r#"
                trait Root { def go(n: Int) = n }
                trait Hidden { private def go(+ : Int) = 0 }
                class Child extends Root with Hidden {
                    def run() = this.go(1)
                    def bare() = go(1)
                }
                trait Visible { def go(+ : Int) = 1 }
                class Uncertain extends Root with Visible {
                    def run() = this.go(1)
                    def bare() = go(1)
                }
                class Same {
                    private def go(+ : Int) = 0
                    def go(n: Any) = 1
                    def run() = this.go(1)
                    def bare() = go(1)
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [("Child.bare", "Root.go"), ("Child.run", "Root.go")]
                );
            },
        );
    }

    #[test]
    fn scala_inaccessible_overloads_do_not_compete_with_imports() {
        check_with_inventory(
            &[
                (
                    "Utils.scala",
                    r#"
                    object Utils {
                        private def helper(+ : Int): Int = 1
                        def helper(n: Any): Int = 2
                        def inside() = helper(1)
                    }
                    trait Hidden { private def helper(+ : Int) = 0 }
                    "#,
                ),
                (
                    "Client.scala",
                    r#"
                    class Block extends Hidden {
                        def run() = { import Utils.helper; helper(1) }
                    }
                    class Template extends Hidden {
                        import Utils._
                        def run() = helper(1)
                    }
                    "#,
                ),
            ],
            |inv, rows| {
                let public = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.signature == "def helper(n: Any): Int =")
                    .unwrap();
                let mut callers = Vec::new();
                for edge in rows.iter().filter(|r| r.kind == "CALLS") {
                    assert_eq!(edge.to_id, public.id);
                    assert_eq!(edge.resolution, "import_resolved");
                    callers.push(edge.from_id.rsplit(':').next().unwrap());
                }
                callers.sort_unstable();
                assert_eq!(callers, ["Block.run", "Template.run"]);
            },
        );
    }

    #[test]
    fn scala_mixed_import_overloads_require_a_known_winner() {
        // Both overloads have the same qualified name. Check the actual
        // signature and keep duplicate edges visible.
        fn verify(files: &[(&str, &str)], supported: bool) {
            check_with_inventory(files, |inv, rows| {
                let symbol = |id: &str| {
                    inv.files
                        .iter()
                        .flat_map(|f| &f.symbols)
                        .find(|s| s.id == id)
                        .unwrap()
                };
                let mut got = Vec::new();
                for edge in rows.iter().filter(|r| r.kind == "CALLS") {
                    let from = symbol(&edge.from_id);
                    let to = symbol(&edge.to_id);
                    if files.len() == 2 && from.qualified_name == "Main.run" {
                        assert_eq!(edge.resolution, "import_resolved", "{files:?}");
                    }
                    got.push((
                        from.qualified_name.as_str(),
                        to.qualified_name.as_str(),
                        to.signature.as_str(),
                    ));
                }
                got.sort_unstable();
                let mut want = vec![("Main.other", "Main.helper", "def helper(n: Int): Int =")];
                if supported {
                    want.push(("Main.run", "Utils.helper", "def helper(n : Int): Int ="));
                }
                assert_eq!(got, want, "{files:?}");
            });
        }

        let broad = "def helper(n: Any): Int = 2";
        for param in ["+", "n"] {
            let specific = format!("def helper({param} : Int): Int = 1");
            for (first, second) in [(specific.as_str(), broad), (broad, specific.as_str())] {
                let utils = format!("object Utils {{ {first}; {second} }}");
                for import in ["import Utils.helper", "import Utils._"] {
                    for (template, block) in [(import, ""), ("", import)] {
                        let main = format!(
                            r#"object Main {{
                            {template}
                            def run(): Int = {{ {block}
                                helper(1) }}
                            def other(): Int = {{ def helper(n: Int): Int = n + 1; helper(2) }}
                        }}"#
                        );
                        verify(&[("Main.scala", &format!("{utils}\n{main}"))], param == "n");
                        verify(
                            &[("Main.scala", &main), ("Utils.scala", &utils)],
                            param == "n",
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn scala_unsupported_template_signatures_still_block_imports() {
        // A symbolic parameter name parses, but cannot be used as a
        // named argument by the signature matcher.
        check(
            &[(
                "Scope.scala",
                r#"
                object Utils { def helper(n: Int): Int = n }
                object Block {
                    def helper(+ : Int) = 1
                    def run() = { import Utils.helper; helper(1) }
                }
                object Template {
                    import Utils._
                    def helper(+ : Int) = 1
                    def run() = helper(1)
                }
                object Plain { def run() = { import Utils.helper; helper(1) } }
                "#,
            )],
            |rows| assert_eq!(call_pairs(rows, |_| true), [("Plain.run", "Utils.helper")]),
        );
    }

    #[test]
    fn scala_sibling_locals_cannot_resolve_uncertain_imports() {
        check(
            &[(
                "Main.scala",
                r#"
                object Utils { def helper(n: Int): Int = n }
                object More { def helper(n: Int): Int = n }
                object Main {
                    def ambiguous() = { import Utils._; import More._; helper(1) }
                    def missing() = { import Missing.helper; helper(1) }
                    def hidden() = { import Utils.{helper => _, _}; helper(1) }
                    def other() = { import Utils.helper; def helper(n: Int) = n + 1; helper(2) }
                }
                "#,
            )],
            |rows| assert_eq!(call_pairs(rows, |_| true), [("Main.other", "Main.helper")]),
        );
    }

    #[test]
    fn scala_import_clauses_keep_separate_paths_and_scopes() {
        check(
            &[(
                "Imports.scala",
                r#"
                object Utils { def helper(n: Int) = n }
                object More { def other(n: Int) = n }
                object Combo extends App {
                    import Utils.helper, More.other
                    def run() = helper(1) + other(2)
                }
                object Renamed extends App {
                    def run() = { import Utils.{helper as h}, More._; h(1) + other(2) }
                    def outside() = other(2)
                }
                object Trap { def helper(n: Int) = n; def other(n: Int) = n }
            "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Combo.run", "More.other"),
                        ("Combo.run", "Utils.helper"),
                        ("Renamed.run", "More.other"),
                        ("Renamed.run", "Utils.helper"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_early_initializers_and_partial_parents_keep_known_bases() {
        check(
            &[
                ("Base.scala", "trait Base { def go() = 1 }\ntrait Last extends Base { override def go() = 2 }"),
                ("Derived.scala", r#"
                    class Early extends { val x = 1 } with Base { def run() = this.go() }
                    class Rich extends { val x = 1 } with Base with Last { def run() = this.go() }
                    class Opaque extends Base with Outer#Unknown { def run() = this.go(); def bare() = go() }
                    class Visible extends Base with Outer#Unknown with Last { def run() = this.go() }
                "#),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [("Early.run", "Base.go"), ("Rich.run", "Last.go"), ("Visible.run", "Last.go")]
                );
                let mut parents: Vec<_> = rows.iter()
                    .filter(|r| r.kind == "IMPLEMENTS" && r.from_id.contains("Derived.scala:"))
                    .map(|r| (r.from_id.rsplit(':').next().unwrap(), r.to_id.rsplit(':').next().unwrap()))
                    .collect();
                parents.sort_unstable();
                assert_eq!(parents, [
                    ("Early", "Base"), ("Opaque", "Base"),
                    ("Rich", "Base"), ("Rich", "Last"),
                    ("Visible", "Base"), ("Visible", "Last"),
                ]);
            },
        );
    }

    #[test]
    fn cached_scala_facts_preserve_parent_and_child_links() {
        for path in ["transient/Parent.scala", "persistent/Parent.scala"] {
            let mut inv = crate::inventory::fixture_files(&[
                (
                    "Root.scala".into(),
                    "package lib\ntrait Root { def base() = 0 }".into(),
                ),
                (
                    path.into(),
                    "package mid\nimport lib.Root\ntrait Parent extends Root { def go() = 1 }"
                        .into(),
                ),
                (
                    "Child.scala".into(),
                    r#"package app
                       class Child extends mid.Parent {
                         def run() = this.go()
                         def inherited() = this.base()
                       }"#
                    .into(),
                ),
            ]);
            inv.full = true;
            crate::populate_with_options(&mut inv, 1, false);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let parent = inv.files.iter_mut().find(|f| f.path == path).unwrap();
            // Exercise the provider's serialized file facts, including imports.
            let ids: Vec<_> = parent.symbols.iter().map(|s| s.id.clone()).collect();
            assert_eq!(ids.len(), 2);
            crate::provider::round_trip(parent);
            crate::populate_with_options(&mut inv, 2, false);
            let parent = inv.files.iter().find(|f| f.path == path).unwrap();
            assert!(parent.cached && parent.symbols.iter().map(|s| &s.id).eq(&ids));
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut rows = Vec::new();
            crate::edges::resolve(&inv, &mut |r| rows.push(r));
            assert_eq!(
                call_pairs(&rows, |_| true),
                [("Child.inherited", "Root.base"), ("Child.run", "Parent.go")]
            );
            for (kind, owner, target) in [
                ("EXTENDS", "Parent", "Root"),
                ("IMPLEMENTS", "Child", "Parent"),
            ] {
                assert!(
                    rows.iter().any(|r| r.kind == kind
                        && r.from_id.ends_with(&format!(":{owner}"))
                        && r.to_id.ends_with(&format!(":trait:{target}"))),
                    "{owner} -> {target}"
                );
            }
        }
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
    fn scala_missing_mixins_preserve_defaults_on_visible_overrides() {
        check(
            &[(
                "Defaults.scala",
                r#"
                trait Root { def go(x: Int = 0): Int = x }
                class C extends Root with Serializable {
                  override def go(x: Int) = x
                  def omitted() = this.go()
                  def bare() = go()
                  def explicit() = this.go(1)
                }
                class Hidden extends Root with Serializable {
                  def blocked() = this.go()
                  def implicitCall() = go(1)
                }
                class Overload extends Root with Serializable {
                  def go(text: String) = text
                  def wrong() = this.go()
                  def right() = this.go("text")
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.bare", "C.go"),
                        ("C.explicit", "C.go"),
                        ("C.omitted", "C.go"),
                        ("Overload.right", "Overload.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_hidden_defaults_follow_specialized_ancestor_paths() {
        dispatch(
            &[(
                "Chain.scala",
                r#"
            trait Root[A] { def go(n: A = ???, label: String): Int }
            trait Via[B] extends Root[B]
            trait Child extends Via[Int] { override def go(value: scala.Int, tag: String) = value }
            class C extends Via[Int] with Missing with Child { def run() = this.go(tag = "left") }
            class Indirect extends Via[Int] with Missing {
              override def go(value: Int, tag: String) = value
              def run() = this.go(tag = "here")
            }
            class Leaf extends Indirect { override def run() = this.go(tag = "leaf") }
            class Wrong extends Via[String] with Missing {
              def go(value: Int, tag: String) = value
              def run() = this.go(tag = "wrong")
            }
            trait Unrelated { def go(value: Int, tag: String) = value }
            class Sibling extends Via[Int] with Missing with Unrelated { def run() = this.go(tag = "other") }
        "#,
            )],
            &[
                (":C.run", "Child.go"),
                ("Indirect.run", "Indirect.go"),
                ("Leaf.run", "Indirect.go"),
            ],
        );
    }

    #[test]
    fn scala_hidden_defaults_require_an_unambiguous_matching_override() {
        check_overloads(
            r#"
            trait Numbers { def go(n: Int = 1): Int = n }
            trait Words { def go(text: String = "ok"): Int = 2 }
            class Conflict extends Numbers with Words with Missing {
              override def go(n: Int) = n
              override def go(text: String) = 1
              def omitted() = this.go()
              def number() = this.go(1)
              def text() = this.go("ok")
            }
            trait Hidden { private def go(n: Int = 1) = n }
            class Private extends Hidden with Missing {
              def go(n: Int) = n
              def omitted() = this.go()
            }
            trait Opaque { def go(n: Unresolved = ???): Int }
            class Uncertain extends Opaque with Missing {
              def go(n: Unresolved) = 0
              def omitted() = this.go()
            }
            class Only extends Numbers with Missing {
              override def go(value: Int) = value
              def go(text: String) = 0
              def omitted() = this.go()
            }
            class Exact extends Numbers with Missing {
              override def go(x: Int) = x
              def go() = 1
              def chosen() = this.go()
            }
        "#,
            &[
                ("Conflict.number", "override def go(n: Int) ="),
                ("Conflict.text", "override def go(text: String) ="),
                ("Only.omitted", "override def go(value: Int) ="),
                ("Exact.chosen", "def go() ="),
            ],
        );
    }

    // Overloads share a qualified name. Compare each call with the ID of
    // the parsed declaration, including when the declarations are reversed.
    fn check_overloads(src: &str, want: &[(&str, &str)]) {
        check_with_inventory(&[("Calls.scala", src)], |inv, rows| {
            let calls: Vec<_> = rows.iter().filter(|r| r.kind == "CALLS").collect();
            assert_eq!(calls.len(), want.len(), "{calls:?}");
            let symbols = &inv.files[0].symbols;
            for &(caller, signature) in want {
                let from = symbols.iter().find(|s| s.qualified_name == caller).unwrap();
                let to = symbols.iter().find(|s| s.signature == signature).unwrap();
                assert!(
                    calls.iter().any(|r| r.from_id == from.id
                        && r.to_id == to.id
                        && r.resolution == "type_inferred"),
                    "missing {caller} -> {signature}: {calls:?}"
                );
            }
        });
    }

    #[test]
    fn scala_value_discard_requires_the_builtin_unit() {
        check(
            &[(
                "Unit.scala",
                r#"
                class C {
                    def go(x: Unit) = 0
                    def run() = this.go(1)
                    def bare() = go("s")
                    def named() = this.go(x = true)
                    def empty() = this.go()
                    def extra() = this.go(1, 2)
                }
                trait Root[A] { def put(x: A) = 0 }
                trait Left extends Root[Unit] { override def put(x: Unit) = 1 }
                trait Right extends Root[Unit] { override def put(x: scala.Unit) = 2 }
                class Both extends Left with Right { def run() = this.put(1) }
                class Reverse extends Right with Left { def run() = this.put(1) }
                class Generic extends Root[Unit] { def run() = this.put(1) }
                class Shadow {
                    class Unit
                    def go(x: Unit) = 0
                    def run() = this.go(1)
                    def real(x: _root_.scala.Unit) = 0
                    def good() = this.real(1)
                }
                class Returned { def go: Unit => Int = u => 0; def run() = this.go(1) }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Both.run", "Right.put"),
                        ("C.bare", "C.go"),
                        ("C.named", "C.go"),
                        ("C.run", "C.go"),
                        ("Generic.run", "Root.put"),
                        ("Returned.run", "Returned.go"),
                        ("Reverse.run", "Left.put"),
                        ("Shadow.good", "Shadow.real"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_ordinary_conversions_precede_discard() {
        let discard = "def go(x: Unit) =";
        for ty in ["Int", "Long", "Any"] {
            let direct = format!("def go(x: {ty}) =");
            for (a, b) in [(discard, direct.as_str()), (direct.as_str(), discard)] {
                let src = format!("class C {{ {a} 0; {b} 1; def run() = this.go(1) }}");
                check_overloads(&src, &[("C.run", &direct)]);
            }
        }
        check_overloads(
            r#"
            class C {
                def go(x: String) = 1
                def go(x: Unit) = 0
                def run() = this.go(1)
            }
            class Unclear {
                def go(x: Missing) = 1
                def go(x: Unit) = 0
                def run() = this.go(1)
            }
            "#,
            &[("C.run", discard)],
        );
    }

    #[test]
    fn scala_opaque_tuple_alternatives_block_adaptation_only() {
        let wide = "def go(p: (Long, Long)) =";
        let direct = "def go(x: Int, y: Int) =";
        for ty in [
            "Tuple2[Int, Int]",
            "scala.Tuple2[Int, Int]",
            "Pair",
            "Missing",
        ] {
            let other = format!("def go(p: {ty}) =");
            for (a, b) in [(wide, other.as_str()), (other.as_str(), wide)] {
                let src = format!(
                    "type Pair = (Int, Int)\nclass C {{ {a} 1; {b} 2; def run() = this.go(1, 2) }}"
                );
                check_overloads(&src, &[]);
            }
            let src =
                format!("class C {{ {other} 1; {wide} 2; {direct} 3; def run() = this.go(1, 2) }}");
            check_overloads(&src, &[("C.run", direct)]);
        }
        check_overloads(
            r#"
            trait Root { def go(p: (Long, Long)) = p }
            class Child extends Root {
                def go(p: Tuple2[Int, Int]) = p
                def run() = this.go(1, 2)
            }
            class Known extends Root {
                class Other
                def go(p: Other) = p
                def run() = this.go(1, 2)
            }
            class Local {
                type Pair = (Int, Int)
                def go(p: Pair) = p
                def run() = this.go(1, 2)
            }
            "#,
            &[("Known.run", wide), ("Local.run", "def go(p: Pair) =")],
        );
    }

    #[test]
    fn scala_auto_tuples_only_matching_positional_arguments() {
        check(
            &[(
                "Tuples.scala",
                r#"
                class C {
                    def go(p: (Int, Int)) = p._1
                    def run() = this.go(1, 2)
                    def bare() = go(1, 2)
                    def grouped() = this.go((1, 2))
                    def wrong() = this.go(1, "two")
                    def excess() = this.go(1, 2, 3)
                    def named() = this.go(p = 1, n = 2)
                }
                class Single { def go(p: Int) = p; def run() = this.go(1, 2) }
                class Fn { def go(p: (Int, Int) => Int) = 0; def run() = this.go(1, 2) }
                trait Root[A] { def go(p: (A, String)) = p._1 }
                trait Left extends Root[Int] { override def go(p: (Int, String)) = 1 }
                trait Right extends Root[Int] { override def go(p: (Int, String)) = 2 }
                class Both extends Left with Right { def run() = this.go(1, "x") }
                class Reverse extends Right with Left { def run() = this.go(1, "x") }
                class Inherited extends Root[Int] {
                    def run() = this.go(1, "x")
                    def wrong() = this.go("x", 1)
                }
                class Hidden extends Root[Int] with Missing { def run() = this.go(1, "x") }
                class Nested {
                    def go(p: ((Int, Int), String)) = p._2
                    def run() = this.go((1, 2), "s")
                    def wrong() = this.go(1, 2, "s")
                }
                trait Generic[T] { def go(p: T) = p }
                class Child extends Generic[(Int, Int)] { def run() = this.go(1, 2) }
                class Explicit {
                    def go[T](p: (T, Int)) = p
                    def run() = this.go[String]("s", 1)
                    def wrong() = this.go[String](1, 1)
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Both.run", "Right.go"),
                        ("C.bare", "C.go"),
                        ("C.grouped", "C.go"),
                        ("C.run", "C.go"),
                        ("Child.run", "Generic.go"),
                        ("Explicit.run", "Explicit.go"),
                        ("Inherited.run", "Root.go"),
                        ("Nested.run", "Nested.go"),
                        ("Reverse.run", "Left.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_direct_overloads_precede_auto_tupling() {
        let tuple = "def go(p: (Int, Int)) =";
        for (direct, want) in [
            ("def go(x: Long, y: Long) =", "def go(x: Long, y: Long) ="),
            ("def go(xs: Int*) =", "def go(xs: Int*) ="),
            ("def go(x: String, y: Int) =", tuple),
        ] {
            for (a, b) in [(tuple, direct), (direct, tuple)] {
                let src = format!("class C {{ {a} 1; {b} 2; def run() = this.go(1, 2) }}");
                check_overloads(&src, &[("C.run", want)]);
            }
        }
        check_overloads(
            r#"
            class Tied {
                def go(x: Long, y: Long) = x
                def go(x: Double, y: Double) = y
                def go(p: (Int, Int)) = p._1
                def run() = this.go(1, 2)
            }
            "#,
            &[],
        );
    }

    #[test]
    fn scala_parameterless_method_applies_its_returned_function() {
        check(
            &[(
                "Returned.scala",
                r#"
                class C {
                    def go: Int => Int = x => x
                    def run() = this.go(1)
                    def qualified() = C.this.go(1)
                    def bare() = go(1)
                    def infix() = this go 1
                    def wrong() = this.go("bad")
                    def missing() = this.go()
                    def excess() = this.go(1, 2)
                    def argument(n: Int) = this.go(n)
                    def named() = this.go(n = 1)
                }
                class Empty {
                    def go(): Int => Int = x => x
                    def nested() = this.go()(1)
                    def excess() = this.go(1)
                }
                class Multi {
                    def go: (Int, String) => Int = (n, s) => n
                    def run() = this.go(1, "s")
                    def short() = this.go(1)
                    def wrong() = this.go(1, 2)
                }
                class Zero { def go: () => Int = () => 1; def run() = this.go() }
                class Typed { def go = (x: Int) => x; def run() = this.go(1) }
                class Block { def go = { (x: Int) => x }; def run() = this.go(1) }
                class Grouped { def go: (Int => Int) = x => x; def run() = this.go(1) }
                class Opaque { def go: Any = (x: Int) => x; def run() = this.go(1) }
                class Tuple { def go: (Int => Int, Int) = (x => x, 1); def run() = this.go(1) }
                class Ordinary { def go: Int = 1; def run() = this.go(1) }
                class Unknown { def go = opaque; def run() = this.go(1) }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Block.run", "Block.go"),
                        ("C.argument", "C.go"),
                        ("C.bare", "C.go"),
                        ("C.infix", "C.go"),
                        ("C.qualified", "C.go"),
                        ("C.run", "C.go"),
                        ("Empty.nested", "Empty.go"),
                        ("Grouped.run", "Grouped.go"),
                        ("Multi.run", "Multi.go"),
                        ("Typed.run", "Typed.go"),
                        ("Zero.run", "Zero.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_direct_overloads_precede_returned_functions() {
        let result = "def go: Int => Int =";
        for direct in [
            "def go(n: Int) =",
            "def go(n: Long) =",
            "def go(n: String) =",
        ] {
            for (first, second) in [(result, direct), (direct, result)] {
                let body = |sig| if sig == result { "x => x" } else { "1" };
                let src = format!(
                    "class C {{
                        {first} {}
                        {second} {}
                        def run() = this.go(1)
                    }}",
                    body(first),
                    body(second)
                );
                let want = if direct == "def go(n: String) =" {
                    result
                } else {
                    direct
                };
                check_overloads(&src, &[("C.run", want)]);
            }
        }
        check_overloads(
            r#"
            class Tied {
                def go: Int => Int = x => x
                def go(n: Long) = 1
                def go(n: Double) = 2
                def run() = this.go(1)
            }
            class Duplicate {
                def go: Int => Int = x => x
                def go: Int => Int = x => x
                def run() = this.go(1)
            }
            "#,
            &[],
        );
    }

    #[test]
    fn scala_overrides_share_the_inherited_empty_clause() {
        check(
            &[(
                "Override.scala",
                r#"
                trait Root { def go(): Int }
                class C extends Root {
                    override def go: Int = 1
                    def run() = this.go()
                    def bare() = go()
                    def excess() = this.go(1)
                }
                class Inferred extends Root { override def go = 1; def run() = this.go() }
                trait Left extends Root { override def go = 1 }
                trait Right extends Root { override def go = 2 }
                class Both extends Left with Right { def run() = this.go() }
                class Swapped extends Right with Left { def run() = this.go() }
                trait Concrete { def go(): Int = 0 }
                class Child extends Concrete { override def go: Int = 1; def run() = this.go() }
                trait Base { def go: Int }
                class Reverse extends Base { override def go(): Int = 1; def run() = this.go() }
                class Plain { def go: Int = 1; def run() = this.go() }
                class Unknown extends Concrete with Missing { def run() = this.go() }
                trait Callable { def go(): Int => Int }
                class FunctionChild extends Callable {
                    override def go: Int => Int = x => x
                    def direct() = this.go()
                    def returned() = this.go(1)
                    def wrong() = this.go("bad")
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Both.run", "Right.go"),
                        ("C.bare", "C.go"),
                        ("C.run", "C.go"),
                        ("Child.run", "Child.go"),
                        ("FunctionChild.direct", "FunctionChild.go"),
                        ("FunctionChild.returned", "FunctionChild.go"),
                        ("Inferred.run", "Inferred.go"),
                        ("Reverse.run", "Reverse.go"),
                        ("Swapped.run", "Left.go"),
                    ]
                );
            },
        );
        check_overloads(
            r#"
            trait Root { def go(): Int }
            class Overloaded extends Root {
                override def go = 1
                def go(n: Int = 2) = n
                def run() = this.go()
                def arg() = this.go(3)
            }
            "#,
            &[
                ("Overloaded.run", "override def go ="),
                ("Overloaded.arg", "def go(n: Int = 2) ="),
            ],
        );
    }

    #[test]
    fn scala_returned_functions_follow_visible_overrides() {
        dispatch(
            &[(
                "Inherited.scala",
                r#"
                trait Root { def go: Int => Int = x => x }
                trait Left extends Root { override def go: Int => Int = x => 0 }
                trait Right extends Root { override def go: Int => Int = x => 1 }
                class Both extends Root with Left with Right { def run() = this.go(1) }
                class Reverse extends Root with Right with Left { def run() = this.go(1) }
                class Hidden extends Root with Missing { def run() = this.go(1) }
                class Known extends Root with Missing with Right { def run() = this.go(1) }
                class Child extends Root { def go(n: Int) = n; def run() = this.go(1) }
                class Overload extends Root { def go(s: String) = s; def run() = this.go(1) }
                trait Direct { def go(n: Int) = n }
                class Derived extends Direct { def go: Int => Int = x => x; def run() = this.go(1) }
                class Opaque extends Root { override def go = unknown; def run() = this.go(1) }
                class Shadow extends Root { def run(go: Int => Int) = go(1) }
                trait Parent[T] { def go: T => T }
                class Applied extends Parent[Int] { def run() = this.go(1) }
                class Wrong extends Parent[Int] { def run() = this.go("s") }
                "#,
            )],
            &[
                ("Both.run", "Right.go"),
                ("Reverse.run", "Left.go"),
                ("Known.run", "Right.go"),
                ("Child.run", "Child.go"),
                ("Overload.run", "Root.go"),
                ("Derived.run", "Direct.go"),
                ("Applied.run", "Parent.go"),
            ],
        );
    }

    #[test]
    fn scala_explicit_type_arguments_filter_overloads_in_either_order() {
        let generic = "def go[A](x: Any) =";
        let plain = "def go(x: Int) =";
        for (first, second) in [(generic, plain), (plain, generic)] {
            let src = format!(
                "class C {{
                    {first} 0
                    {second} 1
                    def run() = this.go[String](1)
                    def bare() = go[String](1)
                    def nested() = this.go[Map[Int, String]](1)
                    def named() = go[ /* type */ String](x = 1)
                    def wrongCount() = this.go[Int, String](1)
                    def normal() = this.go(1)
                }}"
            );
            check_overloads(
                &src,
                &[
                    ("C.run", generic),
                    ("C.bare", generic),
                    ("C.nested", generic),
                    ("C.named", generic),
                    ("C.normal", plain),
                ],
            );
        }
    }

    #[test]
    fn scala_explicit_method_types_bind_by_position() {
        check_overloads(
            r#"
            class Base {
                def take[A](x: A) = 0
                def take[A, B](x: A, y: B) = 1
            }
            class C extends Base {
                def take(x: Boolean) = 2
                def single() = this.take[String]("hello")
                def pair() = take[Int, String](1, "hello")
                def swapped() = this.take[Int, String]("hello", 1)
                def wrongType() = this.take[Boolean](1)
                def wrongCount() = this.take[Int, String](1)
            }
            class Plain {
                def plain(x: Int) = 0
                def bad() = this.plain[String](1)
                def badBare() = plain[String](1)
                def good() = this.plain(1)
            }
        "#,
            &[
                ("C.single", "def take[A](x: A) ="),
                ("C.pair", "def take[A, B](x: A, y: B) ="),
                ("Plain.good", "def plain(x: Int) ="),
            ],
        );
    }

    #[test]
    fn scala_repeated_exact_match_cannot_displace_a_viable_fixed_one() {
        let fixed = "def go(x: Any) =";
        let repeated = "def go(xs: Int*) =";
        for (first, second) in [(fixed, repeated), (repeated, fixed)] {
            let src = format!(
                "class Exact {{
                    {first} 0
                    {second} 1
                    def run() = this.go(1)
                    def bare() = go(1)
                    def text() = this.go(\"s\")
                    def zero() = this.go()
                    def pair() = this.go(1, 2)
                }}"
            );
            // Arity and widening disagree for run and bare. Neither has
            // a unique winner. Keep both declarations as positive controls.
            check_overloads(
                &src,
                &[
                    ("Exact.text", fixed),
                    ("Exact.zero", repeated),
                    ("Exact.pair", repeated),
                ],
            );
        }
    }

    #[test]
    fn scala_explicit_type_arguments_use_the_callers_scope() {
        check_overloads(
            r#"
            class Item
            class Base {
                def take[A](x: A) = 0
                def take[A](x: Boolean) = 1
                def only[A](x: A) = 2
                def bounded[A <: Item](x: Int) = 3
            }
            class Child extends Base {
                type Value = String
                def text() = this.take[Value]("hello")
                def flag() = this.take[String](true)
                def wrongAlias() = this.take[Value](1)
                def unknown() = this.only[Missing](1)
                def shadow[Int]() = this.only[Int](1)
                def blocked() = this.bounded[String](1)
                def valid() = this.only[scala.Int](1)
                def uncertain() = this.take[Unknown](true)
            }
        "#,
            &[
                ("Child.text", "def take[A](x: A) ="),
                ("Child.flag", "def take[A](x: Boolean) ="),
                ("Child.valid", "def only[A](x: A) ="),
            ],
        );
    }

    #[test]
    fn scala_explicit_types_keep_distinct_inherited_signatures() {
        check_overloads(
            r#"
            class Base {
                def choose[A](x: A) = 1
                def pick[A](x: Int) = 2
                def go(x: Any) = 3
            }
            trait Extra extends Base {
                def choose[A](x: Int) = 4
                def pick(x: Int) = 5
                def go(xs: Int*) = 6
            }
            class Child extends Base with Extra {
                def number() = this.choose[String](1)
                def text() = this.choose[String]("s")
                def tie() = this.choose[Int](1)
                def inherited() = this.pick[String](1)
                def conflict() = this.go(1)
                def pair() = this.go(1, 2)
            }
        "#,
            &[
                ("Child.number", "def choose[A](x: Int) ="),
                ("Child.text", "def choose[A](x: A) ="),
                ("Child.inherited", "def pick[A](x: Int) ="),
                ("Child.pair", "def go(xs: Int*) ="),
            ],
        );
    }

    #[test]
    fn scala_generic_overrides_compare_type_parameters_by_position() {
        check_overloads(
            r#"
            class Base {
                def go[A](x: A) = 0
                def many[A, B](x: A, y: List[B]) = 0
                def pick[A](x: A, n: Int = 0) = 0
            }
            class C extends Base {
                override def go[B](x: B) = 1
                override def many[X, Y](x: X, y: List[Y]) = 1
                override def pick[T](x: T, n: Int) = 1
                def run() = this.go(1)
                def bare() = go("s")
                def explicit() = this.go[Int](1)
                def pair(xs: List[Int]) = this.many("s", xs)
                def defaults() = this.pick(1)
            }
            class Leaf extends C { def run() = this.go(1) }
        "#,
            &[
                ("C.run", "override def go[B](x: B) ="),
                ("C.bare", "override def go[B](x: B) ="),
                ("C.explicit", "override def go[B](x: B) ="),
                ("C.pair", "override def many[X, Y](x: X, y: List[Y]) ="),
                ("C.defaults", "override def pick[T](x: T, n: Int) ="),
                ("Leaf.run", "override def go[B](x: B) ="),
            ],
        );
    }

    #[test]
    fn scala_explicit_types_keep_unique_jvm_parent_methods() {
        check(
            &[
                ("J.java", "package app;\npublic class J { public <T> T convert(T x) {return x;} }"),
                ("K.kt", "package app\nopen class K { fun <T> keep(x: T): T = x }"),
                ("Over.java", "package app;\nclass Over { <T> T pick(T x) {return x;} <T> T pick(T x, int n) {return x;} }"),
                ("Child.scala", r#"
                    package app
                    class Direct extends J {
                        def selected(x: String) = this.convert[String](x)
                        def bare(x: String) = convert[String](x)
                        def inferred(x: String) = this.convert(x)
                    }
                    class Via extends Direct { def run(x: String) = this.convert[String](x) }
                    class Other extends K {
                        def selected(x: String) = this.keep[String](x)
                        def bare(x: String) = keep[String](x)
                    }
                    class Ambiguous extends Over { def bad(x: String) = this.pick[String](x) }
                    class Blocked extends J with Missing { def bad(x: String) = convert[String](x) }
                "#),
            ],
            |rows| assert_eq!(call_pairs(rows, |_| true), [
                ("Direct.bare", "J.convert"),
                ("Direct.inferred", "J.convert"),
                ("Direct.selected", "J.convert"),
                ("Other.bare", "K.keep"),
                ("Other.selected", "K.keep"),
                ("Via.run", "J.convert"),
            ]),
        );
    }

    #[test]
    fn scala_explicit_bounds_keep_a_unique_applicable_method() {
        check(
            &[(
                "Bound.scala",
                r#"
                trait Entity
                class Order extends Entity
                class Unrelated
                trait Decoder[A]
                class User
                object Json {
                    def parse[T: Decoder](s: String): T = ???
                    def run(s: String) = parse[User](s)
                    def selected(s: String) = this.parse[User](s)
                }
                class Repo {
                    def find[T <: Entity](id: Int): T = ???
                    def direct(id: Int) = this.find[Order](id)
                    def valid() = this.find[Order](1)
                    def invalid() = this.find[String](1)
                    def unrelated() = this.find[Unrelated](1)
                    def wrong() = this.find[Order]("bad")
                }
                class Child extends Repo {
                    def inherited(id: Int) = this.find[Order](id)
                    def bare(id: Int) = find[Order](id)
                }
            "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Child.bare", "Repo.find"),
                        ("Child.inherited", "Repo.find"),
                        ("Json.run", "Json.parse"),
                        ("Json.selected", "Json.parse"),
                        ("Repo.direct", "Repo.find"),
                        ("Repo.valid", "Repo.find"),
                    ]
                )
            },
        );
    }

    #[test]
    fn scala_overloads_compare_defaults_before_repeated_parameters() {
        let fixed = "def go(x: Int, y: Int = 0) =";
        let repeated = "def go(xs: Int*) =";
        for (first, second) in [(fixed, repeated), (repeated, fixed)] {
            let src = format!(
                "class C {{
                    {first} 0
                    {second} 1
                    def run() = this.go(1)
                    def bare() = go(1)
                    def two() = this.go(1, 2)
                    def zero() = this.go()
                    def named() = this.go(x = 1)
                }}
                class Child extends C {{ def run() = this.go(1) }}"
            );
            check_overloads(
                &src,
                &[
                    ("C.run", repeated),
                    ("C.bare", repeated),
                    ("C.two", fixed),
                    ("C.zero", repeated),
                    ("C.named", fixed),
                    ("Child.run", repeated),
                ],
            );
        }
    }

    #[test]
    fn scala_explicit_bounds_filter_overloads_before_ranking() {
        check_overloads(
            r#"
            trait Entity
            class Order extends Entity
            class Other
            class Base[A] {
                def choose[T <: A](x: Int) = 1
                def choose[T](value: Any) = 2
                def widen[T >: Order](x: Int) = 3
                def narrow[X, Y <: X](x: Int) = 4
            }
            class C extends Base[Entity] {
                def broad() = this.choose[Other](1)
                def unknown() = this.choose[External](1)
                def competing() = this.choose[Order](1)
                def selected() = this.choose[Order](x = 1)
                def lower() = this.widen[Entity](1)
                def invalidLower() = this.widen[Other](1)
                def dependent() = this.narrow[Entity, Order](1)
                def reversed() = this.narrow[Order, Entity](1)
            }
        "#,
            &[
                ("C.broad", "def choose[T](value: Any) ="),
                ("C.selected", "def choose[T <: A](x: Int) ="),
                ("C.lower", "def widen[T >: Order](x: Int) ="),
                ("C.dependent", "def narrow[X, Y <: X](x: Int) ="),
            ],
        );
    }

    #[test]
    fn scala_repeated_overloads_respect_renamed_overrides_and_inherited_defaults() {
        check_overloads(
            r#"
            class Base { def go[A](x: A, n: Int = 0) = 1 }
            class C extends Base {
                override def go[B](x: B, n: Int) = 2
                def go[T](xs: T*) = 3
                def one() = this.go[Int](1)
                def two() = this.go[Int](1, 2)
                def named() = this.go[Int](x = 1)
            }
            class Leaf extends C {
                def one() = go[Int](1)
                def two() = this.go[Int](1, 2)
            }
        "#,
            &[
                ("C.one", "def go[T](xs: T*) ="),
                ("C.two", "override def go[B](x: B, n: Int) ="),
                ("C.named", "override def go[B](x: B, n: Int) ="),
                ("Leaf.one", "def go[T](xs: T*) ="),
                ("Leaf.two", "override def go[B](x: B, n: Int) ="),
            ],
        );
    }

    #[test]
    fn scala_explicit_context_bounds_distinguish_overrides_from_competitors() {
        check(
            &[(
                "Context.scala",
                r#"
                trait Read[A]
                trait Write[A]
                class Data
                class Base { def decode[T: Read](s: String) = 1 }
                class Same extends Base {
                    override def decode[U: Read](s: String) = 2
                    def run(s: String) = this.decode[Data](s)
                }
                class Different extends Base {
                    def decode[U: Write](s: String) = 3
                    def run(s: String) = this.decode[Data](s)
                }
            "#,
            )],
            |rows| assert_eq!(call_pairs(rows, |_| true), [("Same.run", "Same.decode")]),
        );
    }

    #[test]
    fn scala_overloads_prefer_fixed_arity_in_either_order() {
        let fixed = "def go(x: Int) =";
        let repeated = "def go(xs: Int*) =";
        for (first, second) in [(fixed, repeated), (repeated, fixed)] {
            let src = format!(
                "class C {{
                    {first} 0
                    {second} 1
                    def run() = this.go(1)
                    def bare() = go(1)
                    def zero() = this.go()
                    def two() = this.go(1, 2)
                }}"
            );
            check_overloads(
                &src,
                &[
                    ("C.run", fixed),
                    ("C.bare", fixed),
                    ("C.zero", repeated),
                    ("C.two", repeated),
                ],
            );
        }
    }

    #[test]
    fn scala_overloads_compare_repeated_tails_across_owners() {
        check_overloads(
            r#"
            class Base { def go(x: Int) = 0 }
            trait Extra extends Base { def go(x: Int, rest: Int*) = 1 }
            class C extends Base with Extra {
                def one() = this.go(1)
                def two() = this.go(1, 2)
            }
        "#,
            &[
                ("C.one", "def go(x: Int) ="),
                ("C.two", "def go(x: Int, rest: Int*) ="),
            ],
        );
    }

    #[test]
    fn scala_overloads_require_a_unique_best_match() {
        check_overloads(
            r#"
            class Tied {
                def go(x: Any, y: Int) = 0
                def go(x: Int, y: Any) = 1
                def run() = this.go(1, 2)
            }
            class Crossed {
                def go(x: Any, y: Int) = 0
                def go(x: Int, ys: Any*) = 1
                def run() = this.go(1, 2)
            }
            class Wide {
                def go(xs: Any*) = 0
                def go(value: Any) = 1
                def run() = this.go(1)
            }
            class Better {
                def go(a: Any, b: Int) = 0
                def go(a: Int, b: Any) = 1
                def go(x: Int, y: Int) = 2
                def pick() = this.go(1, 2)
            }
            class External {
                def go(x: Missing) = 0
                def go(xs: Missing*) = 1
                def run() = this.go(1)
            }
            class Unknown {
                def go(x: Int) = 0
                def go(xs: String*) = 1
                def run(x: Any) = this.go(x)
                def text() = this.go("s")
            }
        "#,
            &[
                ("Wide.run", "def go(value: Any) ="),
                ("Better.pick", "def go(x: Int, y: Int) ="),
                ("Unknown.text", "def go(xs: String*) ="),
            ],
        );
    }

    #[test]
    fn scala_overloads_use_direct_matches_before_conversions() {
        for conversion in [
            "class Item",
            "class Item; object Item { implicit def from(i: Int): Item = new Item }",
            "class Item; object Item { given from: Conversion[Int, Item] = (i: Int) => new Item }",
            "implicit class Item(val i: Int) {}",
        ] {
            let src = format!(
                "object Scope {{
                    {conversion}
                    class Base {{ def go(x: Any) = 0 }}
                    trait Extra extends Base {{ def go(x: Item) = 1 }}
                    class C extends Base with Extra {{ def run() = this.go(1) }}
                    class Only {{ def go(x: Item) = 1; def run() = this.go(1) }}
                }}"
            );
            check_overloads(&src, &[("C.run", "def go(x: Any) =")]);
        }
    }

    #[test]
    fn scala_composite_types_keep_their_declaration_scopes() {
        check(
            &[
                ("A.scala", "package a\nclass Item"),
                ("B.scala", "package b\nclass Item"),
                (
                    "Composed.scala",
                    r#"
                    class Base {
                      import a.Item
                      def go(xs: Array[Item]) = 0
                      def pick(items: Array[Item]) = 1
                    }
                    trait Extra extends Base {
                      import b.Item
                      def go(xs: Array[Item]) = 2
                      def pick(other: Array[Item]) = 3
                    }
                    class C extends Base with Extra {
                      def run(xs: Array[a.Item]) = this.go(xs)
                      def other(xs: Array[b.Item]) = go(xs)
                      def unknown(xs: Any) = this.go(xs)
                      def named(xs: Array[a.Item]) = this.pick(items = xs)
                      def namedOther(xs: Array[b.Item]) = this.pick(other = xs)
                    }
                    class Same extends Base {
                      override def go(xs: Array[a.Item]) = 4
                      def run(xs: Array[a.Item]) = this.go(xs)
                    }
                "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.named", "Base.pick"),
                        ("C.namedOther", "Extra.pick"),
                        ("C.other", "Extra.go"),
                        ("C.run", "Base.go"),
                        ("Same.run", "Same.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_incomplete_ancestry_preserves_unique_type_member_calls() {
        check_with_inventory(
            &[(
                "Bindings.scala",
                r#"
                trait Types { type Id = Long }
                trait Other { type Id = String }
                trait Fields { class Key }
                class Repo extends Types with Serializable {
                  def find(id: Id) = 0
                  def run(x: Long) = find(x)
                  def explicit(x: Long) = this.find(x)
                }
                class Reverse extends External with Types {
                  def save(id: Id) = 0
                  def run(x: Long) = this.save(x)
                }
                trait Abstract { type Key }
                class Store extends Abstract with External {
                  def keep(key: Key) = 0
                  def run(x: Key) = this.keep(x)
                }
                class Conflict extends Types with Other with External {
                  def take(id: Id) = 0
                  def run(x: Long) = this.take(x)
                }
                class Incomplete extends Fields with External {
                  def use(key: Key) = 0
                  def run(x: Key) = this.use(x)
                }
                class Choice extends Types with External {
                  def read(id: Id) = 0
                  def read(id: String) = 1
                  def run(x: Long) = this.read(x)
                }
                class Imported {
                  import TypesOne.Id
                  import TypesTwo.Id
                  def apply(id: Id) = 0
                  def run(x: Long) = this.apply(x)
                }
                object TypesOne { class Id }
                object TypesTwo { class Id }
                "#,
            )],
            |inv, rows| {
                // The known Long alias selects the Id overload. Check the
                // declaration itself rather than its signature hash.
                let choice = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.qualified_name == "Choice.read" && s.signature.contains("id: Id"))
                    .unwrap();
                let calls = call_pairs(rows, |r| r.from_id.ends_with("Choice.run"));
                assert_eq!(
                    calls,
                    [("Choice.run", choice.id.rsplit(':').next().unwrap())]
                );
                assert_eq!(
                    call_pairs(rows, |r| !r.from_id.ends_with("Choice.run")),
                    [
                        ("Repo.explicit", "Repo.find"),
                        ("Repo.run", "Repo.find"),
                        ("Reverse.run", "Reverse.save"),
                        ("Store.run", "Store.keep"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_byte_overloads_require_a_representable_argument() {
        check(
            &[(
                "Bytes.scala",
                r#"
                class Base { def go(x: Any, y: Int = 0) = 0 }
                trait Extra extends Base { def go(x: Byte) = 1 }
                class C extends Base with Extra {
                  def low() = this.go(-128)
                  def high() = go(127)
                  def under() = this.go(-129)
                  def over() = this.go(x = (128))
                  def run() = this.go(1000)
                  def both() = this.go(1000, 0)
                  def unknown(n: Int) = this.go(n)
                  def longArg() = this.go(1L)
                }
                class Only {
                  def put(x: scala.Byte) = 0
                  def valid() = this.put(0)
                  def invalid() = this.put(128)
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.both", "Base.go"),
                        ("C.high", "Extra.go"),
                        ("C.longArg", "Base.go"),
                        ("C.low", "Extra.go"),
                        ("C.over", "Base.go"),
                        ("C.run", "Base.go"),
                        ("C.under", "Base.go"),
                        // A nonconstant Int cannot be narrowed to Byte.
                        ("C.unknown", "Base.go"),
                        ("Only.valid", "Only.put"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_integer_arguments_keep_parsed_signs_and_radices() {
        check(
            &[(
                "Tokens.scala",
                r#"
                class Small { def take(n: Byte) = 0 }
                class Large extends Small {
                  def take(n: Any, extra: Int = 0) = 1
                  def positive() = this.take(+127)
                  def spaced() = this.take(- 129)
                  def grouped() = this.take(- /* sign */ (128))
                  def doubleSign() = this.take(-(-128))
                  def hexLow() = this.take(0x7F)
                  def hexHigh() = this.take(0x80)
                  def hexSigned() = this.take(0xffffffff)
                  def digits() = this.take(1_000)
                  def negated(n: Int) = this.take(-n)
                  def expression(n: Int) = this.take(n + 128)
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Large.digits", "Large.take"),
                        ("Large.doubleSign", "Large.take"),
                        ("Large.grouped", "Small.take"),
                        ("Large.hexHigh", "Large.take"),
                        ("Large.hexLow", "Small.take"),
                        ("Large.hexSigned", "Small.take"),
                        ("Large.positive", "Small.take"),
                        ("Large.spaced", "Large.take"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_short_and_char_conversions_check_both_bounds() {
        check(
            &[(
                "Narrow.scala",
                r#"
                class Fallback {
                  def short(n: Any, x: Int = 0) = 1
                  def char(n: Any, x: Int = 0) = 1
                }
                class Narrow extends Fallback {
                  def short(n: Short) = 0
                  def char(n: Char) = 0
                  def low() = this.short(-32768)
                  def high() = this.short(32767)
                  def below() = this.short(-32769)
                  def above() = this.short(32768)
                  def zero() = this.char(0)
                  def max() = this.char(65535)
                  def negative() = this.char(-1)
                  def beyond() = this.char(65536)
                }
                class Tie {
                  def pick(n: Byte) = 1
                  def pick(n: Short) = 2
                  def run() = this.pick(100)
                }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Narrow.above", "Fallback.short"),
                        ("Narrow.below", "Fallback.short"),
                        ("Narrow.beyond", "Fallback.char"),
                        ("Narrow.high", "Narrow.short"),
                        ("Narrow.low", "Narrow.short"),
                        ("Narrow.max", "Narrow.char"),
                        ("Narrow.negative", "Fallback.char"),
                        ("Narrow.zero", "Narrow.char"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_opaque_members_allow_only_unambiguous_calls() {
        check(
            &[(
                "Opaque.scala",
                r#"
                    trait Box {
                      type T
                      def put(x: T) = 0
                      def run() = this.put(1)
                    }
                    trait Types { type Id = Long }
                    class Repo extends Types {
                      def find(id: Id) = 0
                      def run() = find(1)
                      def explicit() = this.find(1)
                    }
                    class Outer[A] {
                      class Inner {
                        def store(x: A) = 0
                        def run() = this.store(1)
                      }
                    }
                    class Multiple extends Types {
                      def pick(x: Id) = 0
                      def pick(x: Any) = 1
                      def run() = this.pick(1)
                    }
                    trait Other { type Id = String }
                    class Conflict extends Types with Other {
                      def find(id: Id) = 0
                      def run() = this.find(1)
                    }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Box.run", "Box.put"),
                        ("Inner.run", "Inner.store"),
                        ("Repo.explicit", "Repo.find"),
                        ("Repo.run", "Repo.find"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_qualified_parents_use_only_visible_local_objects() {
        check(
            &[(
                "Local.scala",
                r#"
                    class Outer {
                      def f() = {
                        object O { trait T { def go() = 1 } }
                        class C extends O.T { def r() = this.go() }
                        class D extends O.T { def bare() = go() }
                      }
                      def sibling() = {
                        class Isolated extends O.T { def r() = this.go() }
                      }
                    }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [("C.r", "T.go"), ("D.bare", "T.go"),]
                );
                let mut parents: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "IMPLEMENTS")
                    .map(|r| {
                        (
                            r.from_id.rsplit(':').next().unwrap(),
                            r.to_id.rsplit(':').next().unwrap(),
                        )
                    })
                    .collect();
                parents.sort_unstable();
                assert_eq!(parents, [("C", "T"), ("D", "T")]);
            },
        );
    }

    #[test]
    fn scala_composite_arguments_use_the_parameter_binding() {
        check(
            &[
                ("A.scala", "package a\nclass Item"),
                ("B.scala", "package b\nclass Item"),
                (
                    "Scopes.scala",
                    r#"
                    class Parent[A] {
                      def go(xs: Array[A]) = 0
                      def nested(xs: Array[Array[A]]) = 0
                    }
                    class Distinct extends Parent[a.Item] {
                      import b.{Item => Value}
                      def go(xs: Array[Value]) = 1
                      def nested(xs: Array[Array[Value]]) = 1
                      def run(xs: Array[a.Item]) = this.go(xs)
                      def bare(xs: scala.Array[b.Item]) = go(xs)
                      def deep(xs: Array[Array[a.Item]]) = this.nested(xs)
                      def decoy(xs: Array[a.Item], ys: Any) = { val xs = ys; this.go(xs) }
                      def other(xs: Array[Long]) = this.go(xs)
                      def local(xs: Array[a.Item]) = { import b.Item; this.go((xs)) }
                    }
                    class Renamed extends Parent[a.Item] {
                      import a.{Item => Value}
                      override def go(xs: Array[Value]) = 1
                      def run(xs: Array[a.Item]) = this.go(xs)
                    }
                    class NoProof extends Parent[a.Item] {
                      import a._
                      import b._
                      def go(xs: Array[Item]) = 2
                      def run(xs: Array[a.Item]) = this.go(xs)
                    }
                "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Distinct.bare", "Distinct.go"),
                        ("Distinct.deep", "Parent.nested"),
                        ("Distinct.local", "Parent.go"),
                        ("Distinct.run", "Parent.go"),
                        ("Renamed.run", "Renamed.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_local_qualifiers_shadow_only_their_own_namespace() {
        check(
            &[(
                "Parent.scala",
                r#"
                    object Lib { trait T { def go() = 0 } }
                    class Host {
                      def build() = {
                        class Lib { def direct() = 1 }
                        object Lib {
                          trait Service { def serve() = 1 }
                          object Nested { trait Inner { def act() = 1 } }
                        }
                        class Local extends Lib { def run() = this.direct() }
                        class Qualified extends Lib.Service { def run() = this.serve() }
                        class Deep extends Lib.Nested.Inner { def run() = this.act() }
                        class Missing extends Lib.T { def run() = this.go() }
                        class Absolute extends _root_.Lib.T { def run() = this.go() }
                        import Lib.{Service => Alias}
                        class Imported extends Alias { def run() = this.serve() }
                      }
                      def another() = {
                        class Sibling extends Lib.T { def run() = this.go() }
                        class Escaped extends Lib.Service { def run() = this.serve() }
                      }
                    }
                    class Outside extends Host.Lib.Service { def run() = this.serve() }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Absolute.run", "T.go"),
                        ("Deep.run", "Inner.act"),
                        ("Imported.run", "Service.serve"),
                        ("Local.run", "Lib.direct"),
                        ("Qualified.run", "Service.serve"),
                        ("Sibling.run", "T.go"),
                    ]
                );
                for edge in rows.iter().filter(|edge| edge.kind == "IMPLEMENTS") {
                    assert!(
                        !["Missing", "Escaped", "Outside"]
                            .iter()
                            .any(|name| edge.from_id.ends_with(name)),
                        "{edge:?}"
                    );
                }
            },
        );
    }

    #[test]
    fn scala_local_object_imports_need_a_visible_qualifier() {
        check(
            &[(
                "Qualifier.scala",
                r#"
                class Outer {
                    def build() = {
                        object Helpers {
                            trait Parent { def serve() = 1 }
                            def help() = 2
                        }
                        class Inside extends Helpers.Parent {
                            import Helpers.help
                            def run() = { this.serve(); help() }
                        }
                    }
                    def sibling() = {
                        class Outside extends Helpers.Parent {
                            import Helpers.help
                            def run() = { this.serve(); help() }
                        }
                    }
                }
            "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Inside.run", "Helpers.help"),
                        ("Inside.run", "Parent.serve")
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_qualified_builtins_preserve_overrides_and_imports() {
        dispatch(
            &[(
                "Nested.scala",
                r#"
            class Base {
                def go(xs: List[scala.Int]) = 0
                def pick(x: Any) = 1
            }
            class Child extends Base {
                override def go(xs: List[Int]) = 2
                def run(xs: List[Int]) = this.go(xs)
            }
            class Primitive extends Base {
                import scala.{Int => Number}
                def pick(x: Number) = 3
                def run() = this.pick(1)
            }
            class Parameter extends Base {
                def pick[Int](x: scala.Int) = 4
                def run() = this.pick[String](1)
            }
        "#,
            )],
            &[
                ("Child.run", "Child.go"),
                ("Primitive.run", "Primitive.pick"),
                ("Parameter.run", "Parameter.pick"),
            ],
        );
    }

    #[test]
    fn scala_builtin_names_respect_package_and_companion_scopes() {
        dispatch(
            &[
                ("Int.scala", "package example\nclass Int"),
                ("Other.scala", "package elsewhere\nclass Boolean"),
                (
                    "Main.scala",
                    r#"
                package example
                class Base { def go(x: Any) = 0 }
                class Sibling extends Base { def go(x: Int) = 1; def run() = this.go(1) }
                class Unrelated extends Base { def go(x: Boolean) = 1; def run() = this.go(true) }
                class Imported extends Base { import scala.Int; def go(x: Int) = 1; def run() = this.go(1) }
                object Companion { class Boolean }
                class Companion extends Base { def go(x: Boolean) = 1; def run() = this.go(true) }
                class Nested extends Base { class Boolean; def go(x: Boolean) = 1; def run() = this.go(true) }
            "#,
                ),
            ],
            &[
                ("Sibling.run", "Base.go"),
                ("Unrelated.run", "Unrelated.go"),
                ("Imported.run", "Imported.go"),
                ("Companion.run", "Companion.go"),
                ("Nested.run", "Base.go"),
            ],
        );
    }

    #[test]
    fn scala_declared_builtin_names_do_not_match_literals() {
        check_overloads(
            r#"
            class Int
            class Base { def go(x: Any) = 0 }
            trait Extra extends Base { def go(x: Int) = 1 }
            class C extends Base with Extra {
                def run() = this.go(1)
                def bare() = go(1)
                def pick(x: Int) = 2
                def pick(x: Any) = 3
                def direct() = this.pick(1)
                def select(x: Int) = 4
                def select(x: _root_.scala.Int) = 5
                def absolute() = this.select(1)
            }
        "#,
            &[
                ("C.run", "def go(x: Any) ="),
                ("C.bare", "def go(x: Any) ="),
                ("C.direct", "def pick(x: Any) ="),
                ("C.absolute", "def select(x: _root_.scala.Int) ="),
            ],
        );
    }

    #[test]
    fn scala_builtin_shadowing_is_scoped_to_the_declaring_template() {
        dispatch(
            &[(
                "Scope.scala",
                r#"
            class Base { def go(x: Any) = 0 }
            class Member extends Base { class Int; def go(x: Int) = 1; def run() = this.go(1) }
            class Inherited extends Member { def run() = this.go(1) }
            class Plain extends Base { def go(x: Int) = 1; def run() = this.go(1) }
            object Outer {
                class Int
                class Inner extends Base { def go(x: Int) = 1; def run() = this.go(1) }
            }
            class Local extends Base {
                def unrelated() = { class Int; 1 }
                def go(x: Int) = 1
                def run() = this.go(1)
            }
            class Qualified[Int] extends Base { def go(x: scala.Int) = 1; def run() = this.go(1) }
        "#,
            )],
            &[
                ("Member.run", "Base.go"),
                ("Inherited.run", "Base.go"),
                ("Plain.run", "Plain.go"),
                ("Inner.run", "Base.go"),
                ("Local.run", "Local.go"),
                ("Qualified.run", "Qualified.go"),
            ],
        );
    }

    #[test]
    fn scala_visible_type_imports_precede_builtin_fallback() {
        dispatch(
            &[
                ("Types.scala", "package domain\nobject One { class Int; class Text }\nobject Two { class Int }"),
                (
                    "Use.scala",
                    r#"
                package app
                class Base { def go(x: Any) = 0 }
                class Named extends Base { import domain.One.Int; def go(x: Int) = 1; def run() = this.go(1) }
                class Alias extends Base { import domain.One.{Text => String}; def go(x: String) = 1; def run() = this.go("s") }
                class Wild extends Base { import domain.One._; def go(x: Int) = 1; def run() = this.go(1) }
                class Hidden extends Base { import domain.One.{Int => _, _}; def go(x: Int) = 1; def run() = this.go(1) }
                class Later extends Base { def go(x: Int) = 1; import domain.One.Int; def run() = this.go(1) }
                class Conflict extends Base { import domain.One._; import domain.Two._; def go(x: Int) = 1; def run() = this.go(1) }
                class Ambiguous { import domain.One.Int; import domain.Two.Int; def go(x: Int) = 1; def run() = this.go(1) }
                class Unresolved extends Base { import missing.Int; def go(x: Int) = 1; def run() = this.go(1) }
            "#,
                ),
            ],
            &[
                ("Named.run", "Base.go"),
                ("Alias.run", "Base.go"),
                ("Wild.run", "Base.go"),
                ("Hidden.run", "Hidden.go"),
                ("Later.run", "Later.go"),
            ],
        );
    }

    #[test]
    fn scala_explicit_type_arguments_use_the_call_site_scope() {
        check(
            &[(
                "Generic.scala",
                r#"
            object Domain { class Int }
            class Generic {
                def only[A](x: A) = 0
                def direct() = this.only[Int](1)
                def scoped() = { import Domain.Int; this.only[Int](1) }
                def qualified() = { import Domain.Int; this.only[scala.Int](1) }
                def local() = { class Int; this.only[Int](1) }
                def aliased() = { type Int = String; this.only[Int](1) }
                def restored() = { type Int = scala.Int; this.only[Int](1) }
                def chain() = { type Alias = Int; type Value = Alias; import Domain.Int; this.only[Value](1) }
                def cycle() = { type Int = Alias; type Alias = Int; this.only[Int](1) }
                def other() = this.only[Int](1)
            }
            class Child extends Generic { class Int; def bad() = this.only[Int](1) }
            class Base { def pick(x: Any) = 1 }
            trait Parent[T] extends Base { def pick(x: T) = 0 }
            import Domain.Int
            class Instance extends Base with Parent[Int] { def run() = this.pick(1) }
        "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Generic.chain", "Generic.only"),
                        ("Generic.direct", "Generic.only"),
                        ("Generic.other", "Generic.only"),
                        ("Generic.qualified", "Generic.only"),
                        ("Generic.restored", "Generic.only"),
                        ("Instance.run", "Base.pick"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_overloads_exclude_incompatible_declared_literal_types() {
        check(
            &[(
                "Item.scala",
                r#"
            class Item
            class Base { def go(x: Any) = 0 }
            trait Extra extends Base { def go(x: Item) = 1 }
            class C extends Base with Extra {
                def run() = this.go(1)
                def bare() = go("s")
                def named() = this.go(x = true)
                def unknown(x: Item) = this.go(x)
            }
            trait Specific extends Base { def go(x: Int) = 2 }
            class Exact extends Base with Specific with Extra { def run() = this.go(1) }
            class Only { def go(x: Item) = 3; def bad() = this.go(1) }
        "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.bare", "Base.go"),
                        ("C.named", "Base.go"),
                        ("C.run", "Base.go"),
                        ("Exact.run", "Specific.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_overloads_keep_unknown_parameter_types_uncertain() {
        dispatch(
            &[
                ("Other.scala", "package unrelated\nclass Missing"),
                (
                    "Defs.scala",
                    r#"
                package app
                class Item
                class A
                class Base { def go(x: Any) = 0 }
                trait External extends Base { def go(x: Missing) = 1 }
                trait Generic extends Base { def go[Item](x: Item) = 2 }
                trait TypeParam[Item] extends Base { def go(x: Item) = 3 }
                class Absent extends Base with External { def run() = this.go(1) }
                class Unbound extends Base with Generic { def run() = this.go(1) }
                class Param[A] extends Base with TypeParam[A] { def run() = this.go(1) }
                class Concrete extends Base with TypeParam[Item] { def run() = this.go(1) }
                class Primitive extends Base with TypeParam[Int] { def run() = this.go(1) }
                class Literal extends Base { def go(x: Int) = 4; def run() = this.go(1) }
                class Defaults {
                    def pick(x: Int) = 0
                    def pick(x: String, y: Int = 1) = 1
                    def run() = this.pick(unknown)
                }
                class Pair { def pick(x: Any, y: String) = 0 }
                class Other extends Pair {
                    def pick(x: Int, y: String) = 1
                    def run(s: String) = this.pick(1, s)
                }
            "#,
                ),
            ],
            &[
                ("Literal.run", "Literal.go"),
                ("Other.run", "Other.pick"),
                ("Concrete.run", "Base.go"),
                ("Primitive.run", "TypeParam.go"),
            ],
        );
    }

    #[test]
    fn scala_shadowing_type_members_do_not_borrow_package_declarations() {
        dispatch(
            &[(
                "Shadow.scala",
                r#"
            package app
            class Item
            trait Helper { def help() = 1 }
            class Base { def go(x: Any) = 0 }
            trait Imported extends Base { import missing.Item; def go(x: Item) = 1 }
            trait Abstract extends Base { type Item; def go(x: Item) = 2 }
            trait Alias extends Base { type Item = Int; def go(x: Item) = 3 }
            class ImportCase extends Base with Imported { def run() = this.go(1) }
            class AbstractCase extends Base with Abstract { def run() = this.go(1) }
            class AliasCase extends Base with Alias { def run() = this.go(1) }
            object Outer extends Missing {
                type Helper = Other
                class Masked extends Helper { def run() = this.help() }
                class Explicit extends _root_.app.Helper { def run() = this.help() }
            }
            class Param[Helper] extends Missing {
                class Blocked extends Helper { def run() = this.help() }
            }
        "#,
            )],
            &[
                ("AliasCase.run", "Alias.go"),
                ("Explicit.run", "Helper.help"),
            ],
        );
    }

    #[test]
    fn scala_unresolved_enclosing_bases_do_not_hide_visible_parents() {
        check(
            &[(
                "App.scala",
                r#"
            package app
            trait Helper { def go() = 1 }
            object Main extends App {
                class Impl extends Helper { def run() = this.go() }
                class Qualified extends app.Helper { def run() = go() }
                class Absolute extends _root_.app.Helper { def run() = this.go() }
                class Nested extends Missing { class Inner extends Helper { def run() = this.go() } }
                class Absent extends Unknown { def run() = this.go() }
            }
        "#,
            )],
            |rows| {
                for class in ["Impl", "Qualified", "Absolute", "Inner"] {
                    assert!(
                        rows.iter().any(|r| r.kind == "IMPLEMENTS"
                            && r.from_id.ends_with(&format!(":class:{class}"))
                            && r.to_id == "fixture:Scala:App.scala:trait:Helper"),
                        "{class}"
                    );
                }
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("Absolute.run", "Helper.go"),
                        ("Impl.run", "Helper.go"),
                        ("Inner.run", "Helper.go"),
                        ("Qualified.run", "Helper.go"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_unknown_enclosing_parent_preserves_shadowing_and_ambiguity() {
        dispatch(
            &[
                ("Lib.scala", "package lib\ntrait Helper { def go() = 1 }"),
                (
                    "Package.scala",
                    "package app\ntrait Helper { def go() = 2 }",
                ),
                (
                    "Left.scala",
                    "package app\ntrait Left { trait Helper { def go() = 4 } }",
                ),
                (
                    "User.scala",
                    r#"
                package app
                object Via extends Unknown {
                    import lib.{Helper => Alias}
                    class Imported extends Alias { def run() = this.go() }
                    class Package extends Helper { def run() = this.go() }
                }
                object Shadow extends Unknown {
                    trait Helper { def go() = 3 }
                    class Local extends Helper { def run() = this.go() }
                    object lib
                    class Masked extends lib.Helper { def run() = this.go() }
                }
                object Partial extends Left with Missing { class Maybe extends Helper { def run() = go() } }
                object Blocked extends Missing {
                    import missing.Helper
                    class UnknownImport extends Helper { def run() = this.go() }
                }
            "#,
                ),
            ],
            &[
                ("Imported.run", "Lib.scala:method:Helper.go"),
                ("Package.run", "Package.scala:method:Helper.go"),
                ("Local.run", "User.scala:method:Helper.go"),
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
    fn scala_qualified_this_keeps_the_lexical_caller() {
        check(
            &[(
                "Owners.scala",
                r#"
                class C { def go() = 1; def run() = C.this.go() }
                trait Base { def go() = 0 }
                trait Left extends Base { override def go() = 1 }
                trait Right extends Base { override def go() = 2 }
                class Outer extends Base with Left with Right {
                    type Pick = String
                    def step(n: Int) = n
                    def choose[T](x: T) = x
                    def grouped() = (Outer /*owner*/ .this).go()
                    class Inner {
                        type Pick = Int
                        def go() = 3
                        def step(n: Int) = 0
                        def choose[T](x: T) = 0
                        def own() = Inner.this.go()
                        def outer() = Outer.this.go()
                        def plain() = this.go()
                        def both() = (Outer.this.go(), this.go())
                        def quoted() = `Outer`.this.go()
                        def applied() = Outer.this.choose[Pick](1)
                        def infix() = Outer.this step(1)
                        def shadow(go: () => Int) = Outer.this.go()
                        def other() = C.this.go()
                        def parent() = Base.this.go()
                        def invalid() = other.Outer.this step(1)
                        def absent() = Missing.this step(1)
                        def path() = another.Outer.this.go()
                    }
                }
                trait Reverse extends Base with Right with Left { def run() = Reverse.this.go() }
                class Opaque extends Base with Missing { def run() = Opaque.this.go() }
                object Holder { def go() = 5; def run() = Holder.this.go() }
                "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [
                        ("C.run", "C.go"),
                        ("Holder.run", "Holder.go"),
                        ("Inner.applied", "Outer.choose"),
                        ("Inner.both", "Inner.go"),
                        ("Inner.both", "Right.go"),
                        ("Inner.infix", "Outer.step"),
                        ("Inner.outer", "Right.go"),
                        ("Inner.own", "Inner.go"),
                        ("Inner.plain", "Inner.go"),
                        ("Inner.quoted", "Right.go"),
                        ("Inner.shadow", "Right.go"),
                        ("Outer.grouped", "Right.go"),
                        ("Reverse.run", "Left.go"),
                    ]
                );
            },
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
    fn scala_inherited_nested_type_links_parent_and_calls() {
        check(
            &[(
                "Nested.scala",
                r#"
            class P { trait T { def go() = 1 } }
            class C extends P {
                class D extends T { def run() = this.go(); def bare() = go() }
            }
        "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |_| true),
                    [("D.bare", "T.go"), ("D.run", "T.go")]
                );
                let bases: Vec<_> = rows
                    .iter()
                    .filter(|r| {
                        r.from_id.ends_with(":class:D")
                            && matches!(r.kind.as_str(), "EXTENDS" | "IMPLEMENTS")
                    })
                    .map(|r| (r.kind.as_str(), r.to_id.as_str()))
                    .collect();
                assert_eq!(
                    bases,
                    [("IMPLEMENTS", "fixture:Scala:Nested.scala:trait:T")]
                );
            },
        );
    }

    #[test]
    fn scala_nested_member_lookup_respects_scope_and_qualified_paths() {
        dispatch(
            &[
                (
                    "Members.scala",
                    r#"
                package lib
                trait Parent {
                    trait Service { def work() = 1 }
                    object Items { trait Worker { def task() = 2 } }
                }
                trait Left extends Parent
                trait Right extends Parent
            "#,
                ),
                (
                    "Decoy.scala",
                    "package app\ntrait Service { def work() = 99 }",
                ),
                (
                    "Client.scala",
                    r#"
                package app
                import lib.{Parent => Alias}
                class Inherited extends Alias {
                    class Child extends Service { def run() = this.work() }
                    class Nest { class Deep extends Service { def run() = work() } }
                    class Qualified extends Items.Worker { def run() = this.task() }
                }
                class Diamond extends lib.Left with lib.Right {
                    class Derived extends Service { def run() = work() }
                }
                class Shadow extends lib.Parent {
                    trait Service { def work() = 5 }
                    class Local extends Service { def run() = this.work() }
                }
                object Scope extends lib.Parent
                class Outside extends Scope.Service { def run() = this.work() }
                class RootPath extends _root_.app.Service { def run() = this.work() }
                class Absent extends missing.Service { def run() = this.work() }
            "#,
                ),
            ],
            &[
                ("Child.run", "Members.scala:method:Service.work"),
                ("Deep.run", "Members.scala:method:Service.work"),
                ("Qualified.run", "Members.scala:method:Worker.task"),
                ("Derived.run", "Members.scala:method:Service.work"),
                ("Local.run", "Client.scala:method:Service.work"),
                ("Outside.run", "Members.scala:method:Service.work"),
                ("RootPath.run", "Decoy.scala:method:Service.work"),
            ],
        );
    }

    #[test]
    fn scala_inherited_type_conflicts_and_cycles_block_outer_decoys() {
        check(
            &[
                ("Left.scala", "trait Left { trait T { def go() = 1 } }"),
                ("Right.scala", "trait Right { trait T { def go() = 2 } }"),
                ("Decoy.scala", "trait T { def go() = 3 }"),
                (
                    "App.scala",
                    r#"
                class Both extends Left with Right { class Conflict extends T { def run() = this.go() } }
                class A extends B
                class B extends A { class Cycle extends T { def run() = go() } }
                class Partial extends Left with Unknown { class Missing extends T { def run() = go() } }
                class Good extends Left { class Only extends T { def run() = this.go() } }
            "#,
                ),
            ],
            |rows| {
                assert_eq!(call_pairs(rows, |_| true), [("Only.run", "T.go")]);
                for name in ["Conflict", "Cycle", "Missing"] {
                    assert!(
                        !rows
                            .iter()
                            .any(|r| matches!(r.kind.as_str(), "EXTENDS" | "IMPLEMENTS")
                                && r.from_id.ends_with(&format!(":class:{name}"))
                                && !r.to_id.starts_with("external:")),
                        "{name}"
                    );
                }
                assert!(rows.iter().any(|r| r.from_id.ends_with(":Only.run")
                    && r.to_id.ends_with("Left.scala:method:T.go")));
            },
        );
    }

    #[test]
    fn scala_inherited_types_require_acyclic_visible_members() {
        dispatch(
            &[
                (
                    "Host.scala",
                    r#"
                package app
                class Client extends Base {
                    class Hidden extends Secret { def run() = this.hidden() }
                    class Visible extends Shared { def run() = this.ok() }
                }
                class LoopA extends LoopB { trait T { def go() = 0 } }
                class LoopB extends LoopA { class Cyclic extends T { def run() = this.go() } }
            "#,
                ),
                (
                    "Base.scala",
                    r#"
                package app
                class Base {
                    private trait Secret { def hidden() = 0 }
                    private[app] trait Shared { def ok() = 1 }
                    private class Local extends Secret { def run() = this.hidden() }
                }
            "#,
                ),
                (
                    "Other.scala",
                    r#"
                package outside
                class Foreign extends app.Base {
                    class Blocked extends Shared { def run() = this.ok() }
                }
            "#,
                ),
            ],
            &[
                ("Local.run", "Base.scala:method:Secret.hidden"),
                ("Visible.run", "Base.scala:method:Shared.ok"),
            ],
        );
    }

    #[test]
    fn scala_inherited_type_qualifiers_bind_before_outer_paths() {
        dispatch(
            &[
                (
                    "User.scala",
                    r#"
                package app
                import lib.Scope.{T => Alias}
                class ViaAlias extends Alias { def run() = this.go() }
                class Absolute extends _root_.lib.Scope.T { def run() = this.go() }
                class Client extends lib.Base {
                    class Selected extends Client.this.T { def run() = this.go() }
                    class Inner {
                        object Items
                        class Blocked extends Items.T { def run() = this.go() }
                    }
                }
                object Items { trait T { def go() = 0 } }
            "#,
                ),
                (
                    "Base.scala",
                    r#"
                package lib
                object Scope extends Base
                trait Base { trait T { def go() = 1 } }
            "#,
                ),
            ],
            &[
                ("ViaAlias.run", "Base.scala:method:T.go"),
                ("Absolute.run", "Base.scala:method:T.go"),
                ("Selected.run", "Base.scala:method:T.go"),
            ],
        );
    }

    #[test]
    fn scala_inherited_types_distinguish_object_and_block_scopes() {
        dispatch(
            &[
                (
                    "Parent.scala",
                    r#"
                package app
                trait Parent {
                    trait T { def go() = 1 }
                    object Items { trait Item { def task() = 2 } }
                    def make() = { trait Temp { def hidden() = 0 }; 0 }
                }
            "#,
                ),
                (
                    "Scope.scala",
                    r#"
                package app
                class Scope { trait T { def go() = 3 } }
                object Scope extends Parent
                class User extends Scope.T { def run() = this.go() }
                class Outer extends Parent {
                    import Items.{Item => Alias}
                    class Via extends Alias { def run() = this.task() }
                    class Blocked extends Temp { def run() = this.hidden() }
                }
            "#,
                ),
            ],
            &[
                ("User.run", "Parent.scala:method:T.go"),
                ("Via.run", "Parent.scala:method:Item.task"),
            ],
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
    fn scala_selector_tails_do_not_name_local_receivers() {
        check(
            &[(
                "Use.scala",
                r#"
                class A { def run(): Unit = () }
                class B { def run(): Unit = () }
                class Holder { val p: B = new B() }
                object Use {
                    def field(h: Holder) = { val p: A = null; h.p.run() }
                    def inferred(h: Holder) = { val p = new A(); h . p.run() }
                    def bare(h: Holder) = { val p = new A(); h.p.run(); p.run() }
                }
            "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("A.run")),
                    [("Use.bare", "A.run")]
                );
            },
        );
    }

    #[test]
    fn scala_inner_bindings_shadow_local_receivers_only_in_scope() {
        check(
            &[(
                "Use.scala",
                r#"
                class A { def run(): Unit = () }
                class B { def run(): Unit = () }
                def top(xs: List[B]) = { val p = new A(); xs.foreach { p => p.run() } }
                object Use {
                    def typed(xs: List[B]) = { val p = new A(); xs.foreach { (p: B) => p.run() } }
                    def untyped(xs: List[B]) = { val p = new A(); xs.foreach { p => p.run() } }
                    def cases(xs: Option[B]) = { val p = new A(); xs match {
                        case Some(p) => p.run()
                        case None => ()
                    } }
                    def nested() = { val p = new A(); def inner(p: B) = p.run(); inner(new B()) }
                    def restore(xs: List[B]) = { var p: A = new A(); xs.foreach { p => p.run() }; p.run() }
                    def local() = { val p = new A(); { val p = new B(); p.run() } }
                }
            "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("A.run")),
                    [("Use.restore", "A.run")]
                );
                for caller in ["Use.typed", "Use.inner", "Use.local"] {
                    assert!(
                        rows.iter().any(|r| r.kind == "CALLS"
                            && r.from_id.ends_with(caller)
                            && r.to_id.ends_with("B.run")),
                        "{caller} {:?}",
                        call_pairs(rows, |_| true)
                    );
                }
            },
        );
    }

    #[test]
    fn scala_local_receiver_types_use_the_declaration_position() {
        check(
            &[
                ("Local.scala", "package a\nclass Product extends Thread"),
                (
                    "Other.scala",
                    "package b\nclass Product { def run(): Unit = () }",
                ),
                (
                    "Use.scala",
                    r#"
                    package a
                    object Use {
                        def inferred() = { import b.Product; val p = new Product(); p.run() }
                        def factory() = {
                            import b.Product
                            def create(): Product = new Product()
                            create().run()
                        }
                        def typed() = { import b.Product; val p: Product = new Product(); p.run() }
                        def before() = { val p = new Product(); import b.Product; p.run() }
                        def named(p: Product) = { import b.Product; p.run() }
                        def nested() = {
                            class Product { def run(): Unit = () }
                            val p = new Product()
                            p.run()
                        }
                        def make(): Product = new Product()
                        def result() = { import b.Product; make().run() }
                    }
                "#,
                ),
            ],
            |rows| {
                for (method, file) in [("inferred", "Other"), ("typed", "Other"), ("nested", "Use")]
                {
                    for (kind, target) in [
                        ("CALLS", "method:Product.run"),
                        ("CONSTRUCTS", "class:Product"),
                    ] {
                        let actual: Vec<_> = rows
                            .iter()
                            .filter(|r| {
                                r.kind == kind && r.from_id.ends_with(&format!(":Use.{method}"))
                            })
                            .map(|r| r.to_id.as_str())
                            .collect();
                        assert_eq!(
                            actual,
                            [format!("fixture:Scala:{file}.scala:{target}")],
                            "{method}"
                        );
                    }
                }
                assert!(rows.iter().any(|r| r.kind == "CALLS"
                    && r.from_id.ends_with("Use.factory")
                    && r.to_id.ends_with("Other.scala:method:Product.run")));
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")).len(),
                    4
                );
            },
        );
    }

    // Signature edges are emitted in a separate pass from call resolution.
    fn check_receiver_edges(files: &[(&str, &str)], verify: impl Fn(&[super::Relation])) {
        check_with_inventory(files, |inv, calls| {
            let mut rows = Vec::new();
            crate::edges::signature::resolve(inv, &mut |row| rows.push(row));
            rows.extend_from_slice(calls);
            verify(&rows);
        });
    }

    #[test]
    fn scala_qualified_constructor_receivers_keep_their_path() {
        let files = [
            (
                "Other.scala",
                "package b\nclass Product { def run(): Unit = () }",
            ),
            (
                "Use.scala",
                r#"
                package a
                object Use {
                    def direct() = new b.Product().run()
                    def spaced() = new b . Product().run()
                    def missing() = new outside.Product().run()
                }
                "#,
            ),
            (
                "Local.scala",
                "package a\nclass Product { def run(): Unit = () }",
            ),
        ];
        for files in [&files[..2], &files[..]] {
            check(files, |rows| {
                let mut calls: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS" && r.to_id.ends_with("Product.run"))
                    .map(|r| (r.from_id.as_str(), r.to_id.as_str()))
                    .collect();
                calls.sort_unstable();
                let run = "fixture:Scala:Other.scala:method:Product.run";
                assert_eq!(
                    calls,
                    [
                        ("fixture:Scala:Use.scala:method:Use.direct", run),
                        ("fixture:Scala:Use.scala:method:Use.spaced", run),
                    ]
                );
            });
        }
    }

    #[test]
    fn scala_receiver_paths_keep_qualified_types_and_hidden_names() {
        let files = [
            (
                "Other.scala",
                "package b\nclass Product { def run(): Unit = () }",
            ),
            (
                "Use.scala",
                r#"
                package a
                object Use { def explicit(p: b.Product): b.Product = { p.run(); p } }
                object Alias { type Product = String; def hidden(p: Product) = p.run() }
                trait Abstract { type Product; def hidden(p: Product) = p.run() }
                object Wild { import b._; def imported(p: Product) = p.run() }
            "#,
            ),
            ("Local.scala", "package a\nclass Product extends Thread"),
        ];
        for files in [&files[..2], &files[..]] {
            check_receiver_edges(files, |rows| {
                for (method, kinds) in [
                    (
                        "Use.explicit",
                        &["CALLS", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"][..],
                    ),
                    ("Wild.imported", &["CALLS", "USES_TYPE", "PARAM_TYPE"][..]),
                ] {
                    for &kind in kinds {
                        let actual: Vec<_> = rows
                            .iter()
                            .filter(|r| r.kind == kind && r.from_id.ends_with(method))
                            .map(|r| r.to_id.as_str())
                            .collect();
                        let target = if kind == "CALLS" {
                            "method:Product.run"
                        } else {
                            "class:Product"
                        };
                        assert_eq!(
                            actual,
                            [format!("fixture:Scala:Other.scala:{target}")],
                            "{method} {kind}"
                        );
                    }
                }
                assert!(!rows.iter().any(|r| r.from_id.ends_with(".hidden")
                    && matches!(r.kind.as_str(), "CALLS" | "USES_TYPE" | "PARAM_TYPE")
                    && r.to_id.contains(":class:Product")));
                assert!(call_pairs(rows, |r| r.from_id.ends_with(".hidden")).is_empty());
            });
        }
    }

    #[test]
    fn scala_typed_receiver_sees_imported_java_class() {
        check_receiver_edges(
            &[
                ("Product.java", "package b; public class Product { public void run() {} }"),
                ("Local.scala", "package a\nclass Product extends Thread"),
                ("Use.scala", "package a\nimport b.Product\nobject Use { def imported(p: Product) = p.run() }"),
            ],
            |rows| {
                for (kind, target) in [("CALLS", "method:Product.run"), ("USES_TYPE", "class:Product"), ("PARAM_TYPE", "class:Product")] {
                    let actual: Vec<_> = rows.iter().filter(|r| r.kind == kind && r.from_id.ends_with("Use.imported"))
                        .map(|r| r.to_id.as_str()).collect();
                    assert_eq!(actual, [format!("fixture:Java:Product.java:{target}")], "{kind}");
                }
            },
        );
    }

    #[test]
    fn scala_generic_locals_use_the_outer_type_at_the_declaration() {
        let files = [
            (
                "Other.scala",
                "package b\nclass Product[T] { def run(): Unit = () }",
            ),
            (
                "Use.scala",
                r#"
                package a
                object Use {
                    def inferred() = { import b.Product; val p = new Product[Int](); p.run() }
                    def typed() = { import b.Product; val p: Product[List[Int]] = ???; p.run() }
                    def qualified() = { val p = new b.Product[Int](); p.run() }
                    def before() = { val p = new Product[Int](); import b.Product; p.run() }
                    def outside() = { val p: outside.Product[Int] = ???; p.run() }
                }
            "#,
            ),
            ("Local.scala", "package a\nclass Product[T] extends Thread"),
        ];
        for files in [&files[..2], &files[..]] {
            check(files, |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")),
                    [
                        ("Use.inferred", "Product.run"),
                        ("Use.qualified", "Product.run"),
                        ("Use.typed", "Product.run"),
                    ]
                );
            });
        }
    }

    #[test]
    fn scala_companion_calls_distinguish_terms_and_types() {
        check(
            &[(
                "Use.scala",
                r#"
            class Product { def run(): Unit = () }
            object Product { def make() = 1 }
            object Use {
                def direct() = Product.make()
                def wrong() = Product.run()
                def typed(p: Product) = p.run()
                def missing(p: Product) = p.make()
                def local() = { val p = new Product(); p.run() }
            }
        "#,
            )],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.make")
                        || r.to_id.ends_with("Product.run")),
                    [
                        ("Use.direct", "Product.make"),
                        ("Use.local", "Product.run"),
                        ("Use.typed", "Product.run"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_companions_follow_each_selectors_import_scope() {
        check(
            &[
                (
                    "First.scala",
                    "package a\nclass Product\nobject Product { def make() = 1 }",
                ),
                (
                    "Other.scala",
                    "package b\nclass Product\nobject Product { def make() = 2 }",
                ),
                (
                    "Use.scala",
                    r#"
                package a
                object Use {
                    def both() = {
                        Product.make()
                        locally { import b.Product; Product.make() }
                    }
                    def hidden() = { import outside.Product; Product.make() }
                }
            "#,
                ),
            ],
            |rows| {
                let mut targets: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS" && r.to_id.ends_with("Product.make"))
                    .map(|r| {
                        assert!(r.from_id.ends_with("Use.both"));
                        r.to_id.as_str()
                    })
                    .collect();
                targets.sort_unstable();
                assert_eq!(
                    targets,
                    [
                        "fixture:Scala:First.scala:method:Product.make",
                        "fixture:Scala:Other.scala:method:Product.make"
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_factory_results_include_abstract_and_generic_declarations() {
        for (product, result, factory, use_site) in [
            (
                "Product",
                "Product",
                "trait Factory { def make(): Product }",
                "def use(f: Factory) = f.make().run()",
            ),
            (
                "Product[T]",
                "Product[Int]",
                "object Factory { def make(): Product[Int] = new Product[Int]() }",
                "object Use { def use() = Factory.make().run() }",
            ),
        ] {
            let src = format!("class {product} {{ def run(): Unit = () }}\n{factory}\n{use_site}");
            check(&[("Sample.scala", &src)], |rows| {
                let targets: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS" && r.from_id.ends_with("use"))
                    .map(|r| r.to_id.rsplit(':').next().unwrap())
                    .collect();
                assert!(targets.contains(&"Factory.make"), "{result}: {targets:?}");
                assert!(targets.contains(&"Product.run"), "{result}: {targets:?}");
            });
        }
    }

    #[test]
    fn scala_abstract_and_generic_results_keep_the_declared_path() {
        check(
            &[
                (
                    "Other.scala",
                    "package b\nclass Product[T] { def run(): Unit = () }",
                ),
                (
                    "Use.scala",
                    r#"
                package a
                class Product { def run(): Unit = () }
                trait Factory {
                    import b.Product
                    def make(): Product[Int]
                }
                object Builder {
                    def make(): b.Product[Int] = new b.Product[Int]()
                    def unknown(): outside.Product[Int] = ???
                }
                object Use {
                    def instance(f: Factory) = f.make().run()
                    def direct() = Builder.make().run()
                    def unknown() = Builder.unknown().run()
                }
            "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r
                        .to_id
                        .ends_with("Other.scala:method:Product.run")),
                    [
                        ("Use.direct", "Product.run"),
                        ("Use.instance", "Product.run")
                    ]
                );
                assert!(
                    call_pairs(rows, |r| r.to_id.ends_with("Use.scala:method:Product.run"))
                        .is_empty()
                );
            },
        );
    }

    #[test]
    fn scala_top_level_constructors_preserve_fast_and_full_package_scope() {
        for prefix in ["", "package a\n"] {
            let src = format!("{prefix}class Product; def make() = new Product()");
            for full in [false, true] {
                check_profile(&[("Local.scala", &src)], full, |_, rows| {
                    let targets: Vec<_> = rows
                        .iter()
                        .filter(|r| r.kind == "CONSTRUCTS" && r.from_id.ends_with(":make"))
                        .map(|r| r.to_id.as_str())
                        .collect();
                    assert_eq!(
                        targets,
                        ["fixture:Scala:Local.scala:class:Product"],
                        "full={full} {src}"
                    );
                });
            }
        }
    }

    #[test]
    fn scala_qualified_factory_results_follow_the_selected_declaration() {
        let files = [
            (
                "Other.scala",
                "package b\nclass Product { def run(): Unit = () }",
            ),
            (
                "Use.scala",
                r#"
                package a
                object Factory {
                    import b.Product
                    def make(): Product = new Product()
                    def inside() = this.make().run()
                }
                object Unknown {
                    import outside.Product
                    def build(): Product = ???
                }
                object Use {
                    def sibling() = Factory.make().run()
                    def repeated() = { Factory.make(); Factory.make().run() }
                    def unknown() = Unknown.build().run()
                }
                new b.Product().run()
            "#,
            ),
            (
                "Local.scala",
                "package a\nclass Product { def run(): Unit = () }",
            ),
        ];
        for files in [&files[..2], &files[..]] {
            check_receiver_edges(files, |rows| {
                let mut callers: Vec<_> = rows
                    .iter()
                    .filter(|r| r.kind == "CALLS" && r.to_id.ends_with("Product.run"))
                    .map(|r| {
                        assert_eq!(r.to_id, "fixture:Scala:Other.scala:method:Product.run");
                        r.from_id.as_str()
                    })
                    .collect();
                callers.sort_unstable();
                assert_eq!(
                    callers,
                    [
                        "fixture:Scala:Use.scala:method:Factory.inside",
                        "fixture:Scala:Use.scala:method:Use.repeated",
                        "fixture:Scala:Use.scala:method:Use.sibling",
                        "fixture:file:Use.scala",
                    ]
                );
                assert!(rows.iter().any(|r| r.kind == "RETURNS_TYPE"
                    && r.from_id.ends_with("Factory.make")
                    && r.to_id == "fixture:Scala:Other.scala:class:Product"));
            });
        }
    }

    #[test]
    fn scala_qualified_factory_results_do_not_borrow_a_local_factory() {
        check(
            &[
                (
                    "Other.scala",
                    "package b\nclass Product { def run(): Unit = () }",
                ),
                (
                    "Factory.scala",
                    "package a\nobject Factory { def make(): b.Product = new b.Product() }",
                ),
                (
                    "Use.scala",
                    r#"
                package a
                class Product { def run(): Unit = () }
                object Use {
                    def make(): Product = new Product()
                    def local() = make().run()
                    def remote() = Factory.make().run()
                    def missing() = Missing.make().run()
                }
            "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r
                        .to_id
                        .ends_with("Other.scala:method:Product.run")),
                    [("Use.remote", "Product.run")]
                );
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Use.scala:method:Product.run")),
                    [("Use.local", "Product.run")]
                );
            },
        );
    }

    #[test]
    fn scala_script_receivers_resolve_default_package_constructors() {
        check(
            &[
                ("Product.scala", "class Product { def run(): Unit = () }"),
                ("Use.scala", "new Product().run()"),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")),
                    [("Use.scala", "Product.run")]
                );
            },
        );
    }

    #[test]
    fn scala_script_receivers_use_package_and_imports_at_the_type() {
        check(
            &[
                ("Local.scala", "package a\nclass Product extends Thread"),
                ("Other.scala", "package b\nclass Product { def run(): Unit = () }"),
                ("LocalUse.scala", "package a\nnew Product().run()"),
                ("Import.scala", "package a\nimport b.Product\nnew Product().run()"),
                ("Qualified.scala", "new b.Product().run()"),
                ("Factory.scala", "package a\nimport b.Product\ndef make(): Product = new Product()\nmake().run()"),
                ("Typed.scala", "import b.Product\nval p: Product = null\np.run()"),
                ("Late.scala", "package a\nval p: Product = null\nimport b.Product\np.run()"),
                ("Braced.scala", "package b { new Product().run() }\npackage a { new Product().run() }"),
                ("Sibling.scala", "package b\nnew Product().run()"),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")),
                    [
                        ("Braced.scala", "Product.run"),
                        ("Factory.scala", "Product.run"),
                        ("Import.scala", "Product.run"),
                        ("Qualified.scala", "Product.run"),
                        ("Sibling.scala", "Product.run"),
                        ("Typed.scala", "Product.run"),
                    ]
                );
            },
        );
    }

    #[test]
    fn scala_top_level_typed_receivers_obey_file_scope() {
        check(
            &[
                (
                    "Local.scala",
                    r#"
                    package local
                    class Product extends Thread
                    def parameter(p: Product): Unit = p.run()
                    def make(): Product = new Product()
                    def factory(): Unit = make().run()
                    def assigned(): Unit = { val p: Product = make(); p.run() }
                    "#,
                ),
                (
                    "Remote.scala",
                    "package remote\nclass Product { def run(): Unit = () }",
                ),
                (
                    "Imported.scala",
                    r#"
                    package local
                    import remote.Product
                    def imported(p: Product): Unit = p.run()
                    "#,
                ),
            ],
            |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")),
                    [("imported", "Product.run")]
                );
            },
        );
    }

    #[test]
    fn scala_typed_receivers_use_scope_before_methods() {
        let mut files = [
            ("a/Local.scala", "package a\nclass Product extends Thread"),
            (
                "b/Real.scala",
                "package b\nclass Product { def run(): Unit = () }",
            ),
            (
                "a/Use.scala",
                r#"
                package a
                object Before { def parameter(p: Product) = p.run() }
                import b.Product
                object After {
                    def parameter(p: Product) = p.run()
                    def make(): Product = new Product()
                    def factory() = make().run()
                }
                "#,
            ),
            (
                "a/Missing.scala",
                "package a\nimport missing.Product\nobject Missing { def use(p: Product) = p.run() }",
            ),
        ];
        for _ in 0..2 {
            check(&files, |rows| {
                assert_eq!(
                    call_pairs(rows, |r| r.to_id.ends_with("Product.run")),
                    [
                        ("After.factory", "Product.run"),
                        ("After.parameter", "Product.run"),
                    ]
                );
            });
            files.reverse();
        }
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
