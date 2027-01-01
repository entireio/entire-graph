//! Java call sites owned by a scoped declaration, a superclass or an
//! overload set. Keep each invocation separate until its target is known.
use super::*;
use crate::syntax::java_scopes::{self, Argument, Call, Method, Receiver};

#[path = "overloads.rs"]
mod overloads;
use self::overloads::Resolver;

// The index owns each projected view. Recover missing views on first use
// of a caller or declaration, including a declaration in a later file.
struct JavaFile<'a> {
    file: &'a File,
    facts: std::sync::OnceLock<Option<Box<java_scopes::Facts>>>,
}

impl JavaFile<'_> {
    fn facts(
        &self,
        budget: Option<&(u64, String)>,
        failures: &std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    ) -> Option<&java_scopes::Facts> {
        self.facts
            .get_or_init(|| {
                let source = crate::edges::edge_source(self.file);
                java_scopes::read(self.file, &source, budget)
                    .map_err(|diagnostic| {
                        failures
                            .borrow_mut()
                            .insert(self.file.path.clone(), diagnostic);
                    })
                    .ok()
            })
            .as_deref()
    }
}

#[derive(Default)]
pub(super) struct Declarations<'a> {
    owners: HashMap<&'a str, &'a Symbol>,
    files: HashMap<&'a str, JavaFile<'a>>,
    methods: HashMap<(&'a str, &'a str), Vec<&'a Symbol>>,
}

impl<'a> Declarations<'a> {
    pub(super) fn index_java(&mut self, file: &'a File) {
        self.owners.extend(
            file.symbols
                .iter()
                .filter(|s| is_type(s) || crate::next::use_family("Java") && s.kind == "annotation")
                .map(|s| (s.id.as_str(), s)),
        );
        // A file with no methods can still forward type arguments between
        // two interfaces. Keep it available for lazy hierarchy lookup.
        // Take the view even if no caller asks for this file's declarations
        // until after its own turn. Its unused calls can then be discarded.
        let facts = java_scopes::take_receivers(file, &crate::edges::edge_source(file))
            .map(|facts| std::sync::OnceLock::from(Some(facts)))
            .unwrap_or_default();
        self.files.insert(&file.path, JavaFile { file, facts });
        for method in file.symbols.iter().filter(|s| s.kind == "method") {
            self.methods
                .entry((&method.container_id, &method.name))
                .or_default()
                .push(method);
        }
    }

    pub(super) fn parameters(
        &self,
        calls: &Calls<'_>,
    ) -> Option<Option<&[java_scopes::Parameter]>> {
        let file = self.files.get(calls.source.path.as_str())?;
        Some(
            file.facts(calls.scope_timeout, calls.scope_failures)
                .map(|facts| facts.parameters.as_slice()),
        )
    }
}

impl Index<'_> {
    // Anonymous implementations can share the surrounding type's symbol
    // owner. Never let one replace that type's abstract declaration in
    // the name-only receiver index. Named local classes remain eligible.
    pub(in crate::edges::full_calls) fn java_anonymous(
        &self,
        method: &Symbol,
        budget: Option<&(u64, String)>,
        failures: &std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    ) -> bool {
        self.declared
            .java
            .files
            .get(method.file_path.as_str())
            .and_then(|file| file.facts(budget, failures))
            .and_then(|facts| facts.methods.get(&method.source_start_byte))
            .is_some_and(|declaration| declaration.anonymous)
    }

    // Later files can use this file's declarations, never its local scopes
    // or invocation arguments. Release both as soon as its scan is over.
    pub(in crate::edges) fn finish_java_file(&mut self, path: &str) {
        let Some(file) = self.declared.java.files.get_mut(path) else {
            return;
        };
        if let Some(Some(facts)) = file.facts.get_mut() {
            facts.projected_source = None;
            facts.parameters = Vec::new();
            facts.call_names = Box::default();
            for method in facts.methods.values_mut() {
                method.calls = Vec::new();
                method.header_names = None;
            }
        }
    }
}

