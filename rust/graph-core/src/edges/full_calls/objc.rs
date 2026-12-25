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

/// Objective-C methods by qualified name (`Class.selector`), the class names,
/// and each class's superclasses.
#[derive(Default)]
pub(super) struct Methods<'a> {
    methods: HashMap<&'a str, Vec<&'a Symbol>>,
    // Swift methods Objective-C can see, by `Class.name`. Swift spells a
    // selector differently, so these answer by the selector's first part.
    swift: HashMap<&'a str, Vec<&'a Symbol>>,
    classes: HashSet<&'a str>,
    supers: HashMap<&'a str, Vec<&'a str>>,
}

/// Whether a method symbol is a class method. Its signature keeps the `+` or
/// `-` the method was declared with.
fn class_method(s: &Symbol) -> bool {
    if s.language == "Swift" {
        // `static func` and `class func` declare a Swift type method.
        return s
            .signature
            .split_whitespace()
            .take_while(|word| *word != "func")
            .any(|word| matches!(word, "static" | "class"));
    }
    s.signature.trim_start().starts_with('+')
}

/// Whether a Swift method is declared `throws`, which Objective-C sees as a
/// trailing `error:` parameter.
fn throws(s: &Symbol) -> bool {
    s.signature.split_whitespace().any(|word| word == "throws")
}

impl<'a> Methods<'a> {
    pub(super) fn new(inv: &'a Inventory, parent: &HashMap<&'a str, &'a str>) -> Self {
        let mut out = Self::default();
        let mut names = HashMap::new();
        for f in inv.files.iter().filter(|f| f.language == "Swift") {
            for s in f
                .symbols
                .iter()
                .filter(|s| crate::edges::swift_exposure::visible(s))
            {
                match s.kind.as_str() {
                    "class" => {
                        out.classes.insert(s.name.as_str());
                        names.insert(s.id.as_str(), s.name.as_str());
                    }
                    "method" => out
                        .swift
                        .entry(s.qualified_name.as_str())
                        .or_default()
                        .push(s),
                    _ => {}
                }
            }
        }
        for f in inv.files.iter().filter(|f| f.language == "Objective-C") {
            for s in &f.symbols {
                match s.kind.as_str() {
                    "class" => {
                        out.classes.insert(s.name.as_str());
                        names.insert(s.id.as_str(), s.name.as_str());
                    }
                    "method" => out
                        .methods
                        .entry(s.qualified_name.as_str())
                        .or_default()
                        .push(s),
                    _ => {}
                }
            }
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
        let first = selector.split(':').next().unwrap_or_default();
        let mut level = vec![class];
        let mut seen = HashSet::from([class]);
        for depth in 0..32 {
            let on = |methods: &HashMap<&'a str, Vec<&'a Symbol>>, name: &str| {
                level
                    .iter()
                    .filter_map(|c| methods.get(format!("{c}.{name}").as_str()))
                    .flatten()
                    .copied()
                    .filter(|s| class_method(s) == class_side)
                    .collect::<Vec<&'a Symbol>>()
            };
            let mut found = on(&self.methods, selector);
            if found.is_empty() && !first.is_empty() {
                // A Swift method answers a selector with one colon per
                // parameter, so `reload()` never answers `reload:`. The
                // parser records no parameter names for an empty list. A
                // throwing method gains a trailing `error:` part.
                let arity = selector.matches(':').count();
                let error = selector.ends_with("error:") && arity > 0;
                found = on(&self.swift, first);
                found.retain(|s| {
                    let params = s.parameter_names.as_ref().map_or(0, |p| p.len());
                    params == arity || error && params + 1 == arity && throws(s)
                });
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
                Receiver::Other => continue,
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
        assert_eq!(calls(&[("C.m", src)]), pairs(&[]));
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
    fn sends_to_an_exposed_swift_class_bind_by_side_and_first_part() {
        let swift = "import Foundation
@objc class Bridge: NSObject {
    @objc static func refresh() {}
    @objc func reload() {}
    @objc func move(_ a: Int, to b: Int) {}
}
";
        let user = "void classSend(void) { [Bridge refresh]; [Bridge reload]; }
void instSend(Bridge *b) { [b reload]; [b move:1 to:2]; [b refresh]; }
";
        assert_eq!(
            calls(&[("Bridge.swift", swift), ("Use.m", user)]),
            pairs(&[
                ("classSend", "+Bridge.refresh"),
                ("instSend", "-Bridge.reload"),
                ("instSend", "-Bridge.move"),
            ])
        );
    }

    #[test]
    fn a_swift_method_answers_only_a_selector_with_its_parameter_count() {
        let swift = "import Foundation
@objc class Bridge: NSObject {
    @objc func reload() {}
    @objc func load(_ a: Int) {}
}
";
        let user = "void extra(Bridge *b, int x) { [b reload:x]; }
void missing(Bridge *b) { [b load]; }
void unary(Bridge *b) { [b reload]; }
void keyword(Bridge *b, int x) { [b load:x]; }
";
        assert_eq!(
            calls(&[("Bridge.swift", swift), ("Use.m", user)]),
            pairs(&[("unary", "-Bridge.reload"), ("keyword", "-Bridge.load")])
        );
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
    fn a_throwing_swift_method_answers_its_trailing_error_part() {
        let swift = "import Foundation
@objc class Bridge: NSObject {
    @objc func load(_ a: Int) throws {}
    @objc func plain(_ a: Int) {}
}
";
        let user = "void thrown(Bridge *b, NSError **e) { [b load:1 error:e]; }
void direct(Bridge *b) { [b load:1]; }
void notThrowing(Bridge *b, NSError **e) { [b plain:1 error:e]; }
";
        assert_eq!(
            calls(&[("Bridge.swift", swift), ("Use.m", user)]),
            pairs(&[("thrown", "-Bridge.load"), ("direct", "-Bridge.load")])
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
