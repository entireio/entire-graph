//! The outline of a source file as the bare-call reach rule needs it: the
//! type declarations around each position with the bases their headers name,
//! and every place the reader does not recognise. The rule judges a call only
//! where this outline is complete, so an unknown node is recorded as such and
//! never skipped.
use super::*;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Type,
    /// A Swift extension; `name` is the dotted type it extends.
    Extension,
    /// The body of an anonymous class or object.
    Object,
    /// Code in which a bare name can mean a member of a receiver.
    Closure,
    /// A Groovy method; the other languages need no scope for one.
    Function,
    /// A construct the reader does not know.
    Unknown,
}

#[derive(Debug)]
pub(crate) struct Scope {
    pub(crate) kind: Kind,
    pub(crate) span: Range<usize>,
    pub(crate) parent: Option<usize>,
    pub(crate) name: String,
    /// The last name of each declared base, None where the header has a part
    /// the reader does not know.
    pub(crate) bases: Option<Vec<String>>,
    /// The names of the annotations on the declaration.
    pub(crate) marks: Vec<String>,
    /// Whether the body brings in members no declaration shows (Lombok or
    /// Groovy `@Delegate`, a Scala `export`).
    pub(crate) adds: bool,
}

#[derive(Default, Debug)]
pub(crate) struct Shape {
    /// In source order, an outer scope before the ones it holds.
    pub(crate) scopes: Vec<Scope>,
    pub(crate) errors: Vec<Range<usize>>,
    /// Functions with a receiver or a bound on `Self` that only the tree
    /// shows.
    pub(crate) receivers: Vec<Range<usize>>,
}

impl Shape {
    fn open(
        &mut self,
        parent: Option<usize>,
        kind: Kind,
        span: Range<usize>,
        name: String,
        bases: Option<Vec<String>>,
        marks: Vec<String>,
    ) -> Option<usize> {
        self.scopes.push(Scope {
            kind,
            span,
            parent,
            name,
            bases,
            marks,
            adds: false,
        });
        Some(self.scopes.len() - 1)
    }
}

/// The languages `read` knows.
pub(crate) fn known(language: &str) -> bool {
    matches!(
        language,
        "Java" | "C#" | "C++" | "Kotlin" | "Scala" | "Swift" | "Dart" | "Groovy"
    )
}

/// The syntax tree the declarations of a file were read from, over the same
/// masked bytes. None for a source that does not parse in time.
pub(super) fn tree(path: &str, language: &str, src: &[u8]) -> Option<Tree> {
    if language == "C++" {
        return c_family::dialect_tree(src, true);
    }
    let (lang, grammar) = grammar_for(language, path, false, false)?;
    let mut masked = match lang {
        Language::Java => mask::java(src),
        Language::CSharp => mask::csharp(src),
        Language::Kotlin => mask::kotlin(src, path.ends_with(".kts")),
        Language::Swift => mask::swift(src),
        Language::Rust => mask::rust(src),
        _ => module_sites::masked(lang, src).into_owned(),
    };
    if let Some(names) = mask::names_for(lang).filter(|_| !masked.is_ascii()) {
        mask::identifiers(&mut masked, names);
    }
    let mut parser = Parser::new(grammar);
    let first = parser.parse(&masked)?;
    let mut tree = reparse::recover(&mut parser, first, &masked, lang);
    for _ in 0..4 {
        let root = unsafe { ts_tree_root_node(tree.0) };
        if lang != Language::Kotlin || !mask::kotlin_lost(root, &mut masked) {
            break;
        }
        let next = parser.parse(&masked)?;
        tree = reparse::recover(&mut parser, next, &masked, lang);
    }
    Some(tree)
}

/// The outline of a file, None for one that does not parse.
pub(crate) fn read(path: &str, language: &str, src: &[u8]) -> Option<Shape> {
    if language == "Groovy" {
        return Some(groovy::outline(src));
    }
    let tree = tree(path, language, src)?;
    Some(outline(unsafe { ts_tree_root_node(tree.0) }, language, src))
}

#[derive(Clone, Copy)]
struct Place {
    parent: Option<usize>,
    /// Inside the code of a member rather than between declarations.
    code: bool,
    depth: usize,
    /// Where the node around this one ends.
    end: usize,
}