impl<'ctx, 'a> Resolver<'ctx, 'a> {
    fn facts(&self, symbol: &Symbol) -> Option<&java_scopes::Facts> {
        self.idx
            .declared
            .java
            .files
            .get(symbol.file_path.as_str())?
            .facts(self.calls.scope_timeout, self.calls.scope_failures)
    }

    fn method(&self, symbol: &Symbol) -> Option<&Method> {
        self.facts(symbol)?.methods.get(&symbol.source_start_byte)
    }

    fn field_type(&self, name: &str) -> Option<(&'a Symbol, &str)> {
        let field = self.idx.field_declaration(&self.from.container_id, name)?;
        let fields = self
            .facts(field)?
            .members
            .fields
            .get(&field.source_start_byte)?;
        Some((field, fields.get(name)?))
    }

    fn named_methods<'s>(
        &'s self,
        owner: &'s str,
        name: &'s str,
    ) -> impl Iterator<Item = &'a Symbol> + 's + use<'s, 'ctx, 'a> {
        self.idx
            .declared
            .java
            .methods
            .get(&(owner, name))
            .into_iter()
            .flatten()
            .copied()
            .filter(|m| self.method(m).is_none_or(|d| !d.anonymous))
    }
}

impl<'a> Calls<'a> {
    // Resolve a type in its own declaration file. With no import binding
    // a lone name in an unrelated package is not evidence of visibility.
    fn java_type(&self, origin: &Symbol, ty: &str) -> Option<&'a str> {
        if ty.is_empty() || ty.ends_with("[]") {
            return None;
        }
        let source = if origin.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&origin.file_path)?
        };
        let short =
            hierarchy::last_segment(self.type_imports.lookup_name(source, Some(origin), ty));
        let candidates = self.named(short).filter(|s| is_type(s)).chain(
            self.type_imports
                .java_annotations
                .get(short)
                .into_iter()
                .flatten()
                .copied(),
        );
        let choice = self.type_imports.choose_receiver(
            source,
            origin,
            ty,
            if source.path == self.source.path {
                self.bindings.get(ty.split('.').next()?)
            } else {
                None
            },
            candidates.clone(),
        );
        let owner = choice.or_else(|| {
            let namespace = self
                .type_imports
                .namespace(&origin.file_path, origin.source_start_byte);
            let mut visible = candidates.filter(|s| {
                s.language == "Java"
                    && self
                        .type_imports
                        .namespace(&s.file_path, s.source_start_byte)
                        == namespace
                    && (s.container_id.is_empty() || s.file_path == origin.file_path)
            });
            let only = visible.next()?;
            visible.next().is_none().then_some(only)
        })?;
        (owner.language == "Java").then_some(&owner.id)
    }

    // Multi-catch alternatives may share an inherited method. Every
    // alternative must independently reach the same declaration.
    fn java_catch(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        types: &[String],
        name: &str,
        call: &Call,
    ) -> Option<&'a str> {
        let (first, rest) = types.split_first()?;
        let owner = self.java_type(from, first)?;
        if !rest.is_empty() {
            let resolver = Resolver {
                calls: self,
                idx,
                from,
            };
            let target = |id: &str| {
                resolver
                    .select(call, &resolver.candidates(id, name, &call.receiver))
                    .map(|s| s.target)
            };
            let expected = target(owner)?;
            for ty in rest {
                if target(self.java_type(from, ty)?)?.id != expected.id {
                    return None;
                }
            }
        }
        Some(owner)
    }

    /// Hand the other scanners the original block except for the method
    /// tokens already accounted for here. Argument calls keep their offsets.
    pub(in crate::edges) fn java_receivers(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> Option<String> {
        if from.kind != "method" || from.bodyless {
            return None;
        }
        let resolver = Resolver {
            calls: self,
            idx,
            from,
        };
        let facts = resolver.facts(from)?;
        let caller = facts.methods.get(&from.source_start_byte)?;
        let mut masked = None;
        // Each selected method supplies its declared return type to later
        // calls on the result, including a local initialized with that call.
        let mut results: HashMap<usize, (&Symbol, bool)> = HashMap::new();
        for call in &caller.calls {
            let (Some(start), Some(end)) = (
                call.name.start.checked_sub(offset),
                call.name.end.checked_sub(offset),
            ) else {
                continue;
            };
            let Some(name) = block.get(start..end) else {
                continue;
            };
            if caller.anonymous
                && matches!(
                    call.receiver,
                    Receiver::Implicit
                        | Receiver::This
                        | Receiver::Super
                        | Receiver::QualifiedSuper
                        | Receiver::Field
                        | Receiver::Name
                )
            {
                continue;
            }
            let Some(label) = facts.label(self.source, call) else {
                continue;
            };
            let qualified_super = matches!(call.receiver, Receiver::QualifiedSuper);
            let mut static_call = false;
            let (owner, special) = match &call.receiver {
                Receiver::Super => (idx.parent.get(from.container_id.as_str()).copied(), true),
                Receiver::QualifiedSuper => {
                    // Only a direct superinterface can supply an explicit
                    // default call. An enclosing class qualifier is distinct.
                    let Some(id) = self.java_type(from, label) else {
                        continue;
                    };
                    if !idx.interfaces.contains(id) {
                        continue;
                    }
                    let direct = idx
                        .supers
                        .get(from.container_id.as_str())
                        .is_some_and(|supers| supers.contains(&id));
                    (direct.then_some(id), true)
                }
                Receiver::Inferred(ty) | Receiver::Element(ty) | Receiver::Cast(ty) => {
                    (self.java_type(from, facts.spelling(*ty)), true)
                }
                Receiver::FieldElement(field) => (
                    resolver
                        .field_type(facts.spelling(*field))
                        .and_then(|(origin, ty)| self.java_type(origin, ty.strip_suffix("[]")?)),
                    true,
                ),
                Receiver::Catch(types) => (self.java_catch(idx, from, types, name, call), true),
                Receiver::Implicit | Receiver::This => (Some(from.container_id.as_str()), false),
                Receiver::Parameter(ty) | Receiver::Variable(ty) | Receiver::Constructed(ty) => {
                    (self.java_type(from, facts.spelling(*ty)), false)
                }
                Receiver::Result(site) => {
                    let Some(&(factory, claimed)) = results.get(site) else {
                        continue;
                    };
                    let owner = resolver
                        .method(factory)
                        .and_then(|m| self.java_type(factory, &m.result));
                    (owner, claimed)
                }
                Receiver::Field | Receiver::Name => {
                    let owner = if let Some((field, ty)) = resolver.field_type(label) {
                        self.java_type(field, ty)
                    } else if matches!(call.receiver, Receiver::Name) {
                        static_call = true;
                        self.java_type(from, label)
                    } else {
                        None
                    };
                    // Name means that no local covers this call site. A
                    // header elsewhere in the method must not override it.
                    let restored = matches!(call.receiver, Receiver::Name)
                        && caller
                            .header_names
                            .as_ref()
                            .is_some_and(|names| names.contains(label));
                    (owner, restored)
                }
            };
            let Some(owner) = owner else {
                if special && !matches!(call.receiver, Receiver::Result(_)) {
                    masked.get_or_insert_with(|| block.as_bytes().to_vec())[start..end].fill(b' ');
                }
                continue;
            };
            let mut candidates = resolver.candidates(owner, name, &call.receiver);
            // The direct scanner already resolves a unique same-file name
            // exactly. Only take over when it needs the hierarchy to choose.
            let inherited = matches!(call.receiver, Receiver::Implicit)
                && matches!(candidates.methods.as_slice(), [only]
                    if only.container_id != from.container_id
                    && (self.bindings.contains_key(name)
                        || !matches!(self.file.get(name).map(Vec::as_slice), Some([local]) if local.id == only.id)));
            // Name-only lookup can otherwise restore a protected method
            // even when no accessible overload remains.
            // The shared word scanner splits Java identifiers at '$'.
            // Keep the parsed owner and selector for those calls.
            // Annotation owners are distinct from ordinary interfaces in
            // the shared hierarchy. Keep these element calls on the Java
            // path even when the element name is unique.
            let claimed = special
                || idx
                    .declared
                    .java
                    .owners
                    .get(owner)
                    .is_some_and(|s| s.kind == "annotation")
                || crate::next::use_family("Java") && (label.contains('$') || name.contains('$'))
                || candidates.excluded_protected
                || inherited
                || candidates.methods.len() > 1
                || resolver.named_methods(owner, name).nth(1).is_some();
            if claimed {
                masked.get_or_insert_with(|| block.as_bytes().to_vec())[start..end].fill(b' ');
            } else if candidates.methods.is_empty() {
                continue;
            }
            if static_call {
                candidates
                    .methods
                    .retain(|m| resolver.method(m).is_some_and(|d| d.is_static));
            }
            let Some(selection) = resolver.select(call, &candidates) else {
                continue;
            };
            let target = selection.target;
            // An abstract interface method can win overload selection, but
            // only a default has a body that super can invoke.
            if matches!(call.receiver, Receiver::Super | Receiver::QualifiedSuper)
                && idx.interfaces.contains(target.container_id.as_str())
                && !resolver.method(target).is_some_and(|m| m.is_default)
            {
                continue;
            }
            // An ordinary call stays with the existing scanner, but its
            // result can still be the receiver of a later overload.
            results.insert(call.name.start, (target, claimed));
            if !claimed || target.id == from.id {
                continue;
            }
            let (mut confidence, mut reason): (f64, _) = if selection.used_factory {
                (
                    0.78,
                    "receiver overload resolved via nested argument return type",
                )
            } else if candidates.methods.len() > 1 {
                // A choice between overloads does not erase the evidence
                // for the receiver itself.
                let confidence = match call.receiver {
                    Receiver::Variable(_) | Receiver::Inferred(_) | Receiver::FieldElement(_) => {
                        0.85
                    }
                    Receiver::Parameter(_) | Receiver::Element(_) | Receiver::Catch(_) => 0.83,
                    Receiver::Super | Receiver::QualifiedSuper => 0.88,
                    Receiver::Field => 0.81,
                    _ => 0.8,
                };
                (
                    confidence,
                    "receiver overload resolved from declared parameters and call arguments",
                )
            } else {
                match call.receiver {
                    Receiver::Super => (0.88, "base call resolved to the declared parent type"),
                    Receiver::QualifiedSuper => {
                        (0.88, "base call resolved to the declared interface default")
                    }
                    Receiver::Inferred(_) | Receiver::FieldElement(_) => {
                        (0.85, "method call resolved via inferred receiver type")
                    }
                    Receiver::Cast(_) => (0.85, "method call resolved via explicit receiver cast"),
                    Receiver::Catch(_) => {
                        (0.83, "method call resolved via typed parameter receiver")
                    }
                    Receiver::Element(_) => {
                        (0.83, "method call resolved via the varargs element type")
                    }
                    Receiver::Result(_) => (0.78, "method call resolved via declared return type"),
                    Receiver::Implicit => (0.82, "method call resolved on the enclosing type"),
                    _ => (
                        0.8,
                        "method call resolved to the accessible receiver declaration",
                    ),
                }
            };
            let inherited_reason;
            if target.container_id != owner {
                inherited_reason = format!("{reason} (inherited from a base type)");
                reason = &inherited_reason;
                confidence = confidence.min(0.82);
            }
            let detail = if label.is_empty() {
                name.to_owned()
            } else if qualified_super {
                format!("{label}.super.{name}")
            } else if matches!(call.receiver, Receiver::Element(_)) {
                format!("{label}[].{name}")
            } else {
                format!("{label}.{name}")
            };
            let mut send = |to: &Symbol, confidence, reason: &str| {
                let mut r = resolved_call(
                    from,
                    to,
                    confidence,
                    reason,
                    scope(from, to),
                    "type_inferred",
                );
                evidence(&mut r, from, "call_site", &detail);
                if let Some(output) = self.sites {
                    output.token(&r, name, call.name.start);
                }
                emit(r);
            };
            send(target, confidence, reason);
            if idx.interfaces.contains(owner) && !qualified_super {
                for implementation in idx.implementations(owner, name, Some(target)) {
                    // A possible implementation cannot supply missing type
                    // arguments for the caller's interface receiver.
                    if let Some(method) = resolver
                        .candidates(&implementation.container_id, name, &call.receiver)
                        .methods
                        .into_iter()
                        .find(|m| {
                            !m.bodyless && resolver.same_signature(m, target, &candidates.bindings)
                        })
                    {
                        if method.id != from.id {
                            send(method, 0.7, INTERFACE_IMPL);
                        }
                    }
                }
            }
        }
        String::from_utf8(masked?).ok()
    }
}

