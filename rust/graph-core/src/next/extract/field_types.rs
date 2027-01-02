//! The types a field or property declares, read from the parse tree. For
//! each declaration, the range of each name it declares and the ranges of
//! the type names in its declared type: a plain name, or a qualified name
//! taken whole. Parameter names of a function type, tuple element names and
//! object type keys are other node kinds, so they never count as types.
//!
//! One Go form needs Go's own rule: names are present for every parameter of
//! a list or for none. The grammar reads `func(Customer, chan int)` as the
//! names `Customer` and `chan` before the type `int`, and `map[string]int`
//! likewise. A reserved word is never a name, so one among a declaration's
//! names shows that the list has no names, and every identifier in that
//! declaration names a type.
use super::*;
use std::ops::Range;

pub(super) fn supported(file: &File) -> bool {
    language(file).is_some()
}

/// Compact the per-file field table into two flat arrays. All positions
/// originate as tree-sitter byte offsets (u32). The two ends of each row
/// delimit its names followed by its types, in their original order.
#[derive(Default)]
pub(crate) struct Fields {
    spans: Vec<Range<u32>>,
    ends: Vec<(usize, usize)>,
}

impl Fields {
    fn push(&mut self, names: impl Iterator<Item = Range<usize>>, types: Vec<Range<usize>>) {
        let compact = |r: Range<usize>| r.start as u32..r.end as u32;
        self.spans.extend(names.map(compact));
        let split = self.spans.len();
        self.spans.extend(types.into_iter().map(compact));
        self.ends.push((split, self.spans.len()));
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        let mut at = 0;
        self.ends
            .iter()
            .enumerate()
            .flat_map(move |(i, &(split, end))| {
                let range = at..split;
                at = end;
                self.spans[range]
                    .iter()
                    .map(move |r| (i, r.start as usize..r.end as usize))
            })
    }

    pub(crate) fn types(&self, i: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let (start, end) = self.ends[i];
        self.spans[start..end]
            .iter()
            .map(|r| r.start as usize..r.end as usize)
    }
}

/// The field and property declarations of a Go, JavaScript, TypeScript,
/// Vue, Java or C# file, and the payloads of Rust tuple structs and enum
/// variants, each declared by the struct or enum it belongs to. None for
/// another language or when the file does not parse within the budget. The
/// flag says the type walks ran out of their step budget, so some types
/// were not read.
pub(crate) fn declarations(file: &File, budget: Option<&(u64, String)>) -> Option<(Fields, bool)> {
    if let Some(projection) = local_bindings::projection(file) {
        if let Some(fields) = projection
            .declarations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            return Some(fields);
        }
    }
    let lang = language(file)?;
    let tree = read(file, lang, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    Some(declared(file, lang, root))
}

fn language(file: &File) -> Option<Lang> {
    Some(match file.language.as_str() {
        "Go" => Lang::Go,
        "JavaScript" | "TypeScript" | "Vue" => Lang::Js,
        "Java" => Lang::Java,
        "C#" => Lang::CSharp,
        "Rust" => Lang::Rust,
        "Dart" => Lang::Dart,
        "Python" => Lang::Python,
        "Scala" => Lang::Scala,
        _ => return None,
    })
}

fn read(file: &File, lang: Lang, budget: Option<&(u64, String)>) -> Option<Tree> {
    let tree = if matches!(lang, Lang::Rust) {
        let source = std::str::from_utf8(&file.content).ok()?;
        receiver_tree(file, source, budget).ok()?
    } else if matches!(lang, Lang::Dart | Lang::Python | Lang::Scala) {
        let grammar = unsafe {
            match lang {
                Lang::Dart => tree_sitter_dart(),
                Lang::Python => tree_sitter_python(),
                _ => tree_sitter_scala(),
            }
        };
        let mut parser = Parser::new(grammar);
        if let Some((micros, _)) = budget {
            // Tree-sitter reads zero as unlimited, even for an expired budget.
            parser.micros = (*micros).max(1);
        }
        parser.parse(&file.content)?
    } else {
        local_bindings::tree(file, budget.map(|(micros, _)| *micros))?
    };
    Some(tree)
}