/// `read` of a tree at hand.
pub(super) fn outline(root: Node, language: &str, src: &[u8]) -> Shape {
    let mut shape = Shape::default();
    let start = Place {
        parent: None,
        code: false,
        depth: 0,
        end: src.len(),
    };
    let mut stack: Vec<(Node, Place)> = vec![];
    push_children(&mut stack, root, start);
    while let Some((n, place)) = stack.pop() {
        let ty = n.ty();
        if ty == b"ERROR" || unsafe { ts_node_is_missing(n) } {
            // The declaration an open brace in an error belongs to is lost,
            // and what follows it may stand in its body.
            let kids = n.all_children();
            let count = |brace: &[u8]| kids.iter().filter(|k| k.ty() == brace).count();
            let lost = count(b"{") > count(b"}");
            shape
                .errors
                .push(n.start()..if lost { place.end } else { n.end() });
        }
        // A deeper tree is not read: what it holds is unknown.
        if place.depth > 512 {
            shape.errors.push(n.start()..n.end());
            continue;
        }
        let below = |parent, code| Place {
            parent,
            code,
            depth: place.depth + 1,
            end: n.end(),
        };
        if is_type(language, n) {
            let kids = n.all_children();
            let swift = kids.iter().any(|k| k.ty() == b"extension") && language == "Swift";
            let kind = if swift { Kind::Extension } else { Kind::Type };
            let name = type_name(language, n, &kids, src);
            let id = shape.open(
                place.parent,
                kind,
                n.start()..n.end(),
                name,
                header(&kids, src),
                marks(&kids, src),
            );
            // The header holds code too (constructor arguments).
            for kid in kids.into_iter().rev() {
                stack.push((kid, below(id, !is_body(kid.ty()))));
            }
            continue;
        }
        if let Some(body) = object_body(language, n) {
            let id = shape.open(
                place.parent,
                Kind::Object,
                body.start()..body.end(),
                String::new(),
                object_bases(language, n, src),
                vec![],
            );
            for kid in n.all_children().into_iter().rev() {
                let inside = kid.id == body.id;
                let place = if inside {
                    below(id, false)
                } else {
                    below(place.parent, true)
                };
                stack.push((kid, place));
            }
            continue;
        }
        let receiver = has_receiver(language, n, src);
        if receiver {
            shape.receivers.push(n.start()..n.end());
        }
        if closure(language, ty) || receiver && place.code {
            let id = shape.open(
                place.parent,
                Kind::Closure,
                n.start()..n.end(),
                String::new(),
                None,
                vec![],
            );
            push_children(&mut stack, n, below(id, true));
            continue;
        }
        if adds_members(language, n, src) {
            if let Some(at) = place.parent {
                shape.scopes[at].adds = true;
            }
        }
        if place.code {
            // These languages have no local functions: one inside other
            // code is a declaration the grammar read as something else.
            if matches!(language, "Java" | "C++")
                && matches!(ty, b"method_declaration" | b"function_definition")
            {
                let id = shape.open(
                    place.parent,
                    Kind::Unknown,
                    n.start()..n.end(),
                    String::new(),
                    None,
                    vec![],
                );
                push_children(&mut stack, n, below(id, true));
                continue;
            }
            push_children(&mut stack, n, below(place.parent, true));
            continue;
        }
        if !named(n) || transparent(ty) {
            push_children(&mut stack, n, below(place.parent, false));
        } else if member(ty) || ty == b"block" && language == "Java" {
            push_children(&mut stack, n, below(place.parent, true));
        } else {
            let name = String::from_utf8_lossy(ty).into_owned();
            let id = shape.open(
                place.parent,
                Kind::Unknown,
                n.start()..n.end(),
                name,
                None,
                vec![],
            );
            push_children(&mut stack, n, below(id, true));
        }
    }
    merge(&mut shape.errors);
    shape
}

/// Joins ranges that touch, so that `overlaps` can search them.
pub(super) fn merge(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = vec![];
    for r in ranges.drain(..) {
        match out.last_mut().filter(|last| r.start <= last.end) {
            Some(last) => last.end = last.end.max(r.end),
            None => out.push(r),
        }
    }
    *ranges = out;
}

