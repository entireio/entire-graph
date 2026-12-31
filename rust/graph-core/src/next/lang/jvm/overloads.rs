//! Select among visible Java declarations at one invocation. Parameter
//! identities belong to the declaring file, argument types to the call site.
use super::*;
use java_scopes::{Access, TypeUse};

pub(super) struct Resolver<'s, 'a> {
    pub(super) calls: &'s Calls<'a>,
    pub(super) idx: &'s Index<'a>,
    pub(super) from: &'s Symbol,
}

pub(super) struct Selection<'a> {
    pub(super) target: &'a Symbol,
    pub(super) used_factory: bool,
}

// A type argument belongs to this receiver's view of a declaration. Never
// put the substitution on the shared method or reuse it for another receiver.
type Bindings<'a> = HashMap<(&'a str, usize), Vec<String>>;

#[derive(Default)]
pub(super) struct Candidates<'a> {
    pub(super) methods: Vec<&'a Symbol>,
    pub(super) bindings: Bindings<'a>,
    pub(super) excluded_protected: bool,
}

// A null literal has a known conversion even though it has no named type.
enum Actual {
    Null,
    Named(String),
}

impl<'a> Resolver<'_, 'a> {
    fn declaring_package(&self, symbol: &Symbol) -> &str {
        self.calls
            .type_imports
            .namespace(&symbol.file_path, symbol.source_start_byte)
    }

    // Outside the declaring package, access must come from an enclosing
    // subclass. For an instance method the qualifier must have that same
    // subclass type or a subtype. Static methods have no such restriction.
    fn protected_access(&self, method: &Symbol, qualifier: Option<&str>) -> bool {
        if self.declaring_package(method) == self.declaring_package(self.from) {
            return true;
        }
        let mut scope = self.from.container_id.as_str();
        for _ in 0..32 {
            let Some(owner) = self.idx.declared.java.owners.get(scope) else {
                break;
            };
            if self.idx.extends(scope, &method.container_id)
                && qualifier.is_none_or(|ty| ty == scope || self.idx.extends(ty, scope))
            {
                return true;
            }
            scope = &owner.container_id;
        }
        false
    }

    fn visible(
        &self,
        method: &Symbol,
        receiver: &str,
        same_package: bool,
        site: &Receiver,
    ) -> bool {
        let Some(meta) = self.method(method) else {
            return false;
        };
        match meta.access {
            Access::Public => true,
            Access::Private => {
                // Private members are not inherited. The declaring type and
                // callers nested under its outermost type share access.
                receiver == method.container_id
                    && method.file_path == self.from.file_path
                    && meta.nest.is_some()
                    && self
                        .method(self.from)
                        .is_some_and(|caller| caller.nest == meta.nest)
            }
            Access::Protected => {
                // Lookup starts in the parent for super, but the instance is this.
                let instance = if matches!(site, Receiver::Super) {
                    self.from.container_id.as_str()
                } else {
                    receiver
                };
                self.protected_access(method, (!meta.is_static).then_some(instance))
            }
            Access::Package => {
                same_package || self.idx.interfaces.contains(method.container_id.as_str())
            }
        }
    }

    fn identity(&self, origin: &Symbol, ty: &str) -> String {
        let base = ty.trim_end_matches("[]");
        // Preserve qualified platform names even if a workspace type has
        // the same leaf name. Resolve a simple name in its declaring file
        // before applying implicit java.lang imports.
        let id = if base.starts_with("java.") {
            base
        } else if let Some(id) = self.calls.java_type(origin, base) {
            id
        } else if let Some(import) = self.facts(origin).and_then(|f| f.imports.get(base)) {
            import
        } else {
            java_lang(base).unwrap_or(base)
        };
        format!("{id}{}", &ty[base.len()..])
    }

    fn parameter_type(&self, origin: &Symbol, ty: &TypeUse, bindings: &Bindings<'_>) -> String {
        if let Some((owner, index)) = ty.parameter {
            if let Some(actual) = bindings
                .get(&(origin.file_path.as_str(), owner))
                .and_then(|args| args.get(index))
                .filter(|arg| !arg.is_empty())
            {
                let base = ty.erased.trim_end_matches("[]");
                return format!("{actual}{}", &ty.erased[base.len()..]);
            }
        }
        self.identity(origin, &ty.erased)
    }

    // Follow the resolved hierarchy, looking up the argument in the file
    // that supplied it. A subinterface can forward or reorder its parameters.
    fn bind_super(&self, child: &str, parent: &str, bindings: &mut Bindings<'a>) {
        let owners = &self.idx.declared.java.owners;
        let Some((&from, &to)) = owners.get(child).zip(owners.get(parent)) else {
            return;
        };
        let Some(bases) = self
            .facts(from)
            .and_then(|f| f.supertypes.get(&from.source_start_byte))
        else {
            return;
        };
        let Some(base) = bases
            .iter()
            .find(|base| self.calls.java_type(from, &base.name) == Some(parent))
        else {
            return;
        };
        let args = base
            .arguments
            .iter()
            .map(|ty| self.parameter_type(from, ty, bindings))
            .collect();
        bindings.insert((&to.file_path, to.source_start_byte), args);
    }

    pub(super) fn same_signature(&self, a: &Symbol, b: &Symbol, bindings: &Bindings<'_>) -> bool {
        let Some((left, right)) = self.method(a).zip(self.method(b)) else {
            return false;
        };
        left.types.len() == right.types.len()
            && left.types.iter().zip(&right.types).all(|(x, y)| {
                if a.file_path == b.file_path && x == y {
                    return true;
                }
                self.parameter_type(a, x, bindings) == self.parameter_type(b, y, bindings)
            })
    }

    // An override hides just one inherited signature. A same-named method
    // of a different arity does not hide an interface default.
    pub(super) fn candidates(&self, receiver: &str, name: &str, site: &Receiver) -> Candidates<'a> {
        let java = &self.idx.declared.java;
        let mut candidates = Candidates::default();
        let Candidates {
            methods,
            bindings,
            excluded_protected,
        } = &mut candidates;
        let mut interfaces = Vec::new();
        let mut owner = receiver;
        let mut same_package = true;
        for depth in 0..32 {
            if self.idx.interfaces.contains(owner) {
                interfaces.push((owner, depth));
                break;
            }
            same_package &= java
                .owners
                .get(owner)
                .is_some_and(|o| self.declaring_package(o) == self.declaring_package(self.from));
            for method in self.named_methods(owner, name) {
                if !self.visible(method, receiver, same_package, site) {
                    *excluded_protected |= self
                        .method(method)
                        .is_some_and(|m| matches!(m.access, Access::Protected));
                    continue;
                }
                if !methods.iter().any(|prev| {
                    prev.container_id != owner && self.same_signature(prev, method, bindings)
                }) {
                    methods.push(method);
                }
            }
            for &base in self.idx.supers.get(owner).into_iter().flatten() {
                if self.idx.interfaces.contains(base) {
                    self.bind_super(owner, base, bindings);
                    interfaces.push((base, depth + 1));
                }
            }
            let Some(parent) = self.idx.parent.get(owner) else {
                break;
            };
            self.bind_super(owner, parent, bindings);
            owner = parent;
        }
        if interfaces.is_empty() {
            return candidates;
        }
        let mut seen = HashSet::new();
        let mut inherited = Vec::new();
        while let Some((id, depth)) = interfaces.pop() {
            if depth > 32 || !seen.insert(id) {
                continue;
            }
            for method in self.named_methods(id, name) {
                if self.visible(method, receiver, true, site)
                    && (id == receiver || self.method(method).is_some_and(|m| !m.is_static))
                    && !methods
                        .iter()
                        .any(|m| self.same_signature(m, method, bindings))
                {
                    inherited.push(method);
                }
            }
            for &base in self.idx.supers.get(id).into_iter().flatten() {
                self.bind_super(id, base, bindings);
                interfaces.push((base, depth + 1));
            }
        }
        // Classes inherit abstract interface signatures as well as defaults.
        // A more specific redeclaration hides either kind of method.
        for &method in &inherited {
            if !inherited.iter().any(|other| {
                other.container_id != method.container_id
                    && self.idx.extends(&other.container_id, &method.container_id)
                    && self.same_signature(other, method, bindings)
            }) {
                methods.push(method);
            }
        }
        candidates
    }

    // Resolve only the nested invocation's result, without recursively
    // evaluating its arguments. All visible overloads of the right arity
    // must agree. An erased type variable is not a concrete return type.
    fn qualified_result(&self, site: usize) -> Option<String> {
        let facts = self.facts(self.from)?;
        let caller = facts.methods.get(&self.from.source_start_byte)?;
        let i = caller
            .calls
            .binary_search_by_key(&site, |c| c.name.start)
            .ok()?;
        let call = &caller.calls[i];
        let label = facts.label(self.calls.source, call)?;
        let name = std::str::from_utf8(self.calls.source.content.get(call.name.clone())?).ok()?;
        let count = call.arguments.len();
        if let Receiver::Parameter(ty) | Receiver::Variable(ty) | Receiver::Cast(ty) =
            &call.receiver
        {
            if let Some(result) =
                platform_result(&self.identity(self.from, facts.spelling(*ty)), name, count)
            {
                return Some(result.into());
            }
        }
        let (owner, static_only) = match &call.receiver {
            Receiver::Name if !caller.anonymous && self.field_type(label).is_none() => {
                (self.calls.java_type(self.from, label)?, true)
            }
            Receiver::Variable(ty)
            | Receiver::Parameter(ty)
            | Receiver::Cast(ty)
            | Receiver::Constructed(ty) => {
                (self.calls.java_type(self.from, facts.spelling(*ty))?, false)
            }
            _ => return None,
        };
        let mut result = None;
        for candidate in self.candidates(owner, name, &call.receiver).methods {
            let d = self.method(candidate)?;
            if static_only && !d.is_static
                || d.types.len() != count && !(d.spread && count + 1 >= d.types.len())
            {
                continue;
            }
            if d.variable_result || d.result.is_empty() {
                return None;
            }
            let ty = self.identity(candidate, &d.result);
            if result.as_ref().is_some_and(|other| other != &ty) {
                return None;
            }
            result = Some(ty);
        }
        result
    }

    fn argument_type(&self, arg: &Argument) -> Option<Actual> {
        let ty = match arg {
            Argument::Unknown => return None,
            Argument::QualifiedResult(site) => self.qualified_result(*site)?,
            Argument::StringResult => "java.lang.String".into(),
            Argument::Null => return Some(Actual::Null),
            Argument::Type(ty) => self.identity(self.from, self.facts(self.from)?.spelling(*ty)),
            Argument::Signed(value) => {
                let Actual::Named(ty) = self.argument_type(value)? else {
                    return None;
                };
                match unboxed(&ty).unwrap_or(&ty) {
                    "byte" | "char" | "short" => "int".into(),
                    n @ ("int" | "long" | "float" | "double") => n.into(),
                    _ => return None,
                }
            }
            Argument::Field(name) => {
                let (field, ty) = self.field_type(self.facts(self.from)?.spelling(*name))?;
                self.identity(field, ty)
            }
            Argument::Factory(name, arity) => {
                let name = self.facts(self.from)?.spelling(*name);
                let mut methods = self
                    .candidates(&self.from.container_id, name, &Receiver::Implicit)
                    .methods
                    .into_iter()
                    .filter_map(|m| Some((m, self.method(m)?)))
                    .filter(|(_, d)| !d.spread && d.types.len() == *arity);
                let (factory, meta) = methods.next()?;
                (methods.next().is_none() && !meta.result.is_empty())
                    .then(|| self.identity(factory, &meta.result))?
            }
        };
        Some(Actual::Named(ty))
    }

    pub(super) fn select(&self, call: &Call, candidates: &Candidates<'a>) -> Option<Selection<'a>> {
        // The production resolver treats nested qualified results as opaque.
        if !crate::next::use_family("Java") {
            return self.select_with_results(call, candidates, false);
        }
        let selected = self.select_with_results(call, candidates, true);
        if selected.is_some() || candidates.methods.len() < 2 {
            return selected;
        }
        // A nested result can rule out the fixed-arity Object[] form.
        // Preserve a unique String, Object... target only when ignoring
        // the result restores the fixed-arity choice. A literal or declared
        // argument must retain its usual conversion and specificity.
        if matches!(
            call.arguments.as_ref(),
            [_, Argument::QualifiedResult(_) | Argument::StringResult]
        ) {
            let fallback = self.select_with_results(call, candidates, false)?;
            let method = self.method(fallback.target)?;
            if let [first, rest] = &method.types[..] {
                if method.spread
                    && self.parameter_type(fallback.target, first, &candidates.bindings)
                        == "java.lang.String"
                    && self.parameter_type(fallback.target, rest, &candidates.bindings)
                        == "java.lang.Object[]"
                {
                    return Some(fallback);
                }
            }
        }
        // Phase 1 preserves two unresolved overload cases. Retry with the
        // previous opaque argument only when the qualified result prevented
        // selection. A successful typed choice always takes precedence.
        let retry = match call.arguments.as_ref() {
            [Argument::QualifiedResult(_), _, ..] => {
                let first = candidates.methods[0];
                let head = self.method(first)?.types.first()?;
                candidates.methods.iter().any(|m| {
                    m.container_id != first.container_id
                        && self
                            .method(m)
                            .is_some_and(|d| !d.spread && d.types.first() == Some(head))
                })
            }
            [Argument::Unknown, _, .., Argument::QualifiedResult(_)] => candidates
                .methods
                .iter()
                .all(|m| self.method(m).is_some_and(|d| d.spread)),
            _ => false,
        };
        retry.then(|| self.select_with_results(call, candidates, false))?
    }

    fn select_with_results(
        &self,
        call: &Call,
        candidates: &Candidates<'a>,
        use_results: bool,
    ) -> Option<Selection<'a>> {
        let count = call.arguments.len();
        let mut choices = Vec::new();
        for &method in &candidates.methods {
            let d = self.method(method)?;
            if d.types.len() == count || d.spread && count + 1 >= d.types.len() {
                choices.push((method, d));
            }
        }
        match choices[..] {
            [] => return None,
            // Even a sole candidate can require an impossible null-to-primitive
            // conversion. A varargs array, however, can itself receive null.
            [(target, _)] if !call.arguments.iter().any(|a| matches!(a, Argument::Null)) => {
                return Some(Selection {
                    target,
                    used_factory: false,
                });
            }
            _ => {}
        }
        let types: Vec<_> = call
            .arguments
            .iter()
            .map(|a| match a {
                Argument::QualifiedResult(_) | Argument::StringResult if !use_results => None,
                _ => self.argument_type(a),
            })
            .collect();
        let used_factory = call.arguments.iter().zip(&types).any(|(arg, ty)| {
            matches!(arg, Argument::Factory(..) | Argument::QualifiedResult(_)) && ty.is_some()
        });
        let mut signatures: Vec<_> = choices
            .iter()
            .map(|&(method, d)| {
                let params: Vec<_> = d
                    .types
                    .iter()
                    .map(|t| self.parameter_type(method, t, &candidates.bindings))
                    .collect();
                (method, d.spread, params)
            })
            .collect();
        // Fixed arity takes precedence, first with widening alone, then
        // with boxing or unboxing. Only the last phase expands varargs.
        // Unknown arguments cannot break a tie between signatures.
        let mut earlier: Option<&Symbol> = None;
        for phase in [Phase::Strict, Phase::Loose, Phase::Variable] {
            let mut applicable = Vec::new();
            let mut uncertain = Vec::new();
            for (method, spread, params) in &mut signatures {
                if phase == Phase::Variable {
                    if !*spread {
                        continue;
                    }
                    // Compare one more element for specificity, even when
                    // the fixed prefix consumed every supplied argument.
                    let array = params.pop()?;
                    params.resize(count + 1, array.strip_suffix("[]")?.to_owned());
                } else if params.len() != count {
                    continue;
                }
                let mut conversion = Conversion::Proven;
                for (ty, param) in types.iter().zip(params.iter()) {
                    if let Some(ty) = ty {
                        conversion = conversion.min(self.applicable(ty, param, phase));
                        if conversion == Conversion::Impossible {
                            break;
                        }
                    }
                }
                match conversion {
                    Conversion::Proven => applicable.push((*method, params.as_slice())),
                    Conversion::Unknown => uncertain.push((*method, params.as_slice())),
                    Conversion::Impossible => {}
                }
            }
            if applicable.is_empty() {
                // Any of these could win before a later phase is reached.
                // Only a single declaration can survive by elimination.
                for (method, _) in uncertain {
                    if earlier.is_some_and(|prior| prior.id != method.id) {
                        return None;
                    }
                    earlier = Some(method);
                }
                continue;
            }
            // A proven candidate must also beat every possible rival in
            // this phase. An earlier phase takes priority over specificity.
            let mut best = applicable.iter().filter(|(method, params)| {
                applicable.iter().chain(&uncertain).all(|(other, alt)| {
                    method.id == other.id || self.more_specific(params, alt, &types, phase)
                })
            });
            let (target, _) = best.next()?;
            if best.next().is_some() || earlier.is_some_and(|prior| prior.id != target.id) {
                return None;
            }
            return Some(Selection {
                target,
                used_factory,
            });
        }
        earlier.map(|target| Selection {
            target,
            used_factory,
        })
    }

    fn more_specific(
        &self,
        params: &[String],
        other: &[String],
        types: &[Option<Actual>],
        phase: Phase,
    ) -> bool {
        params.iter().zip(other).enumerate().all(|(i, (a, b))| {
            if a == b {
                return true;
            }
            match types.get(i) {
                Some(None) => false,
                // If the rival can apply without boxing this argument,
                // an identity match is at least as specific either way.
                Some(Some(Actual::Named(ty)))
                    if ty == a
                        && (phase == Phase::Strict || boxed(a).is_none() && boxed(b).is_none()) =>
                {
                    true
                }
                _ => self.assignable(a, b) == Conversion::Proven,
            }
        })
    }

    fn applicable(&self, actual: &Actual, formal: &str, phase: Phase) -> Conversion {
        let Actual::Named(actual) = actual else {
            return if formal.is_empty() {
                Conversion::Unknown
            } else {
                Conversion::from(boxed(formal).is_none())
            };
        };
        let direct = self.assignable(actual, formal);
        if phase == Phase::Strict || direct == Conversion::Proven {
            return direct;
        }
        boxed(actual)
            .or_else(|| unboxed(actual))
            .map_or(direct, |ty| direct.max(self.assignable(ty, formal)))
    }

    // Specificity compares the formal types without boxing, even when
    // argument conversion required a loose invocation.
    fn assignable(&self, mut actual: &str, mut formal: &str) -> Conversion {
        // Reference arrays are covariant one dimension at a time. Primitive
        // components require identity, including inside nested arrays.
        while let (Some(a), Some(b)) = (actual.strip_suffix("[]"), formal.strip_suffix("[]")) {
            if boxed(a).is_some() || boxed(b).is_some() {
                return Conversion::from(a == b);
            }
            (actual, formal) = (a, b);
        }
        if actual == formal {
            return Conversion::Proven;
        }
        if actual.is_empty() || formal.is_empty() {
            return Conversion::Unknown;
        }
        if actual.ends_with("[]") {
            return Conversion::from(matches!(
                formal,
                "java.lang.Object" | "java.lang.Cloneable" | "java.io.Serializable"
            ));
        }
        if formal.ends_with("[]") {
            return Conversion::Impossible;
        }
        // A known collection class also rules out the other interface.
        if let Some(interface) = platform_collection(actual) {
            match formal {
                "java.util.List" | "java.util.Set" => return Conversion::from(formal == interface),
                "java.util.Collection"
                | "java.lang.Iterable"
                | "java.lang.Cloneable"
                | "java.io.Serializable" => return Conversion::Proven,
                _ => {}
            }
        }
        Conversion::from(match actual {
            "byte" => matches!(formal, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(formal, "int" | "long" | "float" | "double"),
            "int" => matches!(formal, "long" | "float" | "double"),
            "long" => matches!(formal, "float" | "double"),
            "float" => formal == "double",
            "boolean" | "double" => false,
            _ if formal == "java.lang.Object" || platform_supertype(actual, formal) => true,
            _ if boxed(formal).is_some()
                || actual == "java.lang.Object"
                || formal == "java.lang.String"
                || unboxed(formal).is_some() =>
            {
                false
            }
            _ if self.idx.extends(actual, formal) => true,
            _ if self.idx.declared.java.owners.contains_key(formal)
                && (actual.starts_with("java.")
                    || self.idx.declared.java.owners.contains_key(actual)) =>
            {
                false
            }
            _ => return Conversion::Unknown,
        })
    }
}