pub(super) fn project(file: &File, root: Node) -> Option<(Fields, bool)> {
    let lang = language(file)?;
    if matches!(lang, Lang::Rust) && std::str::from_utf8(&file.content).is_err() {
        return None;
    }
    Some(declared(file, lang, root))
}

fn declared(file: &File, lang: Lang, root: Node) -> (Fields, bool) {
    let mut out = Fields::default();
    // A nested declaration's type is walked again inside the one around
    // it, as in Go's inline structs; one budget for the file bounds every
    // type walk together, and types past it are not read.
    let mut budget = file.content.len() * 4 + 1024;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        #[cfg(test)]
        STEPS.with(|s| s.set(s.get() + 1));
        if let Some((names, ty)) = lang.declaration(n) {
            if let Some(ty) = ty {
                out.push(
                    names.iter().map(|n| n.start()..n.end()),
                    lang.types(ty, &file.content, &mut budget),
                );
            }
        }
        if let Some((name, payloads)) = lang.payloads(n) {
            let mut types = Vec::new();
            for p in payloads {
                types.extend(lang.types(p, &file.content, &mut budget));
            }
            types.sort_by_key(|r| r.start);
            out.push(std::iter::once(name.start()..name.end()), types);
        }
        stack.extend(n.children());
    }
    out.spans.shrink_to_fit();
    out.ends.shrink_to_fit();
    (out, budget == 0)
}

const CONSTANTS: crate::next::Guard = crate::next::Guard(b"constant-spans-v1");

pub(crate) fn cached_constants(file: &File) -> Option<Box<serde_json::value::RawValue>> {
    if !matches!(
        file.language.as_str(),
        "JavaScript" | "TypeScript" | "Java" | "C#" | "Go" | "PHP"
    ) {
        return None;
    }
    let values = local_bindings::projection(file)?.constants.lock().ok()?;
    let sites = values.as_ref().filter(|v| !v.is_empty())?;
    CONSTANTS.pack(file, sites)
}

pub(crate) fn restore_constants(file: &mut File, data: &serde_json::value::RawValue) {
    if !crate::next::registered(&file.language) {
        return;
    }
    if let Some(sites) = CONSTANTS.unpack::<Box<[Range<usize>]>>(file, data) {
        if !sites.is_empty()
            && sites
                .iter()
                .all(|s| s.start < s.end && s.end <= file.content.len())
        {
            file.facts
                .get_or_insert_with(Default::default)
                .constant_sites = Some(sites);
        }
    }
}

/// The name ranges of the constants a file declares, read from the parse
/// tree: module-level `const` bindings in JavaScript, TypeScript and Vue,
/// package-level `const` in Go, Java enum constants and `static final` fields, `const` and
/// `static readonly` C# fields, and PHP class constants. Each declaration
/// carries its own modifiers, so a constant declared earlier on the same
/// line marks nothing else. None for another language or when the file does
/// not parse within the budget.
pub(crate) fn constants(file: &File, budget: Option<&(u64, String)>) -> Option<Vec<Range<usize>>> {
    // Only the declaration offsets cross requests. Every consumer still
    // computes its own shadows and searches the current workspace.
    if super::default_budget(budget) {
        if let Some(sites) = file
            .facts
            .as_ref()
            .and_then(|facts| facts.constant_sites.as_ref())
        {
            return Some(sites.to_vec());
        }
    }
    if let Some(projection) = local_bindings::projection(file) {
        if let Some(constants) = projection
            .constants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            return Some(constants);
        }
    }
    let src = &file.content;
    let tree = if file.language == "PHP" {
        let source = std::str::from_utf8(src).ok()?;
        receiver_tree(file, source, budget).ok()?
    } else {
        local_bindings::tree(file, budget.map(|(micros, _)| *micros))?
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    Some(constant_sites(file, root))
}

