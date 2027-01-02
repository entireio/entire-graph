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
        for (&name, candidates) in &mut out.methods {
            if !name.contains(':')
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
                Receiver::Allocated(name) if crate::next::registered(&from.language) => {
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
                Receiver::Factory(name, selector) if crate::next::registered(&from.language) => {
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
                Receiver::Super if crate::next::registered(&from.language) => {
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
                Receiver::SelfClass if crate::next::registered(&from.language) => {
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

#[cfg(test)]
mod tests {
    use crate::model::{File, Inventory};

    /// The CALLS edges between the given files' symbols, by qualified name
    /// and, for a method, its side.
    fn calls(files: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut inv = Inventory {
            key: "local/unit".into(),
            full: true,
            files: files
                .iter()
                .map(|(path, text)| File {
                    path: (*path).into(),
                    language: if path.ends_with(".swift") {
                        "Swift"
                    } else {
                        "Objective-C"
                    }
                    .into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        let names: std::collections::HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| {
                let side = match s.kind.as_str() {
                    _ if s.language != "Objective-C" => "",
                    "method" if super::class_method(s) => "+",
                    "method" => "-",
                    _ => "",
                };
                (s.id.clone(), format!("{side}{}", s.qualified_name))
            })
            .collect();
        let mut out = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                if let (Some(from), Some(to)) = (names.get(&r.from_id), names.get(&r.to_id)) {
                    out.push((from.clone(), to.clone()));
                }
            }
        });
        out.sort();
        out.dedup();
        out
    }

    fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut want: Vec<_> = want
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        want.sort();
        want
    }

    const ONE_FILE: &str = "#import <Foundation/Foundation.h>
@interface Cache : NSObject
@end
@implementation Cache
- (void)refresh { }
+ (void)refresh { }
- (void)moveLayout:(int)a intoGroupType:(int)b {}
- (void)moveLayout:(int)a intoOther:(int)b {}
- (void)rec { [self rec]; }
@end
void classSend(void) { [Cache refresh]; }
void instSend(Cache *c) { [c refresh]; }
void selA(Cache *c) { [c moveLayout:1 intoGroupType:2]; }
void selB(Cache *c) { [c moveLayout:1 intoOther:2]; }
";

    #[test]
    fn sends_bind_by_side_and_full_selector_in_one_file() {
        assert_eq!(
            calls(&[("C.m", ONE_FILE)]),
            pairs(&[
                ("classSend", "+Cache.refresh"),
                ("instSend", "-Cache.refresh"),
                ("selA", "-Cache.moveLayout:intoGroupType:"),
                ("selB", "-Cache.moveLayout:intoOther:"),
            ])
        );
    }

    #[test]
    fn sends_bind_to_declarations_without_borrowing_protocol_requirements() {
        let header = "EXPOSE(Thing)\n@interface Thing\n- (int)value renamed(value());\n+ (int)value;\n- (int)add:(int)x to:(int)y renamed(add(_:to:));\n@end\n@protocol Thing\n- (int)missing;\n@end\n";
        let user = "#import \"Thing.h\"\nint use(Thing *t) { [t missing]; return [t value] + [Thing value] + [t add:1 to:2]; }\n";
        assert_eq!(
            calls(&[("Thing.h", header), ("Use.m", user)]),
            pairs(&[
                ("use", "-Thing.value"),
                ("use", "+Thing.value"),
                ("use", "-Thing.add:to:")
            ])
        );
    }

    #[test]
    fn sends_bind_to_conditional_header_declarations() {
        assert_eq!(
            calls(&[
                (
                    "Thing.h",
                    "@interface Thing\n#if TARGET_OS_IOS\n- (void)bar;\n#endif\n@end\n"
                ),
                (
                    "Use.m",
                    "#import \"Thing.h\"\nvoid use(Thing *t) { [t bar]; }\n"
                ),
            ]),
            pairs(&[("use", "-Thing.bar")])
        );
    }

    #[test]
    fn sends_bind_across_a_header_and_an_implementation() {
        let header = "#import <Foundation/Foundation.h>
@interface Cache : NSObject
+ (void)refresh;
- (void)refresh;
- (void)moveLayout:(int)a intoGroupType:(int)b;
- (void)moveLayout:(int)a intoOther:(int)b;
@end
@interface Sub : Cache
@end
";
        let implementation = "#import \"Cache.h\"
void classHelper(void) {}
void instHelper(void) {}
@implementation Cache
- (void)refresh { instHelper(); }
+ (void)refresh { classHelper(); }
- (void)moveLayout:(int)a intoGroupType:(int)b {}
- (void)moveLayout:(int)a intoOther:(int)b {}
@end
void user(Cache *c) { [Cache refresh]; [c refresh]; }
";
        let user = "#import \"Cache.h\"
void selA(Cache *c) { [c moveLayout:1 intoGroupType:2]; }
void selB(Cache *c) { [c moveLayout:1 intoOther:2]; }
void inherited(Sub *s) { [s refresh]; [Sub refresh]; }
";
        assert_eq!(
            calls(&[
                ("Cache.h", header),
                ("Cache.m", implementation),
                ("Use.m", user)
            ]),
            pairs(&[
                ("+Cache.refresh", "classHelper"),
                ("-Cache.refresh", "instHelper"),
                ("user", "+Cache.refresh"),
                ("user", "-Cache.refresh"),
                ("selA", "-Cache.moveLayout:intoGroupType:"),
                ("selB", "-Cache.moveLayout:intoOther:"),
                ("inherited", "-Cache.refresh"),
                ("inherited", "+Cache.refresh"),
            ])
        );
    }

    #[test]
    fn self_binds_on_the_side_of_the_enclosing_method() {
        let src = "@implementation Cache
- (void)reload { }
+ (void)reload { }
- (void)instance { [self reload]; }
+ (void)shared { [self reload]; }
@end
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[
                ("-Cache.instance", "-Cache.reload"),
                ("+Cache.shared", "+Cache.reload"),
            ])
        );
    }

    #[test]
    fn undecidable_receivers_and_missing_sides_get_no_edge() {
        let src = "@implementation Cache
- (void)onlyInstance { }
+ (void)onlyClass { }
- (void)go { [super onlyInstance]; }
@end
void wrongSide(Cache *c) { [Cache onlyInstance]; [c onlyClass]; }
void untyped(id o) { [o onlyInstance]; }
void shadowed(void) { NSString *Cache = nil; [Cache onlyClass]; }
void unknownClass(void) { [Other onlyClass]; }
void chained(void) { [[Cache alloc] onlyInstance]; }
void prefix(Cache *c) { [c onlyInstance:1]; }
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[("chained", "-Cache.onlyInstance")])
        );
    }

    #[test]
    fn comments_inside_a_send_or_a_selector_do_not_hide_it() {
        let src = "@implementation Cache
- (void)refresh { }
- (void)move:(int)a /* first */ to:(int)b { }
@end
void user(Cache *c) { [c /* why */ refresh]; [/* who */ c move:1 /* then */ to:2]; }
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[("user", "-Cache.refresh"), ("user", "-Cache.move:to:")])
        );
    }

    #[test]
    fn a_catch_parameter_is_bound_only_in_its_catch_body() {
        let src = "@implementation Worker
- (void)hit { }
@end
@implementation Wrong
- (void)hit { }
@end
void inside(Worker *item) { @try { [item hit]; } @catch (Wrong *item) { [item hit]; } }
void after(Worker *item) { @try { } @catch (Wrong *item) { } [item hit]; }
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[
                ("inside", "-Worker.hit"),
                ("inside", "-Wrong.hit"),
                ("after", "-Worker.hit"),
            ])
        );
    }

    #[test]
    fn a_declaration_is_visible_in_its_own_initializer_and_a_loop_variable_only_in_its_body() {
        let src = "@implementation Worker
- (void)hit { }
- (Worker *)items { return nil; }
@end
@implementation Wrong
- (void)hit { }
- (Wrong *)items { return nil; }
@end
void initializer(Worker *item) { Wrong *item = [item hit]; }
void later(Worker *item) { Wrong *other = nil, *item = [other hit]; }
void loop(Worker *item) { for (Wrong *item in [item items]) { [item hit]; } }
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[
                ("initializer", "-Wrong.hit"),
                ("later", "-Wrong.hit"),
                ("loop", "-Worker.items"),
                ("loop", "-Wrong.hit"),
            ])
        );
    }

    #[test]
    fn an_unlabeled_part_after_an_identifier_argument_keeps_the_selector() {
        let src = "@implementation Cache
- (void)a:(int)x :(int)y { }
@end
void user(Cache *c, int x, int y) { [c a:x :y]; }
";
        assert_eq!(calls(&[("C.m", src)]), pairs(&[("user", "-Cache.a::")]));
    }

    #[test]
    fn a_loop_variable_of_any_type_hides_an_outer_binding() {
        let src = "@implementation Worker
- (void)hit { }
@end
void untyped(Worker *item, id items) { for (id item in items) { [item hit]; } }
void reused(Worker *item, id items) { for (item in items) { [item hit]; } }
";
        // An `id` element hides the typed parameter, so its send gets no
        // edge; an element without a type is the parameter itself.
        assert_eq!(calls(&[("C.m", src)]), pairs(&[("reused", "-Worker.hit")]));
    }

    #[test]
    fn a_declaration_inside_a_preprocessor_conditional_outlives_it() {
        let src = "@implementation Worker
- (void)hit { }
@end
void conditional(void) {
#if 1
    Worker *item = nil;
#endif
    [item hit];
}
void otherwise(void) {
#ifdef FAST
    Worker *item = nil;
#else
    Worker *item = nil;
#endif
    [item hit];
}
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[("conditional", "-Worker.hit"), ("otherwise", "-Worker.hit")])
        );
    }

    #[test]
    fn a_declaration_after_a_case_label_stays_visible_through_later_labels() {
        let src = "@implementation Worker
- (void)hit { }
@end
@implementation Wrong
- (void)hit { }
@end
void cases(Worker *item, int n) { switch (n) { case 0:; Wrong *item = nil; case 1: [item hit]; } }
void after(Worker *item, int n) { switch (n) { case 0: { Wrong *item = nil; } } [item hit]; }
";
        assert_eq!(
            calls(&[("C.m", src)]),
            pairs(&[("cases", "-Wrong.hit"), ("after", "-Worker.hit")])
        );
    }

    const BRIDGE: &str = "import Foundation