// The weakest argument determines applicability. For a loose invocation
// either a direct or a boxed conversion suffices.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Conversion {
    Impossible,
    Unknown,
    Proven,
}

impl From<bool> for Conversion {
    fn from(allowed: bool) -> Self {
        if allowed {
            Self::Proven
        } else {
            Self::Impossible
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Strict,
    Loose,
    Variable,
}

const WRAPPERS: [(&str, &str); 8] = [
    ("byte", "java.lang.Byte"),
    ("short", "java.lang.Short"),
    ("int", "java.lang.Integer"),
    ("long", "java.lang.Long"),
    ("float", "java.lang.Float"),
    ("double", "java.lang.Double"),
    ("boolean", "java.lang.Boolean"),
    ("char", "java.lang.Character"),
];

fn boxed(ty: &str) -> Option<&'static str> {
    WRAPPERS
        .iter()
        .find_map(|&(primitive, class)| (ty == primitive).then_some(class))
}

fn unboxed(ty: &str) -> Option<&'static str> {
    WRAPPERS
        .iter()
        .find_map(|&(primitive, class)| (ty == class).then_some(primitive))
}

fn java_lang(name: &str) -> Option<&'static str> {
    WRAPPERS
        .iter()
        .map(|&(_, class)| class)
        .chain([
            "java.lang.String",
            "java.lang.StringBuilder",
            "java.lang.Cloneable",
            "java.lang.Exception",
            "java.lang.Throwable",
            "java.lang.Object",
            "java.lang.Number",
            "java.lang.CharSequence",
            "java.lang.Comparable",
            "java.lang.Iterable",
        ])
        .find(|class| class.strip_prefix("java.lang.") == Some(name))
}