pub(super) fn constant_sites(file: &File, root: Node) -> Vec<Range<usize>> {
    let src = &file.content;
    // The keywords of a modifier node: its unnamed leaves, by word. An
    // annotation among them is a named child and is skipped.
    let words = |n: Node| -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            #[cfg(test)]
            STEPS.with(|s| s.set(s.get() + 1));
            let named = c.children();
            if named.is_empty() {
                out.extend(
                    c.text(src)
                        .split(|b| b.is_ascii_whitespace())
                        .filter(|w| !w.is_empty()),
                );
            } else if c.ty() == b"modifiers" || c.ty() == b"modifier" {
                // Keywords between annotations: take the words outside them.
                let mut at = c.start();
                for a in named {
                    out.extend(
                        src[at..a.start()]
                            .split(|b| b.is_ascii_whitespace())
                            .filter(|w| !w.is_empty()),
                    );
                    at = a.end();
                }
                out.extend(
                    src[at..c.end()]
                        .split(|b| b.is_ascii_whitespace())
                        .filter(|w| !w.is_empty()),
                );
            }
        }
        out
    };
    let mut out = Vec::new();
    let mut push = |n: Option<Node>| {
        if let Some(n) = n.filter(|n| matches!(n.ty(), b"identifier" | b"name")) {
            out.push(n.start()..n.end());
        }
    };
    let mut stack = vec![(root, true)];
    while let Some((n, top)) = stack.pop() {
        #[cfg(test)]
        STEPS.with(|s| s.set(s.get() + 1));
        let ty = n.ty();
        match file.language.as_str() {
            "JavaScript" | "TypeScript" | "Vue" if top && ty == b"lexical_declaration" => {
                if n.field(b"kind").is_some_and(|k| k.text(src) == b"const") {
                    for d in n
                        .children()
                        .into_iter()
                        .filter(|d| d.ty() == b"variable_declarator")
                    {
                        push(d.field(b"name"));
                    }
                }
            }
            "Go" if top && ty == b"const_declaration" => {
                for spec in n.children().into_iter().filter(|c| c.ty() == b"const_spec") {
                    for c in spec
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                    {
                        push(Some(c));
                    }
                }
            }
            "Java" if ty == b"enum_constant" => push(n.field(b"name")),
            "Java" if ty == b"field_declaration" => {
                let modifiers: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"modifiers")
                    .flat_map(words)
                    .collect();
                if modifiers.contains(&&b"static"[..]) && modifiers.contains(&&b"final"[..]) {
                    for d in n
                        .children()
                        .into_iter()
                        .filter(|d| d.ty() == b"variable_declarator")
                    {
                        push(d.field(b"name"));
                    }
                }
            }
            "C#" if ty == b"field_declaration" => {
                let modifiers: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"modifier")
                    .flat_map(words)
                    .collect();
                let has = |w: &[u8]| modifiers.contains(&w);
                if has(b"const") || has(b"static") && has(b"readonly") {
                    for v in n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"variable_declaration")
                    {
                        for d in v
                            .children()
                            .into_iter()
                            .filter(|d| d.ty() == b"variable_declarator")
                        {
                            push(d.field(b"name").or_else(|| {
                                d.children().into_iter().find(|c| c.ty() == b"identifier")
                            }));
                        }
                    }
                }
            }
            "PHP" if ty == b"const_declaration" => {
                for e in n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"const_element")
                {
                    push(e.children().into_iter().find(|c| c.ty() == b"name"));
                }
            }
            // PHP enum cases and masked enum constants are both readable.
            "PHP" if ty == b"enum_case" => {
                push(n.children().into_iter().find(|c| c.ty() == b"name"));
            }
            _ => {}
        }
        // Module level reaches through an export, and in Vue through the
        // script the tree holds; a function or class body is not module level.
        let below = top
            && matches!(
                ty,
                b"program" | b"source_file" | b"export_statement" | b"ERROR"
            );
        for c in n.children() {
            stack.push((c, below));
        }
    }
    out
}

#[derive(Clone, Copy)]
enum Lang {
    Go,
    Js,
    Java,
    CSharp,
    Rust,
    Dart,
    Python,
    Scala,
}