/// Whether one of the merged `ranges` touches `span`; a missing token is an
/// empty range.
pub(crate) fn overlaps(ranges: &[Range<usize>], span: &Range<usize>) -> bool {
    let next = ranges.partition_point(|r| r.end < span.start);
    ranges[next..]
        .iter()
        .take_while(|r| r.start < span.end)
        .any(|r| span.start < r.end || r.start == r.end)
}

fn push_children(stack: &mut Vec<(Node, Place)>, n: Node, place: Place) {
    let from = stack.len();
    stack.extend(n.all_children().into_iter().map(|k| (k, place)));
    stack[from..].reverse();
}

fn comment(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"comment"
            | b"line_comment"
            | b"block_comment"
            | b"multiline_comment"
            | b"documentation_comment"
            | b"shebang_line"
            | b"shebang_directive"
            | b"script_tag"
    )
}

fn is_body(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"class_body"
            | b"interface_body"
            | b"enum_body"
            | b"enum_class_body"
            | b"enum_member_declaration_list"
            | b"declaration_list"
            | b"field_declaration_list"
            | b"template_body"
            | b"protocol_body"
            | b"extension_body"
    )
}

fn is_type(language: &str, n: Node) -> bool {
    let ty = n.ty();
    match language {
        // A constant with a body is a class of its own.
        "Java" if ty == b"enum_constant" => n.child(b"class_body").is_some(),
        "Java" => matches!(
            ty,
            b"class_declaration"
                | b"interface_declaration"
                | b"enum_declaration"
                | b"record_declaration"
                | b"annotation_type_declaration"
        ),
        "C#" => matches!(
            ty,
            b"class_declaration"
                | b"struct_declaration"
                | b"interface_declaration"
                | b"record_declaration"
                | b"record_struct_declaration"
                | b"enum_declaration"
        ),
        // Only a definition is a scope; `struct S s;` names a type.
        "C++" => {
            matches!(
                ty,
                b"class_specifier" | b"struct_specifier" | b"union_specifier"
            ) && n.child(b"field_declaration_list").is_some()
        }
        "Kotlin" => matches!(
            ty,
            b"class_declaration" | b"object_declaration" | b"companion_object"
        ),
        "Scala" => matches!(
            ty,
            b"class_definition"
                | b"trait_definition"
                | b"object_definition"
                | b"package_object"
                | b"enum_definition"
        ),
        "Swift" => matches!(ty, b"class_declaration" | b"protocol_declaration"),
        "Dart" => matches!(
            ty,
            b"class_definition"
                | b"mixin_declaration"
                | b"extension_declaration"
                | b"enum_declaration"
        ),
        _ => false,
    }
}

// Nodes that only group declarations.
fn transparent(ty: &[u8]) -> bool {
    comment(ty)
        || is_body(ty)
        || matches!(
            ty,
            b"namespace_declaration"
                | b"file_scoped_namespace_declaration"
                | b"namespace_definition"
                | b"linkage_specification"
                | b"template_declaration"
                | b"package_clause"
                | b"enum_body_declarations"
                | b"preproc_if"
                | b"preproc_ifdef"
                | b"preproc_else"
                | b"preproc_elif"
                | b"preproc_elifdef"
                | b"modifiers"
                | b"statements"
        )
}

