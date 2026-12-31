//! Kotlin bindings that shadow a type name. Inside its scope a parameter,
//! local, destructured name, loop variable, caught exception, `when`
//! subject or lambda parameter named like an object or class is that
//! variable, never the type it spells. Every scope is the one the syntax
//! tree gives the binding. Only names that are also the receiver of a call
//! and name a type or bind a block-local class need scoped inference.
use super::*;
use crate::syntax::kotlin_members::{Binding, Facts, Init, Kind, LocalClassifier};
use variables::{Shadow, Shadows, Types};

// A type resolved at a factory's declaration (a declaration id) came from a
// call; any other was written in the binding's own scope.
fn provenance(ty: &str) -> Source {
    if ty.contains(':') {
        Source::Factory
    } else {
        Source::Local
    }
}

/// The bindings of a file whose scope overlaps the block at `offset` of
/// length `len`: those of the function itself and of the functions around
/// it, whose locals a local function sees.
pub(in crate::edges::full_calls) fn visible(
    facts: &Facts,
    offset: usize,
    len: usize,
) -> Vec<&Binding> {
    facts
        .bindings
        .iter()
        .filter(|b| b.scope.0 < offset + len && offset < b.scope.1)
        .collect()
}

pub(in crate::edges::full_calls) fn shadows(
    from: &Symbol,
    file: &File,
    block: &str,
    // The file byte where `block` starts, the syntax-tree bindings visible
    // in it (see `visible`), and the start byte of the innermost class
    // declaring the function, if any.
    offset: usize,
    bindings: &[&Binding],
    class: Option<usize>,
    methods: &Types,
    properties: &Types,
    names_type: impl Fn(&str) -> bool,
    // The type a call produces (see `Calls::kotlin_call_type`), and the
    // declaration id a type spelled at a file byte names there. Every type a
    // binding spells is read where the binding is declared, so a function
    // that captures it never rebinds it to a type parameter of its own.
    call: &dyn Fn(Option<&str>, &str) -> String,
    declared: &dyn Fn(&str, usize) -> String,
    // A type spelled at a file byte, read through the type parameters
    // visible there (a bound, or empty when unbounded).
    scoped: &dyn Fn(&str, usize) -> String,
) -> Shadows {
    // A receiver, or a value invoked, as in `Fallback().icon()` or a bare
    // `Fallback()`.
    let receivers: HashSet<&str> = re!(r"\b([A-Za-z_]\w*)\s*(?:\(|\?\.|!!\.|\.)")
        .captures_iter(block)
        .filter_map(|c| Some(c.get(1)?.as_str()))
        .collect();
    let local_names: HashSet<_> = bindings
        .iter()
        .filter(|b| b.local_classifier.is_some())
        .map(|b| b.name.as_str())
        .collect();
    let receivers: HashSet<&str> = receivers
        .into_iter()
        .filter(|n| names_type(n) || local_names.contains(n))
        .collect();
    let mut out = Shadows::new();
    if receivers.is_empty() {
        return out;
    }
    let len = block.len();
    let mut add = |name: &str, ty: &str, range: std::ops::Range<usize>, source| {
        if receivers.contains(name) && range.start < range.end {
            out.entry(name.to_owned()).or_default().push(Shadow {
                range,
                ty: ty.to_owned(),
                source,
                rust: None,
            });
        }
    };
    // The function's parameters, as its signature spells them, cover the
    // whole body, with or without a tree.
    let params = signature::kotlin_parameters(signature::parameter_list(&from.signature));
    // A binding declared outside the class around the function, captured
    // by a local class, ranks below that class's members: Kotlin reads the
    // function's own scopes, then the class, then the enclosing function.
    // At a byte before the class, neither the class's members nor the
    // function's parameters are in scope.
    let before_class = |at: usize| class.is_some_and(|c| at < c);
    let outside = |b: &Binding| before_class(b.at);
    // The innermost binding of `name` visible at file byte `at`: the latest
    // declared of those whose tree scope contains it, inside the class or
    // (`captured`) outside it.
    let innermost = |name: &str, at: usize, functions: bool, captured: bool| {
        bindings
            .iter()
            .filter(|b| {
                b.name == name
                    && b.scope.0 <= at
                    && at < b.scope.1
                    && (functions || b.kind != Kind::LocalFunction)
                    && outside(b) == captured
            })
            .max_by_key(|b| (b.scope.0, b.at))
    };
    let typed = |b: &Binding| match (&b.ty, &b.init) {
        (Some(ty), _) => scoped(ty, b.at),
        (None, Init::Constructor(n)) => n.clone(),
        _ => String::new(),
    };
    // A bare name is the innermost value of that name visible here (its
    // annotation or the class it constructs, else unknown), then a
    // parameter, then a class property, then a value captured from outside
    // the class; with none of these it names the object of that name.
    // Read outside the class, only what is visible there counts.
    let value = |name: &str, at: usize| -> Option<String> {
        if before_class(at) {
            return innermost(name, at, false, true).map(|b| typed(b));
        }
        if let Some(b) = innermost(name, at, false, false) {
            return Some(typed(b));
        }
        params
            .iter()
            .find(|p| p.1 == name)
            .map(|p| p.2.to_owned())
            .or_else(|| properties.get(name).map(|(t, _)| t.clone()))
            .or_else(|| innermost(name, at, false, true).map(|b| typed(b)))
    };
    // The type of a local under the fail-safe rule, read from its own
    // declaration in the syntax tree: its annotation; the class a
    // constructor call builds; the type of the value a bare name refers to;
    // or, for exactly one call, its function's declared return type, the
    // function looked up in Kotlin's scope order (a local function of an
    // enclosing block declared before the call, innermost first, decides
    // even without a return type; then members, imports and the package).
    // Anything else is unknown: shadowed, with no edge.
    let local_type = |b: &Binding| -> String {
        if let Some(ty) = &b.ty {
            return scoped(ty, b.at);
        }
        match &b.init {
            Init::Constructor(name) => name.clone(),
            Init::Reference { name, qualified } => (!qualified)
                .then(|| value(name, b.at))
                .flatten()
                .unwrap_or_else(|| name.clone()),
            Init::Call {
                receiver: None,
                name,
            } => match innermost(name, b.at, true, false)
                .or_else(|| innermost(name, b.at, true, true))
            {
                // A local function: its declared return type, read where
                // the function is declared, or unknown.
                Some(f) if f.kind == Kind::LocalFunction => {
                    f.ty.as_deref()
                        .map(|ty| declared(ty, f.at))
                        .unwrap_or_default()
                }
                // `make()` invoking a value named `make`.
                Some(_) => String::new(),
                // Outside the class around the function, its members are
                // not in scope: what the call names there is not known.
                None if before_class(b.at) => String::new(),
                None if params.iter().any(|p| p.1 == name) => String::new(),
                None => call(None, name),
            },
            Init::Call {
                receiver: Some(r),
                name,
            } => match value(r, b.at)
                .or_else(|| r.starts_with(char::is_uppercase).then(|| r.clone()))
            {
                Some(owner) if !owner.is_empty() => call(Some(&owner), name),
                _ => String::new(),
            },
            Init::None | Init::Unknown => String::new(),
        }
    };
    let shadow = |b: &Binding| -> Option<(String, std::ops::Range<usize>, Source)> {
        let range = b.scope.0.max(offset).saturating_sub(offset)
            ..b.scope.1.min(offset + len).saturating_sub(offset);
        if let Some(LocalClassifier::Class(at)) =
            b.local_classifier.filter(|_| b.kind != Kind::LocalFunction)
        {
            // The declaration inside this block hides an import even when
            // the inventory could not represent its class.
            let name = b.classifier()?;
            let ty = file
                .symbols
                .iter()
                .filter(|s| {
                    is_type(s)
                        && s.name == name
                        && s.source_start_byte <= at
                        && at < s.source_end_byte
                })
                .max_by_key(|s| s.source_start_byte)
                .map(|s| s.id.clone())
                .unwrap_or_default();
            let source = if b.kind == Kind::Parameter {
                Source::Parameter
            } else {
                Source::Local
            };
            return Some((ty, range, source));
        }
        let annotated = || {
            b.ty.as_deref()
                .map_or_else(String::new, |t| scoped(t, b.at))
        };
        Some(match b.kind {
            Kind::Parameter => (annotated(), range, Source::Parameter),
            Kind::Local | Kind::Subject => {
                let ty = local_type(b);
                let source = provenance(&ty);
                (ty, range, source)
            }
            // The callback a trailing lambda is passed to can type its
            // parameter.
            Kind::Lambda if b.ty.is_none() => {
                let inferred = methods
                    .get(b.name.as_str())
                    .filter(|(_, s)| matches!(s, Source::Local))
                    .map_or_else(String::new, |(t, _)| t.clone());
                (inferred, range, Source::Local)
            }
            Kind::Destructured | Kind::Lambda | Kind::Loop | Kind::Catch => {
                (annotated(), range, Source::Local)
            }
            // A local function is called, never a receiver.
            Kind::LocalFunction => return None,
        })
    };
    // Installed in Kotlin's order, the later taking precedence where both
    // cover a byte: bindings captured from outside the class, the class's
    // properties (own or inherited, over the whole body), the signature's
    // parameters, then what the function itself binds.
    for b in bindings.iter().filter(|b| outside(b)) {
        if let Some((ty, range, source)) = shadow(b) {
            add(&b.name, &ty, range, source);
        }
    }
    for (name, (ty, _)) in properties {
        add(name, ty, 0..len, Source::Property);
    }
    for &(_, name, ty) in &params {
        add(name, ty, 0..len, Source::Parameter);
    }
    for b in bindings.iter().filter(|b| !outside(b)) {
        if let Some((ty, range, source)) = shadow(b) {
            add(&b.name, &ty, range, source);
        }
    }
    for entries in out.values_mut() {
        entries.sort_by_key(|s| s.range.start);
    }
    out
}
