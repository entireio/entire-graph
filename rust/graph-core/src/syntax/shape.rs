//! What the syntax tree of one file tells the bare-call rule (`edges::reach`):
//! the types the file declares with their bases, the methods of those types,
//! and how each name is used in a method. Only positions the reader fully
//! recognises are recorded; the rule judges nothing else.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Class,
    /// A Kotlin companion object, whose members its outer class sees.
    Companion,
    /// A Swift protocol: any type can adopt it in another file.
    Protocol,
    /// A Swift extension; `name` is the type it extends.
    Extension,
}

struct Type {
    kind: Kind,
    name: String,
    /// The type around this one, and the namespace body holding both.
    parent: Option<usize>,
    space: usize,
    /// The bases by simple name, None where the header names one another way
    /// or another file can add to the type.
    bases: Option<Vec<String>>,
    companion: Option<usize>,
}

struct Method {
    span: Range<usize>,
    owner: usize,
    /// False for an extension function and for a body holding a class.
    judged: bool,
}

/// One use of a name in a method: a plain call `name(...)` outside every
/// closure, or anything else.
struct Use {
    span: Range<usize>,
    plain: bool,
}

pub(crate) struct Shape {
    swift: bool,
    types: Vec<Type>,
    /// In source order.
    methods: Vec<Method>,
    /// By name, then in source order.
    uses: Vec<Use>,
    /// The types of each name, None for a name that may mean something else.
    named: HashMap<String, Option<usize>>,
    extensions: HashMap<String, Vec<usize>>,
    /// The words of the file's imports.
    imported: std::collections::HashSet<String>,
}

#[derive(Clone, Copy)]
enum Place {
    /// Between the declarations of a type or, for None, of a namespace body.
    Members(Option<usize>, usize),
    /// In a method, `true` in a closure or a local function of it.
    Code(usize, bool),
    /// The callee of a plain call in a method.
    Callee,
    /// In a heritage clause, an initializer or a construct not known here.
    Other,
}

/// The languages the rule covers.
pub(crate) fn known(language: &str) -> bool {
    matches!(language, "Java" | "C#" | "Kotlin" | "Scala" | "Swift")
}