// Declarations and statements whose content is ordinary code. Anything else
// between declarations is unknown.
fn member(ty: &[u8]) -> bool {
    matches!(
        ty,
        // Functions and their parts, which Dart keeps side by side.
        b"method_declaration"
            | b"constructor_declaration"
            | b"compact_constructor_declaration"
            | b"destructor_declaration"
            | b"operator_declaration"
            | b"conversion_operator_declaration"
            | b"indexer_declaration"
            | b"function_definition"
            | b"function_declaration"
            | b"secondary_constructor"
            | b"init_declaration"
            | b"deinit_declaration"
            | b"subscript_declaration"
            | b"protocol_function_declaration"
            | b"method_signature"
            | b"function_signature"
            | b"getter_signature"
            | b"setter_signature"
            | b"function_body"
            | b"lambda_expression"
            | b"static_initializer"
            | b"anonymous_initializer"
            | b"explicit_constructor_invocation"
            // Fields, properties and constants.
            | b"field_declaration"
            | b"constant_declaration"
            | b"property_declaration"
            | b"protocol_property_declaration"
            | b"event_declaration"
            | b"event_field_declaration"
            | b"val_definition"
            | b"val_declaration"
            | b"var_definition"
            | b"var_declaration"
            | b"declaration"
            | b"static_final_declaration_list"
            | b"initialized_identifier_list"
            | b"initialized_variable_definition"
            | b"enum_constant"
            | b"enum_entry"
            | b"enum_case_definitions"
            | b"enum_member_declaration"
            | b"annotation_type_element_declaration"
            | b"enum_specifier"
            | b"class_specifier"
            | b"struct_specifier"
            | b"union_specifier"
            | b"bitfield_clause"
            | b"getter"
            | b"setter"
            // Names, types and imports.
            | b"access_specifier"
            | b"alias_declaration"
            | b"type_definition"
            | b"type_alias"
            | b"typealias_declaration"
            | b"associatedtype_declaration"
            | b"using_declaration"
            | b"using_directive"
            | b"extern_alias_directive"
            | b"namespace_alias_definition"
            | b"static_assert_declaration"
            | b"concept_definition"
            | b"template_instantiation"
            | b"template_parameter_list"
            | b"requires_clause"
            | b"friend_declaration"
            | b"delegate_declaration"
            | b"import_declaration"
            | b"import_list"
            | b"import_header"
            | b"import_or_export"
            | b"library_name"
            | b"part_directive"
            | b"part_of_directive"
            | b"package_declaration"
            | b"package_header"
            | b"package_identifier"
            | b"module_declaration"
            | b"identifier"
            | b"type_identifier"
            | b"namespace_identifier"
            | b"nested_namespace_specifier"
            | b"qualified_name"
            | b"void_type"
            | b"type_arguments"
            | b"function_type"
            | b"inferred_type"
            | b"final_builtin"
            | b"const_builtin"
            | b"external"
            | b"operator_precedence"
            | b"precedence_group_declaration"
            | b"macro_declaration"
            | b"self_type"
            | b"export_declaration"
            | b"end_marker"
            | b"annotation"
            | b"marker_annotation"
            | b"file_annotation"
            | b"attribute"
            | b"attribute_list"
            | b"global_attribute"
            | b"attribute_declaration"
            | b"attribute_specifier"
            | b"attributed_statement"
            | b"string_literal"
            | b"directive"
            | b"diagnostic"
            // Preprocessor lines.
            | b"preproc_include"
            | b"preproc_def"
            | b"preproc_function_def"
            | b"preproc_call"
            | b"preproc_directive"
            | b"preproc_arg"
            | b"preproc_defined"
            | b"preproc_region"
            | b"preproc_endregion"
            | b"preproc_line"
            | b"preproc_pragma"
            | b"preproc_nullable"
            | b"preproc_error"
            | b"preproc_warning"
            | b"preproc_define"
            | b"preproc_undef"
            // Statements of a script or a C# program.
            | b"global_statement"
            | b"expression_statement"
            | b"empty_statement"
            | b"local_variable_declaration"
    )
}

// The body of the anonymous class or object a node creates.
fn object_body(language: &str, n: Node) -> Option<Node> {
    match (language, n.ty()) {
        ("Java", b"object_creation_expression") | ("Kotlin", b"object_literal" | b"enum_entry") => {
            n.child(b"class_body")
        }
        ("Scala", b"instance_expression") => n.child(b"template_body"),
        _ => None,
    }
}

fn object_bases(language: &str, n: Node, src: &[u8]) -> Option<Vec<String>> {
    if n.ty() == b"enum_entry" {
        return Some(vec![]);
    }
    let kids: Vec<_> = n
        .all_children()
        .into_iter()
        .filter(|k| !matches!(k.ty(), b"class_body" | b"template_body"))
        .collect();
    if language != "Java" {
        return clause(&kids, src);
    }
    // `o.new Inner() { }` has an expression before `new`.
    let at = kids.iter().position(|k| k.ty() == b"new")?;
    clause(&kids[at + 1..], src)
}

fn closure(language: &str, ty: &[u8]) -> bool {
    language == "Kotlin" && matches!(ty, b"lambda_literal" | b"anonymous_function")
}