#[test]
fn java_cast_and_dollar_receivers_keep_the_declared_owner() {
    let mut inv = Inventory {
        full: true,
        files: [
            (
                "util/$Tools.java",
                r#"package util;
public class $Tools {
    public static void run() {}
}"#,
            ),
            (
                "app/Client.java",
                r#"package app;
import util.$Tools;
class Other {
    void run() {}
    void run(String arg) {}
}
class Client {
    void run() {}
    void imported() { $Tools.run(); }
    void shadow(Other $Tools) { $Tools.run(); }
    void cast(Object obj) { ((Other) obj).run("test"); }
    void unresolved(Object obj) { ((external.Other) obj).run(); }
}"#,
            ),
        ]
        .into_iter()
        .map(|(path, text)| File {
            path: path.into(),
            id: format!("file:{path}"),
            language: "Java".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && lines.contains_key(&r.from_id) && lines.contains_key(&r.to_id) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort_unstable();
    assert_eq!(pairs, [(9, 3), (10, 4), (11, 5)]);
}

#[test]
fn java_annotation_elements_are_methods_of_their_declaring_type() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Use.java".into(),
            path: "Use.java".into(),
            language: "Java".into(),
            content: br#"@interface Label {
    String value();
    String[] aliases() default {};
}
@interface Other {
    int value() default 0;
}
class Use {
    String read(Label label) { return label.value(); }
    String[] aliases(Label label) { return label.aliases(); }
    int number(Other label) { return label.value(); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let file = &mut inv.files[0];
    let (_, backend) = crate::syntax::families::lookup("Java").expect("Java backend");
    let parsed = backend.declarations(file, true, false, None);
    crate::apply_declarations("test", false, file, parsed);
    let lines: HashMap<_, _> = file
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let owners: Vec<_> = file
        .symbols
        .iter()
        .filter(|m| matches!(m.start_line, 2 | 3 | 6))
        .map(|m| (m.kind.as_str(), lines.get(m.container_id.as_str()).copied()))
        .collect();
    assert_eq!(
        owners,
        [
            ("method", Some(1)),
            ("method", Some(1)),
            ("method", Some(5))
        ]
    );
    if !crate::next::selected("Java") {
        return;
    }
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && matches!(lines.get(&r.to_id), Some(2 | 3 | 6)) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort();
    assert_eq!(pairs, [(9, 2), (10, 3), (11, 6)]);
}

#[test]
fn java_jdk_arguments_respect_platform_identity_and_conditional_arms() {
    if !crate::next::selected("Java") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Use.java".into(),
            path: "Use.java".into(),
            language: "Java".into(),
            content: br#"import java.util.concurrent.atomic.AtomicBoolean;
class Out {
    void put(String x) {}
    void put(long x) {}
    void put(double x) {}
    void put(boolean x) {}
}
class Number {
    String intValue() { return "local"; }
}
class Use {
    void narrow(Out out, java.lang.Number x) { out.put(x.intValue()); }
    void decimal(Out out, java.lang.Number x) { out.put(x.doubleValue()); }
    void atomic(Out out, AtomicBoolean x) { out.put(x.get()); }
    void shadow(Out out, Number x) { out.put(x.intValue()); }
    void nullable(Out out, Object x) { out.put(x == null ? null : x.toString()); }
    void conditional(Out out, Object x) { out.put(x == null ? "absent" : x.toString()); }
    void other(Out out, Unknown x) { out.put(x.toString(1)); }
    void mixed(Out out, Object x) { out.put(x == null ? 1 : x.toString()); }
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
            if r.kind == "CALLS" && matches!(lines.get(&r.to_id), Some(3..=6)) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort_unstable();
    assert_eq!(
        pairs,
        [(12, 4), (13, 5), (14, 6), (15, 3), (16, 3), (17, 3)]
    );
}
