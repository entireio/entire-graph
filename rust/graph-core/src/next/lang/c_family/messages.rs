//! Objective-C message sends, bound by receiver and full selector.
//!
//! The syntax tree supplies each send's receiver and selector. A send to a
//! class name binds to that class's class method (`+`), a send to a variable
//! or parameter declared as a pointer to a class binds to the instance method
//! (`-`), and a send to `self` binds on the side of the enclosing method. Any
//! other receiver, or a selector that more than one method could answer,
//! gets no edge.
use super::*;
use crate::syntax::objc::{Facts, Receiver};
#[path = "cpp_messages.rs"]
mod objcpp;

type ExternalFunction<'a> = (
    &'a Symbol,
    Option<&'a crate::syntax::c_family::objcpp::Parameters>,
);

/// Objective-C methods by qualified name (`Class.selector`), the class names,
/// and each class's superclasses.
#[derive(Default)]
pub(super) struct Methods<'a> {
    methods: HashMap<&'a str, Vec<&'a Symbol>>,
    // Externally visible Objective-C++ functions for callers with a prototype.
    functions: HashMap<&'a str, Vec<ExternalFunction<'a>>>,
    // `@objc` Swift methods by `Class.selector`, with the Objective-C
    // selector and side their syntax tree gives.
    swift: HashMap<String, Vec<(&'a Symbol, bool)>>,
    classes: HashSet<&'a str>,
    // A header can carry the public instancetype contract even when the
    // implementation returns plain id. Save it before discarding prototypes.
    factories: HashSet<&'a str>,
    supers: HashMap<&'a str, Vec<&'a str>>,
}

/// Whether a method symbol is a class method. Its signature keeps the `+` or
/// `-` the method was declared with.
fn class_method(s: &Symbol) -> bool {
    s.signature.trim_start().starts_with('+')
}

// Require an explicit class-side instancetype contract. Reject conflicting
// declarations, duplicate implementations and opaque id-only factories.
fn returns_instance<'a>(signatures: impl Iterator<Item = (&'a str, bool)>) -> bool {
    let (mut defined, mut typed) = (false, false);
    for (sig, bodyless) in signatures {
        let Some(sig) = sig.trim_start().strip_prefix('+') else {
            continue;
        };
        if !bodyless && std::mem::replace(&mut defined, true) {
            return false;
        }
        let Some((ret, _)) = sig
            .trim_start()
            .strip_prefix('(')
            .and_then(|s| s.split_once(')'))
        else {
            return false;
        };
        match ret.trim() {
            "instancetype" => typed = true,
            "id" if !bodyless => {}
            _ => return false,
        }
    }
    typed
}