impl Lang {
    // The names a field or property declaration declares, and its type.
    fn declaration(self, n: Node) -> Option<(Vec<Node>, Option<Node>)> {
        let ty = n.ty();
        let named = |n: Node, kind: &[u8]| -> Vec<Node> {
            n.children()
                .into_iter()
                .filter(|c| c.ty() == kind)
                .collect()
        };
        match self {
            Self::Go if ty == b"field_declaration" => {
                let ty = n.field(b"type");
                let mut names = named(n, b"field_identifier");
                // An embedded field is named by its type.
                if names.is_empty() {
                    names.extend(ty);
                }
                Some((names, ty))
            }
            Self::Js if matches!(ty, b"public_field_definition" | b"property_signature") => {
                Some((n.field(b"name").into_iter().collect(), n.field(b"type")))
            }
            Self::Java if ty == b"field_declaration" => {
                let names = named(n, b"variable_declarator")
                    .into_iter()
                    .filter_map(|d| d.field(b"name"))
                    .collect();
                Some((names, n.field(b"type")))
            }
            Self::CSharp if ty == b"field_declaration" => {
                let v = n
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"variable_declaration")?;
                let names = named(v, b"variable_declarator")
                    .into_iter()
                    .filter_map(|d| {
                        d.field(b"name")
                            .or_else(|| d.children().into_iter().find(|c| c.ty() == b"identifier"))
                    })
                    .collect();
                Some((names, v.field(b"type")))
            }
            Self::CSharp if ty == b"property_declaration" => {
                Some((n.field(b"name").into_iter().collect(), n.field(b"type")))
            }
            _ => None,
        }
    }

    // A Rust tuple struct's element list, or an enum's variant payloads,
    // with the struct or enum name that holds them. A discriminant is a
    // value, not a payload.
    fn payloads(self, n: Node) -> Option<(Node, Vec<Node>)> {
        // A Dart class or mixin holds the types of its fields: each field
        // declaration's type nodes, before its names and initializers.
        if matches!(self, Self::Dart) {
            if !matches!(n.ty(), b"class_definition" | b"mixin_declaration") {
                return None;
            }
            let name = n
                .field(b"name")
                .or_else(|| n.children().into_iter().find(|c| c.ty() == b"identifier"))?;
            let body = n
                .children()
                .into_iter()
                .find(|c| matches!(c.ty(), b"class_body" | b"mixin_body"))?;
            let mut types = Vec::new();
            for d in body
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"declaration")
            {
                let parts = d.children();
                let field = parts.iter().any(|c| {
                    matches!(
                        c.ty(),
                        b"initialized_identifier_list" | b"static_final_declaration_list"
                    )
                });
                if field {
                    types.extend(parts.into_iter().filter(|c| {
                        !matches!(
                            c.ty(),
                            b"initialized_identifier_list"
                                | b"static_final_declaration_list"
                                | b"final_builtin"
                                | b"const_builtin"
                        )
                    }));
                }
            }
            return Some((name, types));
        }
        // A Scala class, trait or object holds the types of its fields and
        // class parameters; a method's types are its own.
        if matches!(self, Self::Scala) {
            if !matches!(
                n.ty(),
                b"class_definition" | b"trait_definition" | b"object_definition"
            ) {
                return None;
            }
            let name = n.field(b"name")?;
            // Every parameter of a case class is a field; elsewhere only a
            // `val` or `var` one. The keywords are the node's own tokens, so a
            // comment or an annotation argument never counts.
            let token = |n: Node, words: &[&[u8]]| {
                n.all_children()
                    .into_iter()
                    .any(|c| words.iter().any(|w| c.ty() == *w))
            };
            let case = token(n, &[b"case"]);
            let mut types = Vec::new();
            for part in n.children() {
                match part.ty() {
                    b"class_parameters" => types.extend(
                        part.children()
                            .into_iter()
                            .filter(|p| p.ty() == b"class_parameter")
                            .filter(|p| case || token(*p, &[b"val", b"var"]))
                            .filter_map(|p| p.field(b"type")),
                    ),
                    b"template_body" => types.extend(
                        part.children()
                            .into_iter()
                            .filter(|d| {
                                matches!(
                                    d.ty(),
                                    b"val_definition"
                                        | b"var_definition"
                                        | b"val_declaration"
                                        | b"var_declaration"
                                )
                            })
                            .filter_map(|d| d.field(b"type")),
                    ),
                    _ => {}
                }
            }
            return Some((name, types));
        }
        // A Python class holds the types of its annotated class-body names.
        if matches!(self, Self::Python) {
            if n.ty() != b"class_definition" {
                return None;
            }
            let name = n.field(b"name")?;
            let body = n.field(b"body")?;
            let types = body
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"expression_statement")
                .flat_map(|c| c.children())
                .filter(|a| a.ty() == b"assignment")
                .filter_map(|a| a.field(b"type"))
                .collect();
            return Some((name, types));
        }
        if !matches!(self, Self::Rust) {
            return None;
        }
        let name = n.field(b"name")?;
        match n.ty() {
            b"struct_item" => {
                let body = n.field(b"body")?;
                (body.ty() == b"ordered_field_declaration_list").then(|| (name, vec![body]))
            }
            b"enum_item" => {
                let variants = n.field(b"body")?;
                let payloads = variants
                    .children()
                    .into_iter()
                    .filter(|v| v.ty() == b"enum_variant")
                    .filter_map(|v| v.field(b"body"))
                    .collect();
                Some((name, payloads))
            }
            _ => None,
        }
    }

    // The ranges of the type names in a type node.
    fn types(self, ty: Node, src: &[u8], budget: &mut usize) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut stack = vec![ty];
        while let Some(n) = stack.pop() {
            #[cfg(test)]
            STEPS.with(|s| s.set(s.get() + 1));
            if *budget == 0 {
                break;
            }
            *budget -= 1;

            let kind = n.ty();
            if matches!(self, Self::Python) {
                match kind {
                    b"identifier" | b"attribute" => out.push(n.start()..n.end()),
                    // A string annotation is a forward reference to the type
                    // it spells.
                    b"string" => {
                        out.extend(
                            n.children()
                                .into_iter()
                                .filter(|c| c.ty() == b"string_content")
                                .map(|c| c.start()..c.end()),
                        );
                    }
                    // `Literal[...]` holds values; `Annotated[T, ...]` one type.
                    b"subscript" => {
                        let value = n.field(b"value");
                        // The head is a name or an attribute's last name;
                        // any other value names nothing to look at.
                        let head = value.and_then(|v| match v.ty() {
                            b"identifier" => Some(v.text(src)),
                            b"attribute" => v.field(b"attribute").map(|a| a.text(src)),
                            _ => None,
                        });
                        stack.extend(value);
                        let args: Vec<Node> = n
                            .children()
                            .into_iter()
                            .filter(|c| Some(c.id) != value.map(|v| v.id))
                            .collect();
                        match head {
                            Some(b"Literal") => {}
                            Some(b"Annotated") => stack.extend(args.into_iter().take(1)),
                            _ => stack.extend(args),
                        }
                    }
                    // The grammar's annotation form of the same: a head name and
                    // its type parameters.
                    b"generic_type" => {
                        let parts = n.children();
                        let head = parts
                            .first()
                            .filter(|h| h.ty() == b"identifier")
                            .map(|h| h.text(src));
                        if let Some(h) = parts.first() {
                            stack.push(*h);
                        }
                        let args: Vec<Node> = parts
                            .iter()
                            .skip(1)
                            .flat_map(|p| {
                                if p.ty() == b"type_parameter" {
                                    p.children()
                                } else {
                                    vec![*p]
                                }
                            })
                            .collect();
                        match head {
                            Some(b"Literal") => {}
                            Some(b"Annotated") => stack.extend(args.into_iter().take(1)),
                            _ => stack.extend(args),
                        }
                    }
                    _ => stack.extend(n.children()),
                }
                continue;
            }
            if matches!(self, Self::Go) && kind == b"parameter_declaration" {
                let reserved = |c: &Node| matches!(c.text(src), b"chan" | b"map");
                let names: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"identifier")
                    .collect();
                if names.iter().any(reserved) {
                    let mut inner = vec![n];
                    while let Some(c) = inner.pop() {
                        #[cfg(test)]
                        STEPS.with(|s| s.set(s.get() + 1));
                        match c.ty() {
                            b"identifier" if !reserved(&c) => out.push(c.start()..c.end()),
                            b"type_identifier" | b"qualified_type" => out.push(c.start()..c.end()),
                            _ => inner.extend(c.children()),
                        }
                    }
                    continue;
                }
            }
            let (whole, name) = match self {
                Self::Go => (kind == b"qualified_type", kind == b"type_identifier"),
                Self::Js => (
                    kind == b"nested_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::Java => (
                    kind == b"scoped_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::CSharp => (
                    matches!(kind, b"qualified_name" | b"alias_qualified_name"),
                    kind == b"identifier",
                ),
                Self::Rust => (
                    kind == b"scoped_type_identifier",
                    kind == b"type_identifier",
                ),
                Self::Dart => (false, kind == b"type_identifier"),
                Self::Python => (false, false),
                Self::Scala => (
                    kind == b"stable_type_identifier",
                    kind == b"type_identifier",
                ),
            };
            if whole || name {
                out.push(n.start()..n.end());
                continue;
            }
            match (self, kind) {
                // An annotation or attribute on a type is no type it holds.
                (Self::Java, b"marker_annotation" | b"annotation")
                | (Self::CSharp, b"attribute_list")
                | (Self::Rust, b"attribute_item" | b"field_identifier") => {}
                // A C# tuple element's name is no type.
                (Self::CSharp, b"tuple_element") => stack.extend(n.field(b"type")),
                _ => stack.extend(n.children()),
            }
        }
        out.sort_by_key(|r| r.start);
        out
    }
}