// A Kotlin function with a class as its receiver, and a Swift function whose
// `where` clause bounds `Self`.
fn has_receiver(language: &str, n: Node, src: &[u8]) -> bool {
    if n.ty() != b"function_declaration" {
        return false;
    }
    match language {
        "Kotlin" => {
            let kids = n.all_children();
            let Some(name) = kids.iter().position(|k| k.ty() == b"simple_identifier") else {
                return true;
            };
            kids[..name].iter().any(|k| {
                matches!(
                    k.ty(),
                    b"user_type" | b"nullable_type" | b"parenthesized_type" | b"type_modifiers"
                ) && k.find(&[b"function_type"]).is_none()
            })
        }
        "Swift" => n.child(b"type_constraints").is_some_and(|c| {
            c.text(src)
                .split(|b| !b.is_ascii_alphanumeric() && *b != b'_')
                .any(|w| w == b"Self")
        }),
        _ => false,
    }
}

fn adds_members(language: &str, n: Node, src: &[u8]) -> bool {
    match (language, n.ty()) {
        ("Scala", b"export_declaration") => true,
        ("Java", b"marker_annotation" | b"annotation") => n
            .field(b"name")
            .is_some_and(|name| name.text(src).rsplit(|&b| b == b'.').next() == Some(b"Delegate")),
        _ => false,
    }
}

fn type_name(language: &str, n: Node, kids: &[Node], src: &[u8]) -> String {
    let node = n.field(b"name").or_else(|| {
        kids.iter().copied().find(|k| {
            matches!(
                k.ty(),
                b"type_identifier" | b"identifier" | b"simple_identifier"
            )
        })
    });
    let node = node.or_else(|| {
        // Dart `class C = A with M;`.
        let inner = n.child(b"mixin_application_class")?;
        inner.child(b"identifier")
    });
    let Some(node) = node else {
        return if n.ty() == b"companion_object" {
            "Companion".into()
        } else {
            String::new()
        };
    };
    if language == "Swift" && node.ty() == b"user_type" {
        // The dotted path without type arguments.
        return node
            .all_children()
            .into_iter()
            .filter(|k| k.ty() == b"type_identifier")
            .map(|k| clean(k.text(src)))
            .collect::<Vec<_>>()
            .join(".");
    }
    last_name(node, src).flatten().unwrap_or_default()
}

// An identifier without the quotes or the `@` that escape it.
fn clean(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    text.trim()
        .trim_matches('`')
        .trim_start_matches('@')
        .to_owned()
}

/// The bases of a declaration by the children of its node.
fn header(kids: &[Node], src: &[u8]) -> Option<Vec<String>> {
    let mut out = vec![];
    // The name comes first; Dart writes the type after `on` in the open.
    let mut on = None;
    for (i, kid) in kids.iter().enumerate() {
        let ty = kid.ty();
        if ty == b"on" {
            on = Some(i);
        }
        if !named(*kid) || comment(ty) || is_body(ty) {
            continue;
        }
        if kid.has_error() {
            return None;
        }
        match ty {
            b"superclass"
            | b"super_interfaces"
            | b"extends_interfaces"
            | b"base_list"
            | b"base_class_clause"
            | b"extends_clause"
            | b"interfaces"
            | b"mixins"
            | b"mixin_application_class" => out.extend(clause(&kid.all_children(), src)?),
            b"delegation_specifier" | b"inheritance_specifier" => out.extend(last_name(*kid, src)?),
            _ if on.is_some() => {}
            b"identifier"
            | b"type_identifier"
            | b"simple_identifier"
            | b"user_type"
            | b"template_type"
            | b"qualified_identifier"
            | b"operator_identifier"
            | b"modifiers"
            | b"modifier"
            | b"type_parameters"
            | b"type_parameter_list"
            | b"parameter_list"
            | b"formal_parameters"
            | b"argument_list"
            | b"primary_constructor"
            | b"class_parameters"
            | b"type_constraints"
            | b"type_parameter_constraints_clause"
            | b"permits"
            | b"derives_clause"
            | b"access_modifier"
            | b"virtual_specifier"
            | b"attribute_list"
            | b"attribute"
            | b"annotation"
            | b"marker_annotation"
            | b"attribute_specifier"
            | b"attribute_declaration"
            | b"alignas_qualifier"
            | b"ms_declspec_modifier" => {}
            _ => return None,
        }
    }
    if let Some(at) = on {
        let types: Vec<_> = kids[at + 1..]
            .iter()
            .copied()
            .filter(|k| !is_body(k.ty()) && k.ty() != b"interfaces")
            .collect();
        out.extend(clause(&types, src)?);
    }
    Some(out)
}