/// None for a file that does not parse without an error or that has a
/// construct bringing members of another class into scope: a static,
/// wildcard or star import, a Scala export, self type or package object, a
/// Lombok `@Delegate`.
pub(crate) fn read(path: &str, language: &str, src: &[u8]) -> Option<Shape> {
    let (_, grammar) = grammar_for(language, path, false, false).filter(|_| known(language))?;
    let tree = Parser::new(grammar).parse(src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let mut shape = Shape {
        swift: language == "Swift",
        types: vec![],
        methods: vec![],
        uses: vec![],
        named: HashMap::new(),
        extensions: HashMap::new(),
        imported: Default::default(),
    };
    let mut spaces = 0;
    let mut stack = vec![(root, Place::Members(None, 0))];
    while let Some((n, place)) = stack.pop() {
        let ty = n.ty();
        let kids = n.all_children();
        let push = |stack: &mut Vec<_>, place| {
            stack.extend(kids.iter().rev().map(|&k| (k, place)));
        };
        if opens(language, n, &kids, src) {
            return None;
        }
        if matches!(
            ty,
            b"import_declaration" | b"import_header" | b"using_directive"
        ) {
            let text = String::from_utf8_lossy(n.text(src));
            let words = text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$');
            shape.imported.extend(words.map(str::to_owned));
            continue;
        }
        match place {
            Place::Members(owner, space) => {
                if is_type(ty) {
                    let id = shape.open(language, n, &kids, src, owner, space);
                    // The rest of the header holds expressions at most.
                    stack.extend(kids.iter().rev().map(|&k| {
                        let place = if is_body(k.ty()) {
                            Place::Members(Some(id), space)
                        } else {
                            Place::Other
                        };
                        (k, place)
                    }));
                } else if let Some(owner) = owner.filter(|_| is_method(ty)) {
                    shape.methods.push(Method {
                        span: n.start()..n.end(),
                        owner,
                        judged: !extends(language, &kids, src),
                    });
                    push(&mut stack, Place::Code(shape.methods.len() - 1, false));
                } else if n.id == root.id || is_body(ty) || ty == b"enum_body_declarations" {
                    push(&mut stack, place);
                } else if owner.is_none()
                    && matches!(
                        ty,
                        b"namespace_declaration"
                            | b"file_scoped_namespace_declaration"
                            | b"package_clause"
                    )
                {
                    spaces += 1;
                    push(&mut stack, Place::Members(None, spaces));
                } else {
                    push(&mut stack, Place::Other);
                }
            }
            Place::Code(method, closure) => {
                if is_type(ty) || is_body(ty) {
                    shape.methods[method].judged = false;
                }
                if kids.is_empty() && word(n.text(src)) {
                    shape.uses.push(Use {
                        span: n.start()..n.end(),
                        plain: false,
                    });
                }
                let inner = closure || is_method(ty) || is_closure(ty);
                let callee = callee(language, n, &kids, src).filter(|_| !inner);
                stack.extend(kids.iter().rev().map(|&k| {
                    let place = if callee.is_some_and(|c| c.id == k.id) {
                        Place::Callee
                    } else {
                        // `{ case x => }` is a function outside a `match`.
                        let case = k.ty() == b"case_block"
                            && !matches!(ty, b"match_expression" | b"catch_clause");
                        Place::Code(method, inner || case)
                    };
                    (k, place)
                }));
            }
            Place::Callee => shape.uses.push(Use {
                span: n.start()..n.end(),
                plain: true,
            }),
            Place::Other => {
                // A type or an alias here can be what a base name means.
                if is_type(ty) || is_alias(ty) {
                    shape.named.insert(name(n, &kids, src), None);
                }
                push(&mut stack, place);
            }
        }
    }
    let key = |u: &Use| (&src[u.span.clone()], u.span.start);
    shape.uses.sort_unstable_by(|a, b| key(a).cmp(&key(b)));
    Some(shape)
}

impl Shape {
    fn open(
        &mut self,
        language: &str,
        n: Node,
        kids: &[Node],
        src: &[u8],
        parent: Option<usize>,
        space: usize,
    ) -> usize {
        let id = self.types.len();
        let kind = match n.ty() {
            b"companion_object" => Kind::Companion,
            b"protocol_declaration" => Kind::Protocol,
            _ if kids.iter().any(|k| k.ty() == b"extension") => Kind::Extension,
            _ => Kind::Class,
        };
        let name = name(n, kids, src);
        match kind {
            Kind::Companion => {
                if let Some(outer) = parent {
                    self.types[outer].companion = Some(id);
                }
            }
            Kind::Extension => self.extensions.entry(name.clone()).or_default().push(id),
            _ => {
                self.named
                    .entry(name.clone())
                    .and_modify(|t| *t = None)
                    .or_insert(Some(id));
            }
        }
        self.types.push(Type {
            kind,
            name,
            parent,
            space,
            bases: header(language, kids, src),
            companion: None,
        });
        id
    }

    /// Whether every use of `name` in the method at `from` is a plain call
    /// that provably cannot mean the method at `to`: its class is neither
    /// the caller's, nor one around it, nor a base of either, nor a
    /// companion, extension or namesake of one of these.
    pub(crate) fn misses(
        &self,
        src: &[u8],
        from: Range<usize>,
        name: &str,
        to: Range<usize>,
    ) -> bool {
        let method = |span: Range<usize>| {
            let at = self.methods.partition_point(|m| m.span.start < span.start);
            self.methods.get(at).filter(|m| m.span == span)
        };
        let (Some(caller), Some(target)) = (method(from), method(to)) else {
            return false;
        };
        if !caller.judged || self.imported.contains(name) {
            return false;
        }
        let first = self.uses.partition_point(|u| {
            (&src[u.span.clone()], u.span.start) < (name.as_bytes(), caller.span.start)
        });
        let mut uses = self.uses[first..]
            .iter()
            .take_while(|u| {
                &src[u.span.clone()] == name.as_bytes() && u.span.start < caller.span.end
            })
            .peekable();
        if uses.peek().is_none() || uses.any(|u| !u.plain) {
            return false;
        }
        let owner = &self.types[target.owner];
        let declared = match owner.kind {
            Kind::Class | Kind::Companion => true,
            Kind::Protocol => false,
            Kind::Extension => self
                .extended(owner)
                .is_some_and(|t| self.types[t].kind == Kind::Class),
        };
        declared
            && self.reach(caller.owner).is_some_and(|reach| {
                reach.iter().all(|&t| {
                    let namesake = !owner.name.is_empty() && self.types[t].name == owner.name;
                    t != target.owner && !namesake
                })
            })
    }

    /// The types whose members a bare name in a method of `owner` can mean,
    /// None where one of them is not known completely.
    fn reach(&self, owner: usize) -> Option<Vec<usize>> {
        let mut reach = vec![];
        let mut around = Some(owner);
        while let Some(at) = around {
            reach.push(at);
            around = self.types[at].parent;
            if self.types[at].kind == Kind::Protocol || reach.len() > 64 {
                return None;
            }
        }
        let mut next = 0;
        while next < reach.len() {
            let t = &self.types[reach[next]];
            next += 1;
            let mut more: Vec<usize> = t.companion.into_iter().collect();
            if t.kind == Kind::Extension {
                let extended = self.extended(t)?;
                if self.types[extended].kind == Kind::Protocol {
                    return None;
                }
                more.push(extended);
            } else {
                more.extend(self.extensions.get(&t.name).into_iter().flatten());
            }
            for base in t.bases.as_ref()? {
                more.push(self.base(t, base)?);
            }
            // A longer list is not worth following for one call.
            if reach.len() + more.len() > 64 {
                return None;
            }
            for t in more {
                if !reach.contains(&t) {
                    reach.push(t);
                }
            }
        }
        Some(reach)
    }

    /// The type of this file a top-level extension extends.
    fn extended(&self, extension: &Type) -> Option<usize> {
        self.base(extension, &extension.name)
    }

    /// The one type of this file that `name` means in the header of `of`: a
    /// member of a type around it, or a neighbour in the same namespace.
    fn base(&self, of: &Type, name: &str) -> Option<usize> {
        let id = (*self.named.get(name)?)?;
        let base = &self.types[id];
        if self.imported.contains(name) {
            return None;
        }
        let mut around = of.parent;
        loop {
            if base.parent == around {
                return (around.is_some() || base.space == of.space).then_some(id);
            }
            // A Swift extension in another file can add a nearer type.
            if self.swift {
                return None;
            }
            around = self.types[around?].parent;
        }
    }
}

fn is_type(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"class_declaration"
            | b"interface_declaration"
            | b"enum_declaration"
            | b"record_declaration"
            | b"struct_declaration"
            | b"object_declaration"
            | b"companion_object"
            | b"class_definition"
            | b"trait_definition"
            | b"object_definition"
            | b"enum_definition"
            | b"protocol_declaration"
            | b"annotation_type_declaration"
    )
}

