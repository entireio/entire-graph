//! Unsized reference types have language-defined representations. Keep
//! receiver and declaration evidence separate until every module has been
//! projected. Attribute names, never guessed struct spellings, choose owners.
use super::{line, spelling, Evidence, File, HashMap, Node, Relation, Scope, Symbol};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Kind {
    Slice,
    MutSlice,
    Str,
}

type Targets<'a> = HashMap<&'a str, Option<&'a Symbol>>;

#[derive(Default)]
pub(super) struct References<'a> {
    owners: HashMap<(&'a str, Kind), Option<Targets<'a>>>,
    calls: Vec<(&'a Symbol, Kind, &'a str, usize)>,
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
fn inherent(method: Node, src: &[u8]) -> Option<&[u8]> {
    let owner = method.parent()?.parent()?;
    if owner.ty() != b"impl_item"
        || owner.parent()?.ty() != b"source_file"
        || owner.field(b"trait").is_some()
        || owner.child(b"where_clause").is_some()
        || method.child(b"where_clause").is_some()
        || method.field(b"type_parameters").is_some()
        || method.field(b"parameters")?.text(src) != b"(self)"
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
    Some(ty.field(b"type")?.text(src))
}

impl<'a> References<'a> {
    pub(super) fn declarations(&mut self, file: &'a File, tree: Node, headers: &[(usize, Node)]) {
        let src = &file.content;
        let mut lang = None;
        for n in tree.children() {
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
            let mut targets = Targets::new();
            for &(index, method) in headers {
                let symbol = &file.symbols[index];
                if symbol.kind == "method" && inherent(method, src) == Some(name.text(src)) {
                    targets
                        .entry(symbol.name.as_str())
                        .and_modify(|t| *t = None)
                        .or_insert(Some(symbol));
                }
            }
            self.owners
                .entry((root(&file.path), kind))
                .and_modify(|t| *t = None)
                .or_insert(Some(targets));
        }
    }

    pub(super) fn call(
        &mut self,
        n: Node,
        file: &'a File,
        owner: &'a Symbol,
        scopes: &[Scope<'_>],
        scope: usize,
    ) -> Option<()> {
        let src = &file.content;
        let fun = n
            .field(b"function")
            .filter(|f| f.ty() == b"field_expression")?;
        let recv = fun.field(b"value").filter(|r| r.ty() == b"identifier")?;
        let name = fun
            .field(b"field")
            .filter(|m| m.ty() == b"field_identifier")?;
        if n.field(b"arguments")?.text(src) != b"()" {
            return None;
        }
        let var = spelling(recv, src);
        let mut at = Some(scope);
        while let Some(i) = at {
            let level = &scopes[i];
            if level
                .locals
                .get(&var)
                .is_some_and(|&start| start <= recv.start())
            {
                return None;
            }
            if level.names.contains_key(&var) {
                break;
            }
            at = level.parent;
        }
        let mut parent = n.parent()?;
        while parent.ty() != b"function_item" {
            if matches!(
                parent.ty(),
                b"closure_expression" | b"const_item" | b"static_item"
            ) {
                return None;
            }
            parent = parent.parent()?;
        }
        if parent.start() != owner.source_start_byte {
            return None;
        }
        let param = parent
            .field(b"parameters")?
            .children()
            .into_iter()
            .find(|p| {
                p.field(b"pattern")
                    .is_some_and(|pat| pat.ty() == b"identifier" && pat.text(src) == recv.text(src))
            })?;
        let reference = param
            .field(b"type")
            .filter(|t| t.ty() == b"reference_type")?;
        let ty = reference.field(b"type")?;
        let mutable = reference.child(b"mutable_specifier").is_some();
        let kind = match ty.ty() {
            b"array_type" if ty.field(b"length").is_none() => {
                if mutable {
                    Kind::MutSlice
                } else {
                    Kind::Slice
                }
            }
            b"primitive_type" if !mutable && ty.text(src) == b"str" => Kind::Str,
            _ => return None,
        };
        self.calls.push((
            owner,
            kind,
            std::str::from_utf8(name.text(src)).ok()?,
            line(name),
        ));
        Some(())
    }

    pub(super) fn resolve(self, emit: &mut dyn FnMut(Relation)) {
        for (from, kind, name, at) in self.calls {
            let Some(Some(targets)) = self.owners.get(&(root(&from.file_path), kind)) else {
                continue;
            };
            let Some(Some(to)) = targets.get(name) else {
                continue;
            };
            if from.id == to.id {
                continue;
            }
            emit(Relation {
                from_id: from.id.clone(),
                to_id: to.id.clone(),
                kind: "CALLS".into(),
                confidence: 0.92,
                reason: "Rattle reference parameter resolves through its language item".into(),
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

#[test]
fn rattle_language_items_respect_typed_parameters_and_scope() {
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
                let name = spelling(n.field(b"name").expect("name"), src);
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
    let callers = file(
        "lib/src/user.rt",
        r#"
fn count(xs: &[u8]) -> usize { xs.len() }
fn chars<'a>(s: &'a str) -> usize { s.len() }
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
            super::project(f, &mut |_| {}, Some(&mut index)).expect("projection");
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
}