impl<'a> Methods<'a> {
    pub(super) fn new(inv: &'a Inventory, parent: &HashMap<&'a str, &'a str>) -> Self {
        let mut out = Self::default();
        let mut names = HashMap::new();
        let objc = inv
            .files
            .iter()
            .any(|f| f.language == "Objective-C" || f.objcpp.is_some());
        // An extension may precede the class and has no container ID. Map
        // its full Swift owner only when its Objective-C name is unambiguous.
        let swift_files = inv.files.iter().filter(|f| objc && f.language == "Swift");
        let mut exports = HashMap::new();
        for s in swift_files
            .clone()
            .flat_map(|f| &f.symbols)
            .filter(|s| s.kind == "class")
        {
            let exported = crate::edges::swift_exposure::exported_name(s);
            if let Some(name) = exported {
                out.classes.insert(name);
                names.insert(s.id.as_str(), name);
            }
            exports
                .entry(s.qualified_name.as_str())
                .and_modify(|prev| {
                    if *prev != exported {
                        *prev = None;
                    }
                })
                .or_insert(exported);
        }
        for f in swift_files {
            let span = |s: &Symbol| {
                f.content
                    .get(s.source_start_byte..s.source_end_byte)
                    .filter(|decl| !decl.is_empty())
            };
            // Classes whose tree carries `@objcMembers` expose their members.
            let members: HashSet<&str> = f
                .symbols
                .iter()
                .filter(|s| s.kind == "class" && s.signature.contains("@objcMembers"))
                .filter(|s| span(s).is_some_and(crate::syntax::objc::swift_objc_members))
                .map(|s| s.id.as_str())
                .collect();
            for s in f.symbols.iter().filter(|s| s.kind == "method") {
                let implicit = members.contains(s.container_id.as_str());
                if !implicit && !s.signature.contains("@objc") {
                    continue;
                }
                let Some((owner, _)) = s.qualified_name.rsplit_once('.') else {
                    continue;
                };
                // An extension of an Objective-C class has no Swift
                // declaration. Keep its original owner in that case.
                let Some(class) = names
                    .get(s.container_id.as_str())
                    .copied()
                    .or_else(|| exports.get(owner).copied().unwrap_or(Some(owner)))
                else {
                    continue;
                };
                let Some((selector, class_side)) =
                    span(s).and_then(|decl| crate::syntax::objc::swift_selector(decl, implicit))
                else {
                    continue;
                };
                out.swift
                    .entry(format!("{class}.{selector}"))
                    .or_default()
                    .push((s, class_side));
            }
        }
        for f in inv
            .files
            .iter()
            .filter(|f| f.language == "Objective-C" || f.objcpp.is_some())
        {
            if let Some(facts) = &f.objcpp {
                for (child, base) in &facts.superclasses {
                    out.supers.entry(child).or_default().push(base);
                }
            }
            for s in &f.symbols {
                if let Some(facts) = &f.objcpp {
                    if !s.local
                        && s.kind == "function"
                        && facts.exported.contains(&s.source_start_byte)
                    {
                        let parameters = facts.parameters.get(&s.source_start_byte);
                        out.functions
                            .entry(&s.name)
                            .or_default()
                            .push((s, parameters));
                    }
                    if !facts.objc_starts.contains(&s.source_start_byte) {
                        continue;
                    }
                }
                match s.kind.as_str() {
                    "class" => {
                        out.classes.insert(s.name.as_str());
                        names.insert(s.id.as_str(), s.name.as_str());
                    }
                    // A protocol requirement does not declare a class method
                    // target, even if a class shares the protocol's name.
                    "method" if !s.bodyless || names.contains_key(s.container_id.as_str()) => out
                        .methods
                        .entry(s.qualified_name.as_str())
                        .or_default()
                        .push(s),
                    _ => {}
                }
            }
        }
        // Declarations answer sends only when that side has no definition.
        // Keep competing definitions for the usual ambiguity checks.
        let factories =
            crate::next::selected("Objective-C") || crate::next::selected("Objective-C++");
        for (&name, candidates) in &mut out.methods {
            if factories
                && !name.contains(':')
                && returns_instance(
                    candidates
                        .iter()
                        .map(|s| (s.signature.as_str(), s.bodyless)),
                )
            {
                out.factories.insert(name);
            }
            let mut defined = [false; 2];
            for s in candidates.iter().filter(|s| !s.bodyless) {
                defined[usize::from(class_method(s))] = true;
            }
            candidates.retain(|s| !s.bodyless || !defined[usize::from(class_method(s))]);
        }
        for (id, name) in &names {
            if let Some(base) = parent.get(id).and_then(|p| names.get(p)) {
                let supers = out.supers.entry(*name).or_default();
                if !supers.contains(base) {
                    supers.push(base);
                }
            }
        }
        for supers in out.supers.values_mut() {
            supers.sort_unstable();
            supers.dedup();
        }
        out
    }

    /// The method answering `selector` on `class`, or on the nearest
    /// superclass that declares it, on the requested side. Several answers at
    /// the same distance narrow to the one in the caller's file, or to none.
    /// The flag reports an inherited method.
    fn lookup(
        &self,
        class: &str,
        selector: &str,
        class_side: bool,
        file: &str,
    ) -> Option<(&'a Symbol, bool)> {
        let mut level = vec![class];
        let mut seen = HashSet::from([class]);
        for depth in 0..32 {
            let mut found: Vec<&'a Symbol> = level
                .iter()
                .filter_map(|c| self.methods.get(format!("{c}.{selector}").as_str()))
                .flatten()
                .copied()
                .filter(|s| class_method(s) == class_side)
                .collect();
            if found.is_empty() {
                // A Swift method answers only its own full selector.
                found = level
                    .iter()
                    .filter_map(|c| self.swift.get(&format!("{c}.{selector}")))
                    .flatten()
                    .filter(|(_, side)| *side == class_side)
                    .map(|(s, _)| *s)
                    .collect();
            }
            if !found.is_empty() {
                found.sort_unstable_by(|a, b| a.id.cmp(&b.id));
                found.dedup_by(|a, b| a.id == b.id);
                let target = match found[..] {
                    [one] => Some(one),
                    _ => {
                        let mut local = found.iter().filter(|s| s.file_path == file);
                        match (local.next(), local.next()) {
                            (Some(one), None) => Some(*one),
                            _ => None,
                        }
                    }
                };
                return target.map(|s| (s, depth > 0));
            }
            level = level
                .iter()
                .filter_map(|c| self.supers.get(c))
                .flatten()
                .copied()
                .filter(|c| seen.insert(*c))
                .collect();
            if level.is_empty() {
                break;
            }
        }
        None
    }
}