fn is_alias(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"type_alias" | b"typealias_declaration" | b"type_definition"
    )
}

fn is_body(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"class_body"
            | b"interface_body"
            | b"enum_body"
            | b"enum_class_body"
            | b"declaration_list"
            | b"template_body"
            | b"protocol_body"
    )
}

fn is_method(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"method_declaration"
            | b"constructor_declaration"
            | b"function_declaration"
            | b"function_definition"
            | b"init_declaration"
            | b"local_function_statement"
    )
}

fn is_closure(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"lambda_expression"
            | b"anonymous_method_expression"
            | b"lambda_literal"
            | b"anonymous_function"
    )
}

fn opens(language: &str, n: Node, kids: &[Node], src: &[u8]) -> bool {
    let has = |ty: &[u8]| kids.iter().any(|k| k.ty() == ty);
    match (language, n.ty()) {
        ("Java", b"import_declaration") => has(b"static") || has(b"asterisk"),
        ("Java", b"marker_annotation" | b"annotation") => n
            .field(b"name")
            .is_some_and(|name| name.text(src).ends_with(b"Delegate")),
        ("C#", b"using_directive") => has(b"static"),
        ("Kotlin", b"import_header") => has(b"wildcard_import"),
        ("Scala", b"import_declaration") => n.text(src).iter().any(|b| matches!(b, b'_' | b'*')),
        ("Scala", b"self_type" | b"export_declaration" | b"package_object") => true,
        _ => false,
    }
}

// Whether a method is an extension function: a Kotlin receiver before the
// name, a C# `this` parameter, or a Swift `where` clause that can bound
// `Self`.
fn extends(language: &str, kids: &[Node], src: &[u8]) -> bool {
    match language {
        "Kotlin" => {
            let name = kids.iter().position(|k| k.ty() == b"simple_identifier");
            name.is_none_or(|at| {
                kids[..at]
                    .iter()
                    .any(|k| named(*k) && !matches!(k.ty(), b"modifiers" | b"type_parameters"))
            })
        }
        "C#" => kids.iter().any(|k| {
            let list = k.text(src).strip_prefix(b"(").unwrap_or_default();
            k.ty() == b"parameter_list" && list.trim_ascii_start().starts_with(b"this ")
        }),
        "Swift" => kids.iter().any(|k| k.ty() == b"type_constraints"),
        _ => false,
    }
}