// These signatures are fixed by the JDK. Only use the resolved receiver
// identity so an imported or local class named Number retains its own methods.
fn platform_result(receiver: &str, method: &str, count: usize) -> Option<&'static str> {
    let number = receiver == "java.lang.Number" || platform_supertype(receiver, "java.lang.Number");
    if number && count == 0 {
        return match method {
            "byteValue" => Some("byte"),
            "shortValue" => Some("short"),
            "intValue" => Some("int"),
            "longValue" => Some("long"),
            "floatValue" => Some("float"),
            "doubleValue" => Some("double"),
            _ => None,
        };
    }
    if method != "get" {
        return None;
    }
    match (
        receiver.strip_prefix("java.util.concurrent.atomic.")?,
        count,
    ) {
        ("AtomicBoolean", 0) => Some("boolean"),
        ("AtomicInteger", 0) | ("AtomicIntegerArray", 1) => Some("int"),
        ("AtomicLong", 0) | ("AtomicLongArray", 1) => Some("long"),
        _ => None,
    }
}

// These relationships also hold when platform declarations are absent
// from the workspace. Do not infer them from a user-defined simple name.
fn platform_supertype(actual: &str, formal: &str) -> bool {
    match formal {
        "java.lang.Number" => unboxed(actual).is_some_and(|ty| !matches!(ty, "char" | "boolean")),
        "java.lang.CharSequence" => {
            matches!(actual, "java.lang.String" | "java.lang.StringBuilder")
        }
        "java.lang.Comparable" => {
            matches!(actual, "java.lang.String" | "java.lang.StringBuilder")
                || unboxed(actual).is_some()
        }
        "java.io.InputStream" => actual == "java.io.FileInputStream",
        "java.lang.Exception" => matches!(actual, "java.io.IOException" | "java.sql.SQLException"),
        "java.lang.Throwable" => matches!(
            actual,
            "java.io.IOException" | "java.sql.SQLException" | "java.lang.Exception"
        ),
        "java.io.Serializable" => {
            matches!(
                actual,
                "java.lang.String"
                    | "java.lang.StringBuilder"
                    | "java.lang.Number"
                    | "java.io.IOException"
                    | "java.sql.SQLException"
                    | "java.lang.Exception"
                    | "java.lang.Throwable"
            ) || unboxed(actual).is_some()
        }
        "java.util.Collection" | "java.lang.Iterable" => {
            matches!(
                actual,
                "java.util.Collection" | "java.util.List" | "java.util.Set"
            )
        }
        _ => false,
    }
}