impl Calls<'_> {
    /// The message facts of this source file, parsed on first use. `None`
    /// when the file cannot be parsed in time: its sends then get no edge and
    /// the parse failure is recorded.
    fn objc_facts(&self) -> Option<&Facts> {
        if let Some(facts) = &self.source.objcpp {
            return Some(&facts.objc);
        }
        if let Some(crate::next::Projection::ObjectiveC(facts)) = self.source.projection() {
            return Some(facts);
        }
        self.objc
            .get_or_init(|| {
                let source = String::from_utf8_lossy(&self.source.content);
                match crate::syntax::objc::facts(self.source, &source, self.scope_timeout) {
                    Ok(facts) => Some(facts),
                    Err(mut d) => {
                        d.effect_on_semantic_completeness = "relation-phase scope parse failed; Objective-C message sends in this file get no edge".into();
                        self.scope_failures
                            .borrow_mut()
                            .entry(self.source.path.clone())
                            .or_insert(d);
                        None
                    }
                }
            })
            .as_ref()
    }

    /// Bind each message send inside `range` of `from` by its receiver and
    /// full selector.
    pub(in crate::edges) fn objc_messages(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        range: std::ops::Range<usize>,
        emit: &mut dyn FnMut(Relation),
    ) {
        if is_type(from) || !matches!(from.kind.as_str(), "function" | "method") {
            return;
        }
        let Some(facts) = self.objc_facts() else {
            return;
        };
        for send in facts.sends_in(range) {
            let at = send.first.start;
            let (class, class_side, confidence, reason) = match &send.receiver {
                Receiver::SelfRef => {
                    let Some((class, class_side)) = facts.method(at) else {
                        continue;
                    };
                    (
                        class,
                        class_side,
                        0.9_f64,
                        "message to self resolved to the enclosing class",
                    )
                }
                Receiver::Allocated(name) if crate::next::selected(&from.language) => {
                    let class = match name.as_str() {
                        "self" | "self.class" => {
                            let Some((class, side)) = facts.method(at) else {
                                continue;
                            };
                            if !side && name == "self" {
                                continue;
                            }
                            class
                        }
                        "super" => continue,
                        name if facts.binding(name, at).is_none()
                            && idx.objc.classes.contains(name) =>
                        {
                            name
                        }
                        _ => continue,
                    };
                    (
                        class,
                        false,
                        0.9,
                        "instance message to the result of a class allocation",
                    )
                }
                Receiver::Factory(name, selector) if crate::next::selected(&from.language) => {
                    if facts.binding(name, at).is_some()
                        || !idx.objc.classes.contains(name.as_str())
                        || !idx
                            .objc
                            .factories
                            .contains(format!("{name}.{selector}").as_str())
                    {
                        continue;
                    }
                    (
                        name.as_str(),
                        false,
                        0.9,
                        "message to an instance returned by a class method",
                    )
                }
                Receiver::Super if crate::next::selected(&from.language) => {
                    let Some((class, side)) = facts.method(at) else {
                        continue;
                    };
                    let Some([base]) = idx.objc.supers.get(class).map(Vec::as_slice) else {
                        continue;
                    };
                    (
                        *base,
                        side,
                        0.9,
                        "message to super resolved from the direct superclass",
                    )
                }
                Receiver::SelfClass if crate::next::selected(&from.language) => {
                    let Some((class, _)) = facts.method(at) else {
                        continue;
                    };
                    (
                        class,
                        true,
                        0.87,
                        "class message resolved through self.class",
                    )
                }
                Receiver::Name(name) => match facts.binding(name, at) {
                    Some((Some(class), true)) => (
                        class,
                        false,
                        0.83,
                        "message to a typed parameter resolved to an instance method of its class",
                    ),
                    Some((Some(class), false)) => (
                        class,
                        false,
                        0.85,
                        "message to a typed variable resolved to an instance method of its class",
                    ),
                    Some((None, _)) => continue,
                    None if idx.objc.classes.contains(name.as_str()) => (
                        name.as_str(),
                        true,
                        0.82,
                        "message to a class name resolved to its class method",
                    ),
                    None => continue,
                },
                _ => continue,
            };
            let Some((to, inherited)) =
                idx.objc
                    .lookup(class, &send.selector, class_side, &from.file_path)
            else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let (confidence, reason) = if inherited {
                (
                    confidence.min(0.8),
                    format!("{reason} (inherited from a superclass)"),
                )
            } else {
                (confidence, reason.to_owned())
            };
            let scope = if from.file_path == to.file_path {
                "file"
            } else {
                "module"
            };
            let mut r = resolved_call(from, to, confidence, &reason, scope, "type_inferred");
            let receiver = match &send.receiver {
                Receiver::SelfRef => "self",
                Receiver::Name(name) => name.as_str(),
                Receiver::Allocated(name) | Receiver::Factory(name, _) => name.as_str(),
                Receiver::Super => "super",
                Receiver::SelfClass => "self.class",
                Receiver::Other => "",
            };
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{receiver}.{}", send.selector),
            );
            if let Some(output) = self.sites {
                let first = send.selector.split(':').next().unwrap_or_default();
                output.token(&r, first, at);
            }
            emit(r);
        }
    }
}

#[test]
fn objc_factory_requires_an_explicit_instancetype_contract() {
    let decl = ("+ (instancetype)shared", true);
    let opaque = ("+ (id)shared", false);
    assert!(returns_instance([decl, opaque].into_iter()));
    assert!(!returns_instance([opaque].into_iter()));
    assert!(!returns_instance([decl, opaque, opaque].into_iter()));
    assert!(!returns_instance(
        [decl, ("+ (Other *)shared", false)].into_iter()
    ));
    assert!(!returns_instance(
        [("- (instancetype)shared", true)].into_iter()
    ));
}