#[cfg(test)]
mod packed_tests {
    use super::*;

    #[test]
    fn packed_fields_keep_empty_rows_and_source_order() {
        let mut fields = Fields::default();
        fields.push([8..11, 13..14].into_iter(), vec![25..30, 15..17]);
        fields.push(std::iter::empty(), vec![]);
        fields.push(std::iter::once(1..5), vec![]);
        assert_eq!(
            fields.names().collect::<Vec<_>>(),
            [(0, 8..11), (0, 13..14), (2, 1..5)]
        );
        assert_eq!(fields.types(0).collect::<Vec<_>>(), [25..30, 15..17]);
        assert_eq!(fields.types(1).count(), 0);
        assert_eq!(fields.types(2).count(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Comments, attribute strings and discriminants in a Rust payload name
    // no type; the element types do.
    #[test]
    fn rust_payloads_read_only_their_types() {
        let src = "struct Customer;\nstruct Order(/* Customer */ i32, #[serde(rename = \"Customer\")] Invoice, Vec<Line>);\nenum Event {\n    // Customer\n    Paid(Invoice),\n    Moved { to: Address, note: &'static str },\n    Code = 3,\n}\nstruct Plain { a: Customer }\n";
        let mut want = vec![
            row(&["Event"], &["Invoice", "Address"]),
            row(&["Order"], &["Invoice", "Vec", "Line"]),
        ];
        want.sort();
        assert_eq!(types_of("Rust", "a.rs", src), want);
    }

    // A brace initializer or a function type is part of no regex's field
    // shape; the tree reads both, and an initializer names no type.
    #[test]
    fn dart_fields_read_their_types_from_the_tree() {
        let src = "class Bean {}\nclass Other {}\nclass Holder {\n  Map<String, Bean> byName = {};\n  void Function(Bean) cb;\n  int count = Other.zero;\n  void run(Other o) {}\n}\n";
        let got = types_of("Dart", "a.dart", src);
        assert_eq!(
            got,
            vec![
                row(&["Bean"], &[]),
                row(&["Holder"], &["Map", "String", "Bean", "Bean", "int"]),
                row(&["Other"], &[]),
            ]
        );
    }

    // Every walk here is bounded by the file: nested inline Go structs, whose
    // field types each enclosing declaration walks again, stay within the
    // file's budget, and so do the declaration and constant walks.
    #[test]
    fn walks_stay_within_the_file_budget() {
        let depth = 3000;
        let src = format!(
            "package m\n\nconst C = 1\n\ntype O struct {{\n{}int{}\n}}\n",
            "A struct {\n".repeat(depth),
            "\n}".repeat(depth)
        );
        let file = File {
            path: "m.go".into(),
            language: "Go".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        STEPS.with(|s| s.set(0));
        let (declared, exhausted) = declarations(&file, None).unwrap();
        assert!(!declared.ends.is_empty());
        // The nesting outruns the budget, which the caller reports.
        assert!(exhausted);
        let _ = constants(&file, None).unwrap();
        let steps = STEPS.with(|s| s.get());
        // The declaration and constant walks visit each node once; the type
        // walks share the budget of four steps per byte.
        assert!(
            steps <= 2 * src.len() + 4 * src.len() + 1024,
            "{steps} steps for {} bytes",
            src.len()
        );
    }

    // Literal values name no type; a forward reference and the first
    // argument of Annotated do.
    #[test]
    fn python_annotations_read_types_not_values() {
        let src = "from typing import Literal, Annotated, Optional\nclass Order:\n    tag: Literal[\"Customer\"]\n    buyer: Optional[\"Customer\"]\n    meta: Annotated[Invoice, \"Customer\"]\n    other: models.Account = None\n    def m(self):\n        x: Line = 1\n";
        let got = types_of("Python", "a.py", src);
        assert_eq!(
            got,
            vec![row(
                &["Order"],
                &[
                    "Literal",
                    "Optional",
                    "Customer",
                    "Annotated",
                    "Invoice",
                    "models.Account"
                ]
            )]
        );
    }

    // A long chain of subscripts reads no text per level: the walk stays
    // within the file's budget.
    #[test]
    fn python_subscript_chains_stay_linear() {
        let depth = 20000;
        let src = format!("class C:\n    x: A{}\n", "[0]".repeat(depth));
        let file = File {
            path: "a.py".into(),
            language: "Python".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        STEPS.with(|s| s.set(0));
        let _ = declarations(&file, None).unwrap();
        let steps = STEPS.with(|s| s.get());
        assert!(
            steps <= 6 * src.len() + 1024,
            "{steps} steps for {} bytes",
            src.len()
        );
    }

    // A method declaration after a field on one line, and a comment in a
    // field's type, name no type of the holder.
    #[test]
    fn scala_fields_and_parameters_read_their_types() {
        let src = "abstract class Holder(val owner: Account, n: Int) {\n  val size: Int; def use(c: Customer): Unit\n  var items: List[Line] = Nil\n  val count: Int /* Customer */ = 0\n  val x: p.Remote = null\n}\ncase class Pair(left: Account, right: Line)\n@deprecated(\"case\") class Svc(/* val */ repo: Repo)\n";
        assert_eq!(
            types_of("Scala", "a.scala", src),
            // `n: Int` is a plain constructor parameter; every parameter of
            // the case class is a field.
            vec![
                row(
                    &["Holder"],
                    &["Account", "Int", "List", "Line", "Int", "p.Remote"]
                ),
                row(&["Pair"], &["Account", "Line"]),
                // A `case` string in an annotation and a `val` comment make
                // no field.
                row(&["Svc"], &[]),
            ]
        );
    }

    fn types_of(language: &str, path: &str, src: &str) -> Vec<(Vec<String>, Vec<String>)> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let text = |r: &Range<usize>| src[r.clone()].to_string();
        let fields = declarations(&file, None).unwrap().0;
        let mut out: Vec<_> = (0..fields.ends.len())
            .map(|i| {
                (
                    fields
                        .names()
                        .filter(|(id, _)| *id == i)
                        .map(|(_, r)| text(&r))
                        .collect(),
                    fields.types(i).map(|r| text(&r)).collect(),
                )
            })
            .collect();
        out.sort();
        out
    }

    fn row(names: &[&str], types: &[&str]) -> (Vec<String>, Vec<String>) {
        (
            names.iter().map(|s| s.to_string()).collect(),
            types.iter().map(|s| s.to_string()).collect(),
        )
    }

    #[test]
    fn go_function_types_name_parameters_not_types() {
        let src = "package m\n\ntype Order struct {\n\tA func(Customer int) (Invoice error)\n\tB func(Customer, chan int)\n\tC func(xs ...Customer)\n\tD func(func(Customer))\n\tE, F *other.Customer `json:\"e\"`\n\tBox[Customer]\n\tG func(a, b Customer)\n\tM func(Customer, map[string]int)\n\tN func(a Invoice, c chan Customer)\n\tR func() (Customer, chan int)\n}\n";
        let got = types_of("Go", "m.go", src);
        let mut want = vec![
            row(&["A"], &["int", "error"]),
            row(&["B"], &["Customer", "int"]),
            row(&["C"], &["Customer"]),
            row(&["D"], &["Customer"]),
            row(&["E", "F"], &["other.Customer"]),
            row(&["Box[Customer]"], &["Box", "Customer"]),
            row(&["G"], &["Customer"]),
            row(&["M"], &["Customer", "string", "int"]),
            row(&["N"], &["Invoice", "Customer"]),
            row(&["R"], &["Customer", "int"]),
        ];
        want.sort();
        assert_eq!(got, want);
    }

    fn constants_of(language: &str, path: &str, src: &str) -> Vec<String> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let mut out: Vec<_> = constants(&file, None)
            .unwrap()
            .into_iter()
            .map(|r| src[r].to_string())
            .collect();
        out.sort();
        out
    }

    // A constant earlier on the line marks nothing after it.
    #[test]
    fn constants_carry_their_own_modifiers() {
        let ts = "export const A = 1; export let mutable = 2;\nconst B = 3, C = 4;\nfunction f() { const local = 5; }\n";
        assert_eq!(constants_of("TypeScript", "a.ts", ts), ["A", "B", "C"]);
        let go = "package m\n\nconst A = 1; var b = 2\nconst (\n\tC = iota\n\tD\n)\nfunc f() { const local = 1 }\n";
        assert_eq!(constants_of("Go", "m.go", go), ["A", "C", "D"]);
        let java = "class K { static final int A = 1; static int b = 2; final int c = 3; public static final String D = \"d\"; }\n";
        assert_eq!(constants_of("Java", "K.java", java), ["A", "D"]);
        let cs = "class K { const int A = 1; static int b = 2; static readonly int C = 3; readonly int d = 4; }\n";
        assert_eq!(constants_of("C#", "K.cs", cs), ["A", "C"]);
        let php = "<?php\nclass K { const A = 1; public $b = 2; const C = 3, D = 4; }\nenum E: string { case X = 'x'; private const L = 'l'; }\n";
        assert_eq!(constants_of("PHP", "K.php", php), ["A", "C", "D", "L", "X"]);
    }

    #[test]
    fn typescript_csharp_and_java_names_are_not_types() {
        let ts = "import * as ns from './c';\nclass Order {\n  a: ns.Customer;\n  b: (Customer: number) => Invoice;\n  c: { Customer: number };\n}\n";
        // The object type's own key is a declaration that no field symbol
        // names.
        let mut want = vec![
            row(&["Customer"], &[]),
            row(&["a"], &["ns.Customer"]),
            row(&["b"], &["Invoice"]),
            row(&["c"], &[]),
        ];
        want.sort();
        assert_eq!(types_of("TypeScript", "a.ts", ts), want);

        let cs = "class Order {\n  (int Customer, Invoice b) pair;\n  List<Customer> All { get; }\n  [Obsolete] N.Customer one, two;\n}\n";
        let mut want = vec![
            row(&["All"], &["List", "Customer"]),
            row(&["one", "two"], &["N.Customer"]),
            row(&["pair"], &["Invoice"]),
        ];
        want.sort();
        assert_eq!(types_of("C#", "A.cs", cs), want);

        let java = "class Order {\n  private @NonNull Map<String, Customer> byId, other;\n  p.Invoice last;\n}\n";
        let mut want = vec![
            row(&["byId", "other"], &["Map", "String", "Customer"]),
            row(&["last"], &["p.Invoice"]),
        ];
        want.sort();
        assert_eq!(types_of("Java", "Order.java", java), want);
    }
}

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
