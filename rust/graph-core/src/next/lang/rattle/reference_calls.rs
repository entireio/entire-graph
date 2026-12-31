//! Unsized reference types have language-defined representations. Keep
//! receiver and declaration evidence separate until every module has been
//! projected. Attribute names, never guessed struct spellings, choose owners.
use super::{line, Evidence, File, HashMap, Node, Relation, Scope, Symbol};
use std::collections::HashSet;

#[path = "primitive_calls.rs"]
mod primitive_calls;
#[path = "reference_values.rs"]
mod values;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Kind {
    Slice,
    MutSlice,
    Str,
}

struct Owner<'a> {
    path: &'a str,
    name: &'a str,
    targets: HashMap<&'a str, Option<Method<'a>>>,
    fields: HashMap<&'a str, Option<Kind>>,
}

struct Method<'a> {
    symbol: &'a Symbol,
    arity: usize,
    returns: Option<Kind>,
}

struct Call<'a> {
    from: &'a Symbol,
    receiver: Receiver<'a>,
    name: &'a str,
    at: usize,
    arity: usize,
}

#[derive(Clone, Copy)]
enum Receiver<'a> {
    Parameter(Kind),
    This(&'a str),
    Primitive(primitive_calls::Receiver<'a>),
    Projected(values::Projection<'a>),
}

#[derive(Default)]
pub(super) struct References<'a> {
    pub(super) exports: super::exports::Index<'a>,
    primitives: primitive_calls::Index<'a>,
    named: super::named_calls::Named<'a>,
    owners: HashMap<(&'a str, Kind), Option<Owner<'a>>>,
    calls: Vec<Call<'a>>,
    methods: Vec<(&'a str, Method<'a>)>,
    parent_imports: HashSet<(&'a str, String)>,
    members: HashSet<(&'a str, &'a str, &'a str)>,
}

fn root(path: &str) -> &str {
    // Do not export a language item into an unrelated package. With no
    // source directory to establish a common root, stay inside the file.
    if let Some((base, _)) = path.rsplit_once("/src/") {
        &path[..base.len() + "/src/".len()]
    } else if path.starts_with("src/") {
        "src/"
    } else {
        path
    }
}

fn attribute(n: Node, src: &[u8]) -> Option<Kind> {
    let attr = n.child(b"attribute")?;
    if attr.child(b"identifier")?.text(src) != b"lang" {
        return None;
    }
    match attr.field(b"value")?.text(src) {
        b"\"ref_slice\"" => Some(Kind::Slice),
        b"\"mut_slice\"" => Some(Kind::MutSlice),
        b"\"ref_str\"" => Some(Kind::Str),
        _ => None,
    }
}

// A generic method or a specialized impl would require solving additional
// constraints. Accept only lifetime/type parameters applied in order.
fn inherent(method: Node, src: &[u8]) -> Option<(&str, usize)> {
    let owner = method.parent()?.parent()?;
    if owner.ty() != b"impl_item"
        || owner.parent()?.ty() != b"source_file"
        || owner.field(b"trait").is_some()
        || owner.child(b"where_clause").is_some()
        || method.child(b"where_clause").is_some()
        || method.field(b"type_parameters").is_some()
    {
        return None;
    }
    let ty = owner.field(b"type")?;
    let args = ty.field(b"type_arguments")?.children();
    let params: Vec<_> = owner
        .field(b"type_parameters")?
        .children()
        .into_iter()
        .filter(|p| p.ty() != b"attribute_item")
        .collect();
    if args.len() != params.len() {
        return None;
    }
    for (p, a) in params.into_iter().zip(args) {
        if !matches!(p.ty(), b"lifetime_parameter" | b"type_parameter")
            || p.field(b"bounds").is_some()
            || p.field(b"name")?.text(src) != a.text(src)
        {
            return None;
        }
    }
    let list = method.field(b"parameters")?.children();
    let mut params = list
        .iter()
        .filter(|p| !matches!(p.ty(), b"line_comment" | b"block_comment"));
    if params.next()?.text(src) != b"self" {
        return None;
    }
    let mut arity = 0;
    for param in params {
        if param.ty() != b"parameter" {
            return None;
        }
        arity += 1;
    }
    Some((
        std::str::from_utf8(ty.field(b"type")?.text(src)).ok()?,
        arity,
    ))
}

impl<'a> References<'a> {
    pub(super) fn declarations(
        &mut self,
        file: &'a File,
        tree: Node,
        headers: &[(usize, Node)],
        scopes: &[Scope],
    ) {
        self.primitives.module(file, tree, headers, scopes);
        let src = &file.content;
        let mut lang = None;
        let mut imports = HashMap::new();
        let mut globs = Vec::new();
        for n in tree.children() {
            if n.ty() == b"use_declaration" {
                if let Some(argument) = n.field(b"argument") {
                    super::rust_receivers::uses(argument, src, &mut imports, &mut globs);
                }
            }
            match n.ty() {
                b"attribute_item" => {
                    lang = attribute(n, src).or(lang);
                    continue;
                }
                b"line_comment" | b"block_comment" => continue,
                _ => (),
            }
            let Some(kind) = lang.take() else { continue };
            let Some(name) = n.field(b"name").filter(|_| n.ty() == b"struct_item") else {
                continue;
            };
            let Ok(name) = std::str::from_utf8(name.text(src)) else {
                continue;
            };
            self.owners
                .entry((root(&file.path), kind))
                .and_modify(|t| *t = None)
                .or_insert(Some(Owner {
                    path: &file.path,
                    name,
                    targets: HashMap::new(),
                    fields: values::fields(n, src),
                }));
        }
        self.named.declarations(file, tree, headers, &imports);
        for (name, spec) in imports {
            if matches!(spec.as_deref(),Some([parent,member]) if parent=="super" && *member==name) {
                self.parent_imports.insert((&file.path, name));
            }
        }
        // A specialized method, even one in another module, blocks a
        // shared reborrow. A blanket or raw reference impl may do so too.
        for &(index, method) in headers {
            let symbol = &file.symbols[index];
            if symbol.kind == "method" {
                if let Some((name, arity)) = inherent(method, src) {
                    self.methods.push((
                        name,
                        Method {
                            symbol,
                            arity,
                            returns: method
                                .field(b"return_type")
                                .and_then(|ty| values::kind(ty, src)),
                        },
                    ));
                }
            }
            let Some(imp) = method
                .parent()
                .and_then(Node::parent)
                .filter(|n| n.ty() == b"impl_item")
            else {
                continue;
            };
            let Some(ty) = imp.field(b"type") else {
                continue;
            };
            let head = if ty.ty() == b"generic_type" {
                ty.field(b"type").unwrap_or(ty)
            } else {
                ty
            };
            let Ok(name) = std::str::from_utf8(head.text(src)) else {
                continue;
            };
            let blanket = imp.field(b"type_parameters").is_some_and(|params| {
                params.children().into_iter().any(|p| {
                    p.ty() == b"type_parameter"
                        && p.field(b"name")
                            .is_some_and(|n| n.text(src) == head.text(src))
                })
            });
            // An ordinary &mut I impl instantiates I with a sized type.
            // A slice is unsized, and only its reference is a value.
            let slice_impl = ty.ty() == b"reference_type"
                && ty
                    .field(b"type")
                    .is_some_and(|t| t.ty() == b"array_type" && t.field(b"length").is_none());
            let key = if blanket || slice_impl {
                ""
            } else {
                name.rsplit("::").next().unwrap_or(name)
            };
            self.members
                .insert((root(&file.path), key, &file.symbols[index].name));
        }
    }

    fn kind(&self, path: &str, ty: &str) -> Option<Kind> {
        let mut possible = [Kind::Slice, Kind::MutSlice, Kind::Str]
            .into_iter()
            .filter(|&kind| {
                self.owners
                    .get(&(root(path), kind))
                    .and_then(Option::as_ref)
                    .is_some_and(|decl| {
                        decl.name == ty
                            && (path == decl.path
                                || (self.parent_imports.contains(&(path, ty.to_owned()))
                                    && path.rsplit_once('/').map(|(parent, _)| parent)
                                        == super::stem(decl.path)))
                    })
            });
        let first = possible.next()?;
        possible.next().is_none().then_some(first)
    }

    fn lookup(&self, path: &'a str, receiver: Receiver<'a>, name: &'a str) -> Option<&Method<'a>> {
        let base = root(path);
        let owner = |kind| self.owners.get(&(base, kind))?.as_ref();
        let kind = match receiver {
            Receiver::Parameter(kind) => kind,
            Receiver::This(ty) => self.kind(path, ty)?,
            Receiver::Projected(projection) => projection.kind(self, path)?,
            Receiver::Primitive(ty) => {
                return self.primitives.lookup(&self.exports, path, ty, name)
            }
        };
        let declared = owner(kind)?;
        if let Some(target) = declared.targets.get(name) {
            return target.as_ref();
        }
        if kind != Kind::MutSlice
            || self.members.contains(&(base, declared.name, name))
            || self.members.contains(&(base, "", name))
        {
            return None;
        }
        // &mut [T] can be dereferenced and borrowed shared only once no
        // same-name method could apply at the original receiver type.
        let shared = owner(Kind::Slice)?;
        if declared.path != shared.path {
            return None;
        }
        shared.targets.get(name)?.as_ref()
    }

    pub(super) fn call(
        &mut self,
        n: Node,
        file: &'a File,
        owner: &'a Symbol,
        scopes: &[Scope<'_>],
        scope: usize,
        function: Option<super::EnclosingFunction<'_>>,
    ) -> Option<()> {
        let src = &file.content;
        let function = function.filter(|f| f.node.start() == owner.source_start_byte);
        self.exports.call(n, src, owner, scope, function);
        let function = function?;
        self.named.call(n, file, owner, scopes, scope, function);
        let parent = function.node;
        let fun = n.field(b"function")?;
        let (recv, name) = match fun.ty() {
            b"field_expression" => (
                fun.field(b"value").filter(|r| {
                    matches!(
                        r.ty(),
                        b"identifier" | b"self" | b"field_expression" | b"call_expression"
                    )
                })?,
                fun.field(b"field")
                    .filter(|m| m.ty() == b"field_identifier")?,
            ),
            b"scoped_identifier" => (
                fun.field(b"path").filter(|r| r.ty() == b"identifier")?,
                fun.field(b"name")?,
            ),
            _ => return None,
        };
        let arity = n
            .field(b"arguments")?
            .children()
            .into_iter()
            .filter(|arg| !matches!(arg.ty(), b"line_comment" | b"block_comment"))
            .count();
        let call = |receiver| {
            Some(Call {
                from: owner,
                receiver,
                name: std::str::from_utf8(name.text(src)).ok()?,
                at: line(name),
                arity,
            })
        };
        let mut recv = recv;
        let mut source_scope = scope;
        if recv.ty() == b"identifier" {
            if let Some((decl, level)) = values::local(recv, src, scopes, scope) {
                let decl = decl?;
                if fun.ty() == b"scoped_identifier" {
                    return None;
                }
                if let Some(ty) = decl.field(b"type") {
                    if decl.field(b"pattern")?.ty() != b"identifier" {
                        return None;
                    }
                    self.calls
                        .push(call(Receiver::Parameter(values::kind(ty, src)?))?);
                    return Some(());
                }
                recv = values::initializer(decl, recv, src)
                    .filter(|v| matches!(v.ty(), b"field_expression" | b"call_expression"))?;
                source_scope = level;
            }
        }
        if matches!(recv.ty(), b"field_expression" | b"call_expression") {
            let projection = values::Projection::new(recv, function, src, scopes, source_scope)?;
            self.calls.push(call(Receiver::Projected(projection))?);
            return Some(());
        }
        if fun.ty() == b"scoped_identifier" {
            let ty = primitive_calls::Receiver::qualified(recv, src)?;
            self.calls.push(call(Receiver::Primitive(ty))?);
            return Some(());
        }
        if recv.ty() == b"self" {
            let parameter = parent.field(b"parameters")?.child(b"self_parameter")?;
            if parameter.text(src) != b"self" {
                return None;
            }
            let imp = function.inherent_impl()?;
            let impl_type = imp.field(b"type")?;
            if let Some(ty) = primitive_calls::Receiver::value(impl_type, src) {
                self.calls.push(call(Receiver::Primitive(ty))?);
                return Some(());
            }
            let ty = impl_type.field(b"type")?.text(src);
            self.calls
                .push(call(Receiver::This(std::str::from_utf8(ty).ok()?))?);
            return Some(());
        }
        let param = parent
            .field(b"parameters")?
            .children()
            .into_iter()
            .find(|p| {
                p.field(b"pattern")
                    .is_some_and(|pat| pat.ty() == b"identifier" && pat.text(src) == recv.text(src))
            })?;
        if let Some(ty) = primitive_calls::Receiver::value(param.field(b"type")?, src) {
            self.calls.push(call(Receiver::Primitive(ty))?);
            return Some(());
        }
        let kind = values::kind(param.field(b"type")?, src)?;
        self.calls.push(call(Receiver::Parameter(kind))?);
        Some(())
    }

    pub(super) fn resolve(mut self, emit: &mut dyn FnMut(Relation)) {
        self.exports.resolve_prelude(emit);
        self.primitives.prepare(&self.exports);
        self.named.resolve(&self.exports, emit);
        // Implementations can be in a child module with an explicit parent
        // import. Wait for all declarations so file order cannot select one.
        for (ty, method) in std::mem::take(&mut self.methods) {
            let path = method.symbol.file_path.as_str();
            let Some(kind) = self.kind(path, ty) else {
                continue;
            };
            let Some(Some(owner)) = self.owners.get_mut(&(root(path), kind)) else {
                continue;
            };
            owner
                .targets
                .entry(&method.symbol.name)
                .and_modify(|one| *one = None)
                .or_insert(Some(method));
        }
        for &Call {
            from,
            receiver,
            name,
            at,
            arity,
        } in &self.calls
        {
            let Some(method) = self.lookup(&from.file_path, receiver, name) else {
                continue;
            };
            if method.arity != arity {
                continue;
            }
            let to = method.symbol;
            if from.id == to.id {
                continue;
            }
            emit(Relation {
                from_id: from.id.clone(),
                to_id: to.id.clone(),
                kind: "CALLS".into(),
                confidence: 0.92,
                reason: match receiver {
                    Receiver::Primitive(_) => {
                        "Rattle primitive resolves to a unique inherent implementation"
                    }
                    _ => "Rattle reference parameter resolves through its language item",
                }
                .into(),
                relation_scope: if from.file_path == to.file_path {
                    "file"
                } else {
                    "module"
                }
                .into(),
                resolution: "type_inferred".into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new("call_site", &from.file_path, at, at, name)],
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn file(path: &str, text: &str) -> File {
    let src = text.as_bytes();
    let tree = super::Parser::new(unsafe { super::tree_sitter_rattle() })
        .parse(src)
        .expect("Rattle tree");
    let root = unsafe { super::ts_tree_root_node(tree.0) };
    assert!(!root.has_error());
    let mut stack = vec![root];
    let mut symbols = Vec::new();
    while let Some(n) = stack.pop() {
        if n.ty() == b"function_item" {
            let name = super::spelling(n.field(b"name").expect("name"), src);
            symbols.push(Symbol {
                id: format!("{path}:{name}"),
                name,
                kind: if n.parent().is_some_and(|p| p.ty() == b"declaration_list") {
                    "method"
                } else {
                    "function"
                }
                .into(),
                file_path: path.into(),
                source_start_byte: n.start(),
                source_end_byte: n.end(),
                ..Default::default()
            });
        }
        stack.extend(n.children());
    }
    File {
        path: path.into(),
        content: src.to_vec(),
        symbols,
        ..Default::default()
    }
}

#[test]
fn rattle_calls_restore_the_enclosing_function_after_nested_scopes() {
    let callers = file(
        "src/caller.rt",
        r#"
fn outer(xs: &[u8]) {
    let f = || { xs.in_closure(); };
    const N: usize = xs.in_constant();
    static S: usize = xs.in_static();
    fn inner(ys: &[u8]) { ys.inside(); }
    if flag { xs.after(); } else { xs.alternative(); }
}
"#,
    );
    let mut index = References::default();
    super::project(&callers, None, &mut |_| {}, Some(&mut index)).expect("projection");
    let calls: Vec<_> = index
        .calls
        .iter()
        .map(|call| (call.from.name.as_str(), call.name))
        .collect();
    assert_eq!(
        calls,
        [
            ("inner", "inside"),
            ("outer", "after"),
            ("outer", "alternative")
        ]
    );
}

#[test]
fn rattle_language_items_respect_typed_parameters_and_scope() {
    let slices = file(
        "lib/src/slice.rt",
        r#"
#[lang = "ref_slice"]
struct Data<'a, T> { len: usize }
impl<'a, #[may_dangle] T> Data<'a,T> { pub fn len(self) -> usize { self.len } }
impl<'a> Data<'a,u8> { pub fn special(self) -> usize { 0 } }
impl<'a, T> OtherTrait for Data<'a,T> { pub fn trait_only(self) -> usize { 0 } }
"#,
    );
    let text = file(
        "lib/src/text.rt",
        r#"
#[lang = "ref_str"]
#[derive(Copy)]
struct Text<'a> { len: usize }
impl<'a> Text<'a> { pub fn len(self) -> usize { self.len } }
"#,
    );
    let child = file(
        "lib/src/text/parts.rt",
        r#"
use super::Text;
impl<'a> Text<'a> { pub fn matches(self, count: usize) -> bool { self.len() == count } }
"#,
    );
    let callers = file(
        "lib/src/user.rt",
        r#"
fn count(xs: &[u8]) -> usize { xs.len() }
fn chars<'a>(s: &'a str) -> usize { s.len() }
fn matches_one(s: &str) -> bool { s.matches(1) }
fn missing_argument(s: &str) -> bool { s.matches() }
fn fixed(xs: &[u8;4]) -> usize { xs.len() }
fn local(xs: &[u8]) -> usize { let xs = something(); xs.len() }
fn nested(xs: &[u8]) -> usize { run(|xs| xs.len()) }
fn generic(xs: &[u8]) -> usize { xs.special() }
fn traits(xs: &[u8]) -> usize { xs.trait_only() }
fn wrong(xs: &[u8]) -> usize { xs.len(0) }
fn result(xs: &[u8]) -> usize { query(xs).len() }
"#,
    );
    let foreign = file(
        "other/src/use.rt",
        "fn count(xs: &[u8]) -> usize { xs.len() }",
    );
    let check = |files: Vec<&File>| {
        let mut index = References::default();
        let mut calls = Vec::new();
        for f in files {
            super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
        }
        index.resolve(&mut |edge| calls.push((edge.from_id, edge.to_id)));
        calls
    };
    assert_eq!(
        check(vec![&callers, &text, &slices, &foreign]),
        vec![
            (
                "lib/src/user.rt:count".into(),
                "lib/src/slice.rt:len".into()
            ),
            ("lib/src/user.rt:chars".into(), "lib/src/text.rt:len".into())
        ]
    );
    assert!(check(vec![&callers, &slices, &slices]).is_empty());
    assert_eq!(
        check(vec![&callers, &child, &text]),
        vec![
            ("lib/src/user.rt:chars".into(), "lib/src/text.rt:len".into()),
            (
                "lib/src/user.rt:matches_one".into(),
                "lib/src/text/parts.rt:matches".into()
            ),
            (
                "lib/src/text/parts.rt:matches".into(),
                "lib/src/text.rt:len".into()
            )
        ]
    );
    let mutable = file(
        "lib/src/data.rt",
        r#"
#[lang = "ref_slice"]
struct View<'a,T> { len: usize }
impl<'a,T> View<'a,T> { fn len(self)->usize { self.len } }
#[lang = "mut_slice"]
struct Edit<'a,T> { len: usize }
impl<'a,T> Edit<'a,T> { fn address(self)->usize { self.len } }
"#,
    );
    let users = file(
        "lib/src/data/parts.rt",
        r#"
use super::{View,Edit};
fn change(xs: &mut [u8])->usize { xs.len() }
fn direct(xs: &mut [u8])->usize { xs.address() }
impl<'a,T> Edit<'a,T> { fn width(self)->usize { self.len() } }
impl<'a,T> View<'a,T> { fn size(self)->usize { self.len() } }
"#,
    );
    let wrong = file(
        "lib/src/wrong/parts.rt",
        "use super::Edit; impl<'a,T> Edit<'a,T> { fn bad(self)->usize { self.len() } }",
    );
    assert_eq!(
        check(vec![&mutable, &users, &wrong]),
        vec![
            (
                "lib/src/data/parts.rt:change".into(),
                "lib/src/data.rt:len".into()
            ),
            (
                "lib/src/data/parts.rt:direct".into(),
                "lib/src/data.rt:address".into()
            ),
            (
                "lib/src/data/parts.rt:width".into(),
                "lib/src/data.rt:len".into()
            ),
            (
                "lib/src/data/parts.rt:size".into(),
                "lib/src/data.rt:len".into()
            )
        ]
    );
    let competitor = file(
        "lib/src/data/extra.rt",
        "use super::Edit; impl<'a> Edit<'a,u8> { fn len(self)->usize { 0 } }",
    );
    assert_eq!(
        check(vec![&mutable, &users, &competitor]),
        vec![
            (
                "lib/src/data/parts.rt:direct".into(),
                "lib/src/data.rt:address".into()
            ),
            (
                "lib/src/data/parts.rt:size".into(),
                "lib/src/data.rt:len".into()
            )
        ]
    );
    let values = file(
        "lib/src/math/values.rt",
        r#"
        pub struct Real { n: u32 }
        impl Real {
            fn abs(self) -> Real { self }
            fn below(self, y: Real) -> bool { self.n < y.n }
        }
        pub enum Mode { Fast, Exact(u32) }
        impl Mode { fn apply(self, x: Real) -> Real { x } }
    "#,
    );
    let math = file(
        "lib/src/math/eval.rt",
        r#"
        use super::values::{Mode, Real};
        fn chain(x: Real, y:Real) -> bool { x.abs().below(y) }
        impl u32 { fn fast(self, x:Real) -> Real { Mode::Fast.apply(x) } }
        fn exact(x:Real) -> Real { Mode::Exact(3).apply(x) }
        fn missing(x:Real) -> Real { Mode::Exact.apply(x) }
        fn unknown(x:Real) -> Real { Mode::Other.apply(x) }
        fn shadow(x:Real) { let x = other(); x.abs(); }
        fn generic<Real>(x: Real) { x.abs(); }
        fn bad(x: Real) { x.abs(2); }
    "#,
    );
    let wrong_module = file(
        "lib/src/other/eval.rt",
        r#"
        use super::values::Real;
        fn f(x:Real){x.abs();}
    "#,
    );
    let mut found = check(vec![&math, &wrong_module, &values]);
    found.sort();
    assert_eq!(
        found,
        vec![
            (
                "lib/src/math/eval.rt:chain".into(),
                "lib/src/math/values.rt:abs".into()
            ),
            (
                "lib/src/math/eval.rt:chain".into(),
                "lib/src/math/values.rt:below".into()
            ),
            (
                "lib/src/math/eval.rt:exact".into(),
                "lib/src/math/values.rt:apply".into()
            ),
            (
                "lib/src/math/eval.rt:fast".into(),
                "lib/src/math/values.rt:apply".into()
            ),
        ]
    );
}

#[test]
fn rattle_explicit_reexports_require_declared_modules_and_unshadowed_calls() {
    fn target(root: &str, public: &str, caller: &str, collision: bool) -> String {
        let files = [
            file("src/lib.rt", root),
            file("src/api.rt", public),
            file("src/api/inner.rt", "pub fn read(x: usize) -> usize { x }"),
            file("src/reader.rt", caller),
        ];
        let mut index = References::default();
        let mut candidates = HashMap::new();
        for (i, f) in files.iter().enumerate().rev() {
            super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
            let alias = f.path.replace(".rt", ".rs");
            candidates.insert(alias, Some(i));
        }
        if collision {
            candidates.insert("src/api/inner.rs".into(), None);
        }
        let targets = index.exports.finish(&candidates);
        let mut edge = Relation {
            from_id: "src/reader.rt:use_it".into(),
            to_id: "external:symbol:crate::api::read.read".into(),
            kind: "CALLS".into(),
            target_kind: "external".into(),
            resolution: "import_external".into(),
            evidence: vec![Evidence::new(
                "imported_call_site",
                "src/reader.rt",
                1,
                1,
                "read",
            )],
            ..Default::default()
        };
        targets.bind(&mut edge);
        edge.to_id
    }
    let root = "pub mod api; mod reader; mod unrelated { pub use crate::other::*; }";
    let public = "mod inner; pub(crate) use inner::{read};";
    let caller = "use crate::api::read; fn use_it() -> usize { read(1) }";
    let external = "external:symbol:crate::api::read.read";
    assert_eq!(target(root, public, caller, false), "src/api/inner.rt:read");
    assert_eq!(target(root, public, caller, true), external);
    for api in [
        "mod inner; use inner::read;",
        "mod inner; pub use inner::*;",
        "mod inner; pub use inner::read; pub use other::read;",
        "pub use inner::read;",
        "#[path=\"elsewhere.rt\"] mod inner; pub use inner::read;",
    ] {
        assert_eq!(target(root, api, caller, false), external, "{api}");
    }
    for s in [
        "use crate::api::read; fn use_it() { read(); }",
        "use crate::api::read; fn use_it() { let read = other; read(1); }",
        "use crate::api::read; fn use_it(read: fn(usize)) { read(1); }",
        "use crate::api::read; fn use_it() { read(1); use other::read; }",
    ] {
        assert_eq!(target(root, public, s, false), external, "{s}");
    }
    assert_eq!(target("mod api;", public, caller, false), external);
}

#[test]
fn rattle_primitives_require_unambiguous_visible_registered_impls() {
    let run = |extra: &str, duplicate: bool, collision: bool| {
        let mut files = vec![
            file(
                "src/read.rt",
                r#"
fn narrow(bits: u32) -> f32 { f32::from_bits(bits) }
fn wide(x: f64) -> u64 { x.to_bits() }
fn letter(c: char) -> usize { c.len_utf8() }
fn bad_arity(x: f64) { x.to_bits(0); }
fn bad_kind() { f64::to_bits(); }
fn wrong(x: f32) { x.from_bits(0); }
fn hidden(x: f64) { let x = another(); x.to_bits(); }
fn nested(x: f64) { call(|| x.to_bits()); }
fn unknown(x: u32) { x.to_bits(); }
fn conditional(x: char) { x.maybe(); }
fn trait_only(x: char) { x.extension(); }
fn private(x: char) { x.secret(); }
"#,
            ),
            file(
                "src/lib.rt",
                "mod read; mod numbers; mod wide; mod text; mod aliases; mod extra;",
            ),
            file(
                "src/numbers.rt",
                "impl f32 { pub fn from_bits(n: u32) -> f32 { cast(n) } }",
            ),
            file(
                "src/wide.rt",
                r#"impl f64 {
                pub fn from_bits(n: u64) -> f64 { cast(n) }
                pub fn to_bits(self) -> u64 { cast(self) }
                pub fn wrapper(self) -> u64 { self.to_bits() }
            }"#,
            ),
            file(
                "src/text.rt",
                r#"
impl char {
    pub(crate) fn len_utf8(self) -> usize { 1 }
    #[cfg(flag)]
    pub fn maybe(self) {}
    fn secret(self) {}
}
impl Example for char { pub fn extension(self) {} }
"#,
            ),
            file("src/aliases.rt", extra),
            file("src/unregistered.rt", "fn omitted(x: f64) { x.to_bits(); }"),
            file("other/src/lib.rt", "fn foreign(c: char) { c.len_utf8(); }"),
        ];
        if duplicate {
            files.push(file(
                "src/extra.rt",
                "impl f64 { pub fn to_bits(self) -> u64 { 0 } }",
            ));
        }
        let mut index = References::default();
        let mut candidates = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
            candidates.insert(f.path.replace(".rt", ".rs"), Some(i));
        }
        if collision {
            candidates.insert("src/wide.rs".into(), None);
        }
        index.exports.finish(&candidates);
        let mut calls = Vec::new();
        index.resolve(&mut |edge| calls.push((edge.from_id, edge.to_id)));
        calls
    };
    let expected: Vec<(String, String)> = vec![
        (
            "src/read.rt:narrow".into(),
            "src/numbers.rt:from_bits".into(),
        ),
        ("src/read.rt:wide".into(), "src/wide.rt:to_bits".into()),
        ("src/read.rt:letter".into(), "src/text.rt:len_utf8".into()),
        ("src/wide.rt:wrapper".into(), "src/wide.rt:to_bits".into()),
    ];
    for alias in [
        "use other::Float as f32;",
        "type f32 = Other;",
        "use other::*;",
        "mod f32;",
    ] {
        assert_eq!(
            run(
                &format!("fn shadow() {{ f32::from_bits(0); }} {alias}"),
                false,
                false
            ),
            expected
        );
    }
    let remaining = vec![expected[0].clone(), expected[2].clone()];
    assert_eq!(run("", true, false), remaining);
    assert_eq!(run("", false, true), remaining);
}

#[test]
fn rattle_prelude_requires_explicit_unshadowed_source_calls() {
    const ROOT: &str = r#"#![total]
        #[lang = "prelude"]
        pub mod names;
        mod process;
        mod caller;
    "#;
    const PRELUDE: &str = "pub use crate::process::{abort, width as size};";
    let run = |root: &str, names: &str, caller: &str, collision: bool| {
        let files = [
            file("src/caller.rt", caller),
            file("src/names.rt", names),
            file(
                "src/process.rt",
                "pub fn abort() -> ! { stop() } pub fn width<T>() -> usize { 1 }",
            ),
            file("src/lib.rt", root),
            file("src/orphan.rt", "fn inactive() { abort(); }"),
            file("other/src/lib.rt", "fn elsewhere() { abort(); }"),
        ];
        let mut index = References::default();
        let mut candidates = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
            candidates.insert(f.path.replace(".rt", ".rs"), Some(i));
        }
        if collision {
            candidates.insert("src/names.rs".into(), None);
        }
        index.exports.finish(&candidates);
        let mut calls = Vec::new();
        index.resolve(&mut |edge| calls.push((edge.from_id, edge.to_id)));
        calls
    };
    let caller = r#"
fn fill() { if full() { abort(); } }
fn width_of<T>() -> usize { size::<T>() }
fn before() { abort(); let abort = callback(); abort(); }
fn init() { let abort = abort(); }
fn parameter(abort: fn()) { abort(); }
fn nested() { { let abort = other(); abort(); } }
fn alias() { abort(); use crate::elsewhere::stop as abort; }
fn local() { abort(); fn abort() {} }
fn glob() { use crate::elsewhere::*; abort(); }
fn nested_callback() { call(|abort| abort()); }
fn pattern(x: Option<F>) { if let Some(abort) = x { abort(); } }
fn wrong() { abort(0); }
fn qualified() { other::abort(); }
fn macro_only() { unreachable!(); assert!(false); check!(abort()); }
"#;
    let expected: Vec<(String, String)> = vec![
        ("src/caller.rt:fill".into(), "src/process.rt:abort".into()),
        (
            "src/caller.rt:width_of".into(),
            "src/process.rt:width".into(),
        ),
        ("src/caller.rt:before".into(), "src/process.rt:abort".into()),
        ("src/caller.rt:init".into(), "src/process.rt:abort".into()),
    ];
    assert_eq!(run(ROOT, PRELUDE, caller, false), expected);
    const CALL: &str = "fn fill() { abort(); }";
    for hiding in [
        "fn abort() {}",
        "use crate::other::abort;",
        "use crate::other::*;",
    ] {
        assert!(run(ROOT, PRELUDE, &format!("{CALL} {hiding}"), false).is_empty());
    }
    for names in [
        "use crate::process::abort;",
        "pub use crate::process::*;",
        "#[cfg(enabled)] pub use crate::process::abort;",
    ] {
        assert!(run(ROOT, names, CALL, false).is_empty());
    }
    for root in [
        "mod names; mod process; mod caller;",
        r#"#[cfg(enabled)] #[lang = "prelude"] mod names; mod process; mod caller;"#,
        r#"#[lang = "prelude"] mod names; #[lang = "prelude"] mod more; mod process; mod caller;"#,
        r#"extern crate std; #[lang = "prelude"] mod names; mod process; mod caller;"#,
    ] {
        assert!(run(root, PRELUDE, CALL, false).is_empty());
    }
    assert!(run(ROOT, PRELUDE, CALL, true).is_empty());
}

#[test]
fn rattle_reference_fields_and_local_results_follow_declared_types() {
    let slices = file(
        "lib/src/slice.rt",
        r#"
#[lang = "ref_slice"]
struct Data<'a, T> { marker: &'a T }
impl<'a, T> Data<'a, T> { pub fn len(self) -> usize { 0 } }
"#,
    );
    let text = file(
        "lib/src/text.rt",
        r#"
#[lang = "ref_str"]
struct Text<'a> { bytes: &'a [u8], fixed: &'a [u8; 4] }
impl<'a> Text<'a> {
    pub fn as_data(self) -> &'a [u8] { self.bytes }
    pub fn direct(self) -> usize { self.bytes.len() }
    pub fn wrong_field(self) -> usize { self.fixed.len() }
    pub fn local(self) -> usize { let bytes = self.bytes; bytes.len() }
    pub fn tuple(self) -> usize { let (bytes, other) = (self.bytes, unknown()); bytes.len() }
    pub fn other(self) -> usize { let (bytes, other) = (self.bytes, unknown()); other.len() }
    pub fn rebinding(self) -> usize { let x = self.bytes; let x = other(); x.len() }
}
"#,
    );
    let callers = file(
        "lib/src/caller.rt",
        r#"
fn result(x: &str) -> usize { let local = x.as_data(); local.len() }
fn chained(x: &str) -> usize { x.as_data().len() }
fn annotation() -> usize { let a: &[u8] = get(); a.len() }
fn wrong_arity(x: &str) -> usize { x.as_data(0).len() }
fn private(x: &str) -> usize { x.bytes.len() }
fn shadowed(x: &str) -> usize { let x = other(); let y = x.as_data(); y.len() }
fn inner(x: &str) -> usize { let y = x.as_data(); { let y = unknown(); y.len() } }
fn dynamic(x: &str) -> usize { let y = x.as_data(); call(|| y.len()) }
"#,
    );
    let mut index = References::default();
    for f in [&callers, &text, &slices] {
        super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
    }
    let mut hits = Vec::new();
    index.resolve(&mut |e| {
        if e.to_id == "lib/src/slice.rt:len" {
            hits.push(e.from_id);
        }
    });
    assert_eq!(
        hits,
        [
            "lib/src/caller.rt:result",
            "lib/src/caller.rt:chained",
            "lib/src/caller.rt:annotation",
            "lib/src/text.rt:direct",
            "lib/src/text.rt:local",
            "lib/src/text.rt:tuple",
        ]
    );
}

#[test]
fn rattle_named_crate_paths_require_visible_declared_owners() {
    let run = |math: &str, imp: &str, duplicate: bool| {
        let files = [
            file(
                "src/math/ops.rt",
                r#"
                pub(crate) struct Value { n: usize }
                impl Value {
                    pub(super) fn increment(self) -> Self { self }
                    pub fn get(self) -> usize { self.n }
                    fn hidden(self) {}
                }
            "#,
            ),
            file(
                "src/math/read.rt",
                &format!(
                    r#"{imp}
                fn local(x: V) -> usize {{ x.increment().get() }}
                fn closure(x: V) {{ run(|| x.get()); }}
                impl<T> Wrapper<T> {{ fn generic(x: V) {{ x.get(); }} }}
                impl Trait for Wrapper {{ fn via_trait(x: V) {{ x.get(); }} }}
                fn bad(x: V) {{ x.hidden(); }}
                fn wrong(x: V) {{ x.get(0); }}
                fn shadow<V>(x: V) {{ x.get(); }}
                fn shadow_local(x: V) {{ let x = other(); x.get(); }}
            "#
                ),
            ),
            file("src/lib.rt", "mod math; mod outer;"),
            file("src/math.rt", math),
            file(
                "src/outer.rt",
                "use crate::math::ops::Value; fn outside(x:Value) { x.increment(); }",
            ),
        ];
        let mut index = References::default();
        let mut candidates = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            super::project(f, None, &mut |_| {}, Some(&mut index)).expect("projection");
            candidates.insert(f.path.replace(".rt", ".rs"), Some(i));
        }
        if duplicate {
            candidates.insert("src/math/ops.rs".into(), None);
        }
        index.exports.finish(&candidates);
        let mut calls = Vec::new();
        index.resolve(&mut |e| calls.push((e.from_id, e.to_id)));
        calls.sort();
        calls
    };
    const IMP: &str = "use crate::math::ops::Value as V;";
    const MATH: &str = "pub(crate) mod ops; mod read;";
    assert_eq!(
        run(MATH, IMP, false),
        vec![
            (
                "src/math/read.rt:local".into(),
                "src/math/ops.rt:get".into()
            ),
            (
                "src/math/read.rt:local".into(),
                "src/math/ops.rt:increment".into()
            ),
        ]
    );
    assert!(run("mod read;", IMP, false).is_empty());
    assert!(run("#[cfg(flag)] mod ops; mod read;", IMP, false).is_empty());
    assert!(run(
        MATH,
        "#[cfg(flag)] use crate::math::ops::Value as V;",
        false
    )
    .is_empty());
    assert!(run(MATH, IMP, true).is_empty());
}

#[test]
fn rattle_project_alias_resolves_both_the_module_and_its_function() {
    // RattleReference.Names.Scopes.lookup_here resolves pick to leaf.
    for full in [false, true] {
        let mut inv = crate::model::Inventory {
            full,
            key: "repo".into(),
            files: [
                (
                    "lib.rt",
                    "mod dep;\nuse dep::leaf as pick;\nfn run() { pick(); }",
                ),
                ("dep.rt", "pub fn leaf() {}"),
            ]
            .into_iter()
            .map(|(path, src)| File {
                path: path.into(),
                id: format!("repo:file:{path}"),
                language: "Rattle".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if matches!(r.kind.as_str(), "IMPORTS" | "CALLS") {
                    edges.push((r.kind, r.from_id, r.to_id, r.resolution, r.confidence));
                }
            },
            None,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for (kind, from, to, confidence) in [
            ("IMPORTS", ":file:lib.rt", ":file:dep.rt", 0.88),
            (
                "CALLS",
                ":lib.rt:function:run",
                ":dep.rt:function:leaf",
                0.86,
            ),
        ] {
            let matching = edges
                .iter()
                .filter(|r| r.0 == kind && r.1.ends_with(from))
                .collect::<Vec<_>>();
            assert_eq!(matching.len(), 1, "full={full}: {edges:?}");
            let r = matching[0];
            assert!(r.2.ends_with(to), "{r:?}");
            assert_eq!(r.3, "import_resolved");
            assert_eq!(r.4, confidence);
        }
    }
}