// The types a heritage clause lists, None at the first part that is none.
fn clause(kids: &[Node], src: &[u8]) -> Option<Vec<String>> {
    let mut out: Vec<String> = vec![];
    let mut dotted = false;
    let mut name = true;
    for kid in kids {
        let ty = kid.ty();
        if comment(ty) {
            continue;
        }
        if unsafe { ts_node_is_missing(*kid) } || kid.has_error() {
            return None;
        }
        if !named(*kid) {
            match ty {
                // A Dart path stands in the open: `p.Base`.
                b"." => dotted = true,
                b"..." => return None,
                _ => {}
            }
            continue;
        }
        match ty {
            b"access_specifier"
            | b"virtual"
            | b"argument_list"
            | b"arguments"
            | b"type_arguments"
            | b"nullable_type"
            | b"annotation"
            | b"marker_annotation"
            | b"attribute_declaration"
            | b"type_parameters" => {}
            // The own name of a Dart mixin application.
            b"identifier" if name && kids.iter().any(|k| k.ty() == b"mixin_application") => {
                name = false
            }
            b"type_list"
            | b"mixins"
            | b"interfaces"
            | b"mixin_application"
            | b"compound_type"
            | b"constructor_application" => out.extend(clause(&kid.all_children(), src)?),
            b"delegation_specifier" => out.extend(last_name(*kid, src)?),
            _ => {
                let base = last_name(*kid, src)?;
                if std::mem::take(&mut dotted) {
                    out.pop();
                }
                out.extend(base);
            }
        }
    }
    Some(out)
}

// The last name of a type: `Base` of `a.Base<T>`. `Some(None)` for a
// function type, which is no class; None for a type of another form.
fn last_name(n: Node, src: &[u8]) -> Option<Option<String>> {
    match n.ty() {
        b"identifier" | b"type_identifier" | b"simple_identifier" => {
            let name = clean(n.text(src));
            (!name.is_empty()).then_some(Some(name))
        }
        b"function_type" => Some(None),
        // `(A => B)`: a type in parentheses.
        b"tuple_type" | b"parenthesized_type" => {
            let kids = n.all_children();
            let mut types = kids.iter().filter(|k| named(**k) && !comment(k.ty()));
            match (types.next(), types.next()) {
                (Some(only), None) => last_name(*only, src),
                _ => None,
            }
        }
        // The delegate of `I by expression` is no part of the type.
        b"explicit_delegation" => last_name(*n.all_children().first()?, src),
        b"generic_type"
        | b"generic_name"
        | b"qualified_name"
        | b"alias_qualified_name"
        | b"user_type"
        | b"scoped_type_identifier"
        | b"stable_type_identifier"
        | b"stable_identifier"
        | b"template_type"
        | b"qualified_identifier"
        | b"annotated_type"
        | b"constructor_invocation"
        | b"delegation_specifier"
        | b"inheritance_specifier"
        | b"primary_constructor_base_type" => {
            let mut found = None;
            for kid in n.all_children() {
                match kid.ty() {
                    ty if !named(kid) || comment(ty) => {}
                    b"type_arguments"
                    | b"type_argument_list"
                    | b"template_argument_list"
                    | b"value_arguments"
                    | b"argument_list"
                    | b"arguments"
                    | b"annotation"
                    | b"marker_annotation"
                    | b"namespace_identifier"
                    | b"dependent_name"
                    | b"attribute" => {}
                    _ => found = Some(last_name(kid, src)?),
                }
            }
            found
        }
        _ => None,
    }
}

// The last names of the annotations of a declaration.
fn marks(kids: &[Node], src: &[u8]) -> Vec<String> {
    let mut out = vec![];
    for kid in kids {
        let inner = kid.all_children();
        let all =
            std::iter::once(*kid).chain(inner.into_iter().filter(|_| kid.ty() == b"modifiers"));
        for n in all.filter(|n| matches!(n.ty(), b"annotation" | b"attribute")) {
            let ty = n
                .all_children()
                .into_iter()
                .find(|k| named(*k) && !comment(k.ty()));
            out.extend(ty.and_then(|t| last_name(t, src).flatten()));
        }
    }
    out
}

fn named(n: Node) -> bool {
    unsafe { ts_node_is_named(n) }
}