fn platform_collection(ty: &str) -> Option<&'static str> {
    match ty {
        "java.util.ArrayList" | "java.util.LinkedList" => Some("java.util.List"),
        "java.util.HashSet" => Some("java.util.Set"),
        _ => None,
    }
}

#[test]
fn java_qualified_factory_arguments_require_concrete_results() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Use.java".into(),
            path: "Use.java".into(),
            language: "Java".into(),
            content: br#"class Token {}
class Sub extends Token {}
class Factory {
    static Token create(String s) { return null; }
    static Token create(int n) { return null; }
    static <T extends Token> T infer() { return null; }
}
class Use {
    void consume(Token token) {}
    void consume(Sub token) {}
    void resolved() { consume(Factory.create(1)); }
    void generic() { consume(Factory.infer()); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && matches!(lines.get(&r.to_id), Some(9 | 10)) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    assert_eq!(pairs, [(11, 9)]);
}

#[test]
fn java_factory_stamp_tracks_type_variables_with_the_same_erasure() {
    let stamp = |result: &str, body: &str| {
        // Project directly so this test works with the default route off.
        let mut file = File {
            id: "file:Factory.java".into(),
            path: "Factory.java".into(),
            language: "Java".into(),
            content: format!(
                "class Factory {{ static <T extends Token> {result} make() {{ {body} }} }}"
            )
            .into_bytes(),
            ..Default::default()
        };
        let (_, java) = crate::syntax::families::lookup("Java").expect("Java backend");
        let mut tree = None;
        java.declarations(&mut file, true, false, Some(&mut tree));
        java.project(&mut file, &tree.expect("Java tree"), false);
        crate::edges::jvm_stamp(&file).expect("Java projection")
    };
    let bound = stamp("Token", "return null;");
    assert_eq!(bound, stamp("Token", "throw new Error();"));
    assert_ne!(bound, stamp("T", "return null;"));
}

#[test]
fn java_nested_string_argument_keeps_format_varargs_overload() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Example.java".into(),
            path: "Example.java".into(),
            language: "Java".into(),
            content: br#"class Sink {
    void write(String format, Object... args) {}
    void write(Throwable cause, String format, Object... args) {}
}
class E {
    String key() { return "k"; }
    void send(Sink sink, E row) { sink.write("key=%s", row.key()); }
    void failure(Sink sink, Throwable cause, E row) { sink.write(cause, "key=%s", row.key()); }
    void text(Sink sink, Object row) { sink.write("key=%s", row.toString()); }
    void choice(Sink sink, boolean flag) { sink.write("key=%s", flag ? "a" : "b"); }
    void concat(Sink sink, E row) { sink.write("key="+"%s", row.key()); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && matches!(lines.get(&r.to_id), Some(2..=3)) {
                pairs.push((lines[&r.from_id], lines[&r.to_id], r.confidence));
            }
        },
        None,
    );
    pairs.sort_by_key(|pair| pair.0);
    assert_eq!(
        pairs,
        [
            (7, 2, 0.83),
            (8, 3, 0.78),
            (9, 2, 0.83),
            (10, 2, 0.83),
            (11, 2, 0.83)
        ]
    );
}