@objc class Bridge: NSObject {
    @objc func run(_ a: Int, other b: Int) {}
    @objc func load(x: Int) {}
    @objc(custom:name:) func f(_ a: Int, b: Int) {}
    @objc func put(_ a: Int) {}
    @objc init(x: Int) {}
    @objc func move(_ a: Int, to b: Int) {}
    @objc static func refresh() {}
    @objc func reload() {}
    @objc func t() throws {}
    @objc(fetch:error:) func fetch(_ a: Int) throws {}
    @objc func wait() async {}
    @objc func signIn() {}
    @objc func keep(_ value: NSObject?) throws {}
}
class Hidden: NSObject {
    func reload() {}
    func plain(_ a: Int) {}
}
";

    #[test]
    fn a_send_to_swift_binds_only_by_the_full_selector_swift_derives() {
        let user = "void sends(Bridge *s, Hidden *h, NSError **e) {
    [s run:1 other:2];
    [s loadWithX:3];
    [s custom:1 name:2];
    [s put:1];
    [s initWithX:1];
    [s move:1 to:2];
    [Bridge refresh];
    [s reload];
    [s fetch:1 error:e];
    [s tAndReturnError:e];
    [s signIn];
    [s keep:nil error:e];
}
void wrong(Bridge *s, Hidden *h, NSError **e) {
    [s run:1 with:2];
    [s load:3];
    [s f:1 b:2];
    [s init:1];
    [s move:1];
    [s refresh];
    [Bridge reload];
    [s t];
    [s wait];
    [s keep:nil];
    [h reload];
    [h plain:1];
}
";
        assert_eq!(
            calls(&[("Bridge.swift", BRIDGE), ("Use.m", user)]),
            pairs(&[
                ("sends", "Bridge.run"),
                ("sends", "Bridge.load"),
                ("sends", "Bridge.f"),
                ("sends", "Bridge.put"),
                ("sends", "Bridge.init"),
                ("sends", "Bridge.move"),
                ("sends", "Bridge.refresh"),
                ("sends", "Bridge.reload"),
                ("sends", "Bridge.fetch"),
                ("sends", "Bridge.t"),
                ("sends", "Bridge.signIn"),
                ("sends", "Bridge.keep"),
            ])
        );
    }

    #[test]
    fn sends_to_nested_swift_classes_use_their_exported_names() {
        let swift = "import Foundation
class Outer {
    @objc(Bridge) class Bridge: NSObject {
        @objc func run() {}
        @objc static func ping() {}
    }
    @objc(Wire) class Adapter: NSObject {
        @objc func open() {}
    }
    @objcMembers @objc(Door) class Implicit: NSObject {
        func close() {}
    }
}";
        let extra = "extension Outer.Adapter { @objc func load() {} }";
        let user = "void use(Bridge *b, Wire *w, Door *i) {
    [b run]; [Bridge ping]; [w open]; [w load]; [i close];
}
void wrong(Bridge *b, Adapter *a, Implicit *i) {
    [i close]; [b ping]; [Bridge run]; [a open]; [a load];
}";
        let mut files = [
            ("Main.swift", swift),
            ("More.swift", extra),
            ("Use.m", user),
        ];
        let want = pairs(&[
            ("use", "Outer.Bridge.run"),
            ("use", "Outer.Bridge.ping"),
            ("use", "Outer.Adapter.open"),
            ("use", "Outer.Adapter.load"),
            ("use", "Outer.Implicit.close"),
        ]);
        assert_eq!(calls(&files), want);
        files.reverse();
        assert_eq!(calls(&files), want);
    }

    #[test]
    fn members_of_an_objc_members_class_answer_their_derived_selector() {
        let swift = "import Foundation
@objcMembers class Bridge: NSObject {
    func reload() {}
    func load(x: Int) {}
    private func secret() {}
}
class Plain: NSObject {
    func reload() {}
}
";
        let user = "void sends(Bridge *b) { [b reload]; [b loadWithX:1]; }
void wrong(Bridge *b, Plain *p) { [b load:1]; [b secret]; [p reload]; }
";
        assert_eq!(
            calls(&[("Bridge.swift", swift), ("Use.m", user)]),
            pairs(&[("sends", "Bridge.reload"), ("sends", "Bridge.load")])
        );
    }

    #[test]
    fn swift_selectors_follow_the_naming_rule_or_the_explicit_name() {
        use crate::syntax::objc::swift_selector;
        let selector = |decl: &str| swift_selector(decl.as_bytes(), false);
        assert_eq!(
            selector("@objc func run(_ a: Int, other b: Int) {}"),
            Some(("run:other:".into(), false))
        );
        assert_eq!(
            selector("@objc func load(x: Int) {}"),
            Some(("loadWithX:".into(), false))
        );
        assert_eq!(
            selector("@objc(custom:name:) func f(_ a: Int, b: Int) {}"),
            Some(("custom:name:".into(), false))
        );
        assert_eq!(
            selector("@objc init(x: Int) {}"),
            Some(("initWithX:".into(), false))
        );
        assert_eq!(
            selector("@objc init(_ x: Int) {}"),
            Some(("init:".into(), false))
        );
        assert_eq!(
            selector("@objc static func refresh() {}"),
            Some(("refresh".into(), true))
        );
        assert_eq!(
            selector("@objc class func make() {}"),
            Some(("make".into(), true))
        );
        assert_eq!(selector("func plain(_ a: Int) {}"), None);
        assert_eq!(
            selector("@objc func t() throws {}"),
            Some(("tAndReturnError:".into(), false))
        );
        assert_eq!(
            selector("@objc func load(_ a: Int) throws {}"),
            Some(("load:error:".into(), false))
        );
        assert_eq!(selector("@objc func move(to x: Int) {}"), None);
        assert_eq!(selector("@objc func update(with x: Int) {}"), None);
        assert_eq!(selector("@objc func moveTo(x: Int) {}"), None);
        // Without a first label the base name is kept as written.
        assert_eq!(
            selector("@objc func signIn() {}"),
            Some(("signIn".into(), false))
        );
        assert_eq!(
            selector("@objc func scrollTo(_ x: Int) {}"),
            Some(("scrollTo:".into(), false))
        );
        // A throwing method's error part goes before a trailing closure.
        assert_eq!(
            selector("@objc func run(_ value: Int, completion: @escaping () -> Void) throws {}"),
            Some(("run:error:completion:".into(), false))
        );
        assert_eq!(
            selector("@objc func go(_ c: @escaping () -> Void) throws {}"),
            None
        );
        // An optional object is no closure: the error part goes at the end.
        assert_eq!(
            selector("@objc func load(_ value: NSObject?) throws {}"),
            Some(("load:error:".into(), false))
        );
        assert_eq!(
            selector("@objc func save(_ x: Int, name: String?) throws {}"),
            Some(("save:name:error:".into(), false))
        );
        // An optional trailing closure is not derived.
        assert_eq!(
            selector("@objc func run(_ x: Int, done: (() -> Void)?) throws {}"),
            None
        );
        assert_eq!(
            selector("@objc func reloadData(x: Int) {}"),
            Some(("reloadDataWithX:".into(), false))
        );
        // A member of an `@objcMembers` class needs no `@objc` of its own,
        // unless it is private or `@nonobjc`.
        assert_eq!(
            swift_selector(b"func reload() {}", true),
            Some(("reload".into(), false))
        );
        assert_eq!(swift_selector(b"private func reload() {}", true), None);
        assert_eq!(swift_selector(b"@nonobjc func reload() {}", true), None);
        assert_eq!(selector("@objc func wait() async {}"), None);
    }

    #[test]
    fn a_file_whose_sends_cannot_be_parsed_in_time_reports_it_and_binds_none() {
        let src = format!(
            "@implementation Cache\n+ (void)refresh {{ }}\n@end\nvoid user(void) {{\n{}}}\n",
            "[Cache refresh];\n".repeat(4000)
        );
        let mut inv = Inventory {
            key: "local/unit".into(),
            full: true,
            files: vec![File {
                path: "C.m".into(),
                language: "Objective-C".into(),
                content: src.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        inv.files[0].facts = None;
        inv.scope_timeout = Some((1, "1µs".into()));
        let mut sends = 0;
        let failures = crate::edges::resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "CALLS" && r.from_id.ends_with(":function:user") {
                    sends += 1;
                }
            },
            &Default::default(),
            &Default::default(),
        );
        assert_eq!(sends, 0);
        let failure = failures
            .iter()
            .find(|f| f.code == "E_PARSE_TIMEOUT" && f.file_path == "C.m")
            .unwrap_or_else(|| panic!("{failures:?}"));
        assert!(
            failure
                .effect_on_semantic_completeness
                .contains("Objective-C message sends in this file get no edge"),
            "{failure:?}"
        );
    }

    #[test]
    fn a_selector_two_files_implement_binds_only_to_the_callers_own() {
        let a = "@implementation Cache\n+ (void)refresh { }\n@end\nvoid local(void) { [Cache refresh]; }\n";
        let b = "@implementation Cache\n+ (void)refresh { }\n@end\n";
        let user = "void other(void) { [Cache refresh]; }\n";
        assert_eq!(
            calls(&[("A.m", a), ("B.m", b), ("U.m", user)]),
            pairs(&[("local", "+Cache.refresh")])
        );
    }
}