// The callee of a call spelled `name(...)`, without a receiver, type
// arguments or a block argument alone.
fn callee(language: &str, n: Node, kids: &[Node], src: &[u8]) -> Option<Node> {
    let callee = match (language, n.ty()) {
        ("Java", b"method_invocation") if n.field(b"object").is_none() => n.field(b"name"),
        ("C#", b"invocation_expression") => n.field(b"function"),
        ("Scala", b"call_expression") => n
            .field(b"arguments")
            .filter(|a| a.ty() == b"arguments")
            .and_then(|_| n.field(b"function")),
        ("Kotlin" | "Swift", b"call_expression") => kids
            .last()
            .filter(|k| k.ty() == b"call_suffix" && k.child(b"value_arguments").is_some())
            .and(kids.first().copied()),
        _ => None,
    }?;
    let before = src[..callee.start()].trim_ascii_end();
    (matches!(callee.ty(), b"identifier" | b"simple_identifier")
        && !before.ends_with(b".")
        && !before.ends_with(b"->"))
    .then_some(callee)
}

fn word(text: &[u8]) -> bool {
    text.first().is_some_and(|&b| {
        b.is_ascii_alphabetic() || matches!(b, b'_' | b'$' | b'`' | b'@') || b >= 0x80
    })
}

fn named(n: Node) -> bool {
    unsafe { ts_node_is_named(n) }
}

fn comment(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"comment" | b"line_comment" | b"block_comment" | b"multiline_comment"
    )
}

// The simple name of a declared type, with the number of its type parameters
// in C#, where `Repo` and `Repo<T>` are two types. Empty where it has none.
fn name(n: Node, kids: &[Node], src: &[u8]) -> String {
    let node = n.field(b"name").or_else(|| {
        let names: [&[u8]; 3] = [b"type_identifier", b"identifier", b"simple_identifier"];
        kids.iter().copied().find(|k| names.contains(&k.ty()))
    });
    let mut name = node.map_or(String::new(), |n| clean(n.text(src)));
    if let Some(list) = kids.iter().find(|k| k.ty() == b"type_parameter_list") {
        name += &format!("`{}", list.children().len());
    }
    name
}

fn clean(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    text.trim_matches('`').trim_start_matches('@').to_owned()
}

// The bases a type's header names, each by one identifier. None for a header
// with a part not known here, and for a type another declaration completes:
// C# `partial`, Kotlin `expect`, a Scala annotation (a macro).
fn header(language: &str, kids: &[Node], src: &[u8]) -> Option<Vec<String>> {
    let mut out = vec![];
    for kid in kids.iter().filter(|k| named(**k)) {
        let ty = kid.ty();
        match ty {
            _ if comment(ty) || is_body(ty) => {}
            b"superclass"
            | b"super_interfaces"
            | b"extends_interfaces"
            | b"base_list"
            | b"extends_clause"
            | b"delegation_specifier"
            | b"inheritance_specifier" => bases(*kid, src, &mut out)?,
            b"modifiers" | b"modifier" => {
                let text = kid.text(src);
                let mut words = text.split(|b| !b.is_ascii_alphanumeric());
                if words.any(|w| w == b"partial" || w == b"expect") {
                    return None;
                }
            }
            b"annotation" if language == "Scala" => return None,
            b"identifier"
            | b"type_identifier"
            | b"simple_identifier"
            | b"type_parameters"
            | b"type_parameter_list"
            | b"parameter_list"
            | b"formal_parameters"
            | b"primary_constructor"
            | b"class_parameters"
            | b"type_parameter_constraints_clause"
            | b"permits"
            | b"access_modifier"
            | b"attribute_list" => {}
            b"user_type" if kid.children().len() == 1 => {}
            _ => return None,
        }
    }
    Some(out)
}

fn bases(clause: Node, src: &[u8], out: &mut Vec<String>) -> Option<()> {
    let mut stack = vec![clause];
    while let Some(n) = stack.pop() {
        let kids = n.children();
        match n.ty() {
            ty if comment(ty) => {}
            b"identifier" | b"type_identifier" | b"simple_identifier" => {
                out.push(clean(n.text(src)));
            }
            b"generic_name" => {
                let arity = kids.last()?.children().len();
                out.push(format!("{}`{arity}", clean(kids.first()?.text(src))));
            }
            b"type_arguments" | b"value_arguments" | b"argument_list" | b"arguments" => {}
            // `I by expression`: only the type is a base.
            b"explicit_delegation" => stack.extend(kids.first()),
            // A second name here is a path, `Outer.Base`.
            b"user_type" if kids.iter().filter(|k| k.ty() == b"type_identifier").count() != 1 => {
                return None;
            }
            b"superclass"
            | b"super_interfaces"
            | b"extends_interfaces"
            | b"type_list"
            | b"base_list"
            | b"extends_clause"
            | b"delegation_specifier"
            | b"inheritance_specifier"
            | b"constructor_invocation"
            | b"primary_constructor_base_type"
            | b"user_type"
            | b"generic_type"
            | b"compound_type" => stack.extend(kids),
            _ => return None,
        }
    }
    Some(())
}
