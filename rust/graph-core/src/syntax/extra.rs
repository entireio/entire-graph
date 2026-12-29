//! Declaration extraction for the other native grammars in parser.go.
//! Keep the walk iterative and restrict generic node names by language.
use super::*;

pub(super) mod lua;

extern "C" {
    fn ts_node_next_named_sibling(n: Node) -> Node;
    fn ts_node_prev_named_sibling(n: Node) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}

#[cfg(test)]
thread_local! {
    pub(super) static PARENT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Node {
    pub(super) fn parent(self) -> Option<Node> {
        // ts_node_parent searches down from the root; the scope table's
        // counting test asserts it never calls this.
        #[cfg(test)]
        PARENT_CALLS.with(|c| c.set(c.get() + 1));
        let n = unsafe { ts_node_parent(self) };
        (!n.id.is_null()).then_some(n)
    }
    pub(super) fn child(self, ty: &[u8]) -> Option<Node> {
        self.children().into_iter().find(|c| c.ty() == ty)
    }
    pub(super) fn sibling(self, next: bool) -> Option<Node> {
        let n = unsafe {
            if next {
                ts_node_next_named_sibling(self)
            } else {
                ts_node_prev_named_sibling(self)
            }
        };
        (!n.id.is_null()).then_some(n)
    }
    pub(super) fn find(self, types: &[&[u8]]) -> Option<Node> {
        let mut stack = vec![(self, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            if types.contains(&n.ty()) {
                return Some(n);
            }
            stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .filter(|c| {
                        !matches!(c.ty(), b"modifiers" | b"annotation" | b"type_parameters")
                    })
                    .map(|child| (child, depth + 1)),
            );
        }
        None
    }
    fn ident(self, src: &[u8]) -> &[u8] {
        let field = self.field(b"name").or_else(|| self.field(b"property"));
        let n = field.unwrap_or(self);
        let id = n.find(&[
            b"alias",
            b"bare_key",
            b"class_name",
            b"constant",
            b"field_identifier",
            b"field_name",
            b"identifier",
            b"id_name",
            b"message_name",
            b"module_name",
            b"name",
            b"package_identifier",
            b"property_identifier",
            b"rpc_name",
            b"service_name",
            b"simple_identifier",
            b"template_literal",
            b"type_constructor",
            b"type_identifier",
            b"value_name",
            b"word",
        ]);
        id.or(field).map_or(b"", |c| trim(c.text(src)))
    }
}

fn clojure_values(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| {
            !matches!(
                c.ty(),
                b"comment" | b"dis_expr" | b"meta_lit" | b"old_meta_lit"
            )
        })
        .collect()
}
fn clojure_symbol(n: Node, src: &[u8]) -> Option<&[u8]> {
    if n.ty() != b"sym_lit" {
        return None;
    }
    trim(n.field(b"name").unwrap_or(n).text(src))
        .rsplit(|&b| b == b'/')
        .next()
}

/// Byte ranges of the code an OCaml implementation runs at its top level,
/// read from the syntax tree whatever lines it spans: the body of a `let`
/// that binds no name (`let () = ...`, `let _ = ...`) and a top-level
/// expression item. None when the tree has an error, so nothing is guessed.
pub(crate) fn ocaml_top_level(src: &[u8]) -> Option<Vec<std::ops::Range<usize>>> {
    let masked = module_sites::masked(Language::OCaml, src);
    let mut parser = Parser::new(unsafe { tree_sitter_ocaml() });
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let mut out = Vec::new();
    for n in root.children() {
        match n.ty() {
            b"value_definition" if !ocaml_binds_name(n, &masked) => {
                for binding in n.children() {
                    if let Some(body) = binding
                        .field(b"body")
                        .filter(|_| binding.ty() == b"let_binding")
                    {
                        out.push(body.start()..body.end());
                    }
                }
            }
            b"expression_item" => out.push(n.start()..n.end()),
            _ => {}
        }
    }
    Some(out)
}

// Whether a let definition binds any name: a unit or wildcard pattern in
// every binding binds none.
fn ocaml_binds_name(n: Node, src: &[u8]) -> bool {
    let bindings: Vec<_> = n
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"let_binding")
        .collect();
    bindings.is_empty()
        || bindings.into_iter().any(|binding| {
            let Some(pattern) = binding
                .field(b"pattern")
                .or_else(|| binding.children().into_iter().next())
            else {
                return true;
            };
            !(pattern.ty() == b"unit" || pattern.ty() == b"value_name" && pattern.text(src) == b"_")
        })
}

fn haskell_adjacent(n: Node, next: bool) -> Option<Node> {
    let mut other = n.sibling(next)?;
    while matches!(other.ty(), b"comment" | b"haddock" | b"pragma" | b"cpp") {
        other = other.sibling(next)?
    }
    Some(other)
}
fn erlang_clause(n: Node, src: &[u8]) -> Option<(&[u8], u32)> {
    let clause = n.child(b"function_clause")?;
    let name = clause.field(b"name")?.text(src);
    let args = clause
        .field(b"args")
        .map_or(0, |a| unsafe { ts_node_named_child_count(a) });
    Some((name, args))
}
fn julia_name(mut node: Node, src: &[u8]) -> Option<&[u8]> {
    let signature = node.ty() == b"signature";
    for _ in 0..LIMIT {
        match node.ty() {
            b"signature" | b"where_expression" | b"typed_expression" => {
                node = *node.children().first()?
            }
            b"identifier" if signature => return Some(node.text(src)),
            b"call_expression" => {
                let callee = *node.children().first()?;
                return match callee.ty() {
                    b"identifier" | b"operator" | b"field_expression" => Some(callee.text(src)),
                    b"curly_expression" | b"parametrized_type_expression" => {
                        Some(callee.child(b"identifier")?.text(src))
                    }
                    _ => None,
                };
            }
            _ => return None,
        }
    }
    None
}

fn r_assignment(n: Node, src: &[u8]) -> Option<(Node, Node)> {
    let lhs = n.field(b"lhs")?;
    let rhs = n.field(b"rhs")?;
    match n.field(b"operator")?.text(src) {
        b"=" | b"<-" | b"<<-" => Some((lhs, rhs)),
        b"->" | b"->>" => Some((rhs, lhs)),
        _ => None,
    }
}

// Each suffix of a chain is a separate declaration. Cache the distance
// to its terminal value as well as the kind, since a suffix can be inside
// the depth budget even when the head is not.
type RChains = std::collections::HashMap<(usize, usize), Option<(Kind, u32)>>;

fn r_declaration<'a>(n: Node, src: &'a [u8], chains: &mut RChains) -> Option<(Kind, &'a [u8])> {
    let (target, mut value) = r_assignment(n, src)?;
    let name = match target.ty() {
        b"identifier" => target.text(src),
        b"string" => trim(target.child(b"string_content")?.text(src)),
        _ => return None,
    };
    let mut path = Vec::new();
    let mut terminal = loop {
        if value.ty() != b"binary_operator" {
            break match value.ty() {
                b"function_definition" => Some((Kind::Function, 0)),
                b"call"
                    if value.field(b"function").is_some_and(|f| {
                        matches!(
                            trim(f.text(src)),
                            b"R6Class" | b"R6::R6Class" | b"setRefClass" | b"methods::setRefClass"
                        )
                    }) =>
                {
                    Some((Kind::Class, 0))
                }
                _ => None,
            };
        }
        let key = (value.start(), value.end());
        if let Some(result) = chains.get(&key) {
            break *result;
        }
        // The entity walk can visit at most LIMIT suffixes. Looking ahead
        // another LIMIT assignments proves none can reach a declaration.
        if path.len() >= 2 * LIMIT as usize {
            path.truncate(LIMIT as usize);
            break None;
        }
        path.push(key);
        let Some((_, next)) = r_assignment(value, src) else {
            break None;
        };
        value = next;
    };
    for key in path.into_iter().rev() {
        terminal =
            terminal.and_then(|(kind, depth)| (depth + 1 < LIMIT).then_some((kind, depth + 1)));
        chains.insert(key, terminal);
    }
    terminal.map(|(kind, _)| (kind, name))
}

// Go refines a class-like node by the first non-modifier word of its
// original source. Directives between an annotation and the declaration
// therefore keep the class kind even when the AST contains "struct".
fn class_kind(mut source: &[u8]) -> Kind {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    loop {
        source = source.trim_ascii_start();
        if let Some(annotation) = source.strip_prefix(b"@") {
            let end = annotation
                .iter()
                .position(|&b| !word(b) && b != b'.')
                .unwrap_or(annotation.len());
            source = annotation[end..].trim_ascii_start();
            if source.starts_with(b"(") {
                let mut depth = 0;
                let mut quote = None;
                let mut escaped = false;
                let Some(close) = source.iter().position(|&b| {
                    if escaped {
                        escaped = false;
                    } else if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        } else if b == b'\\' {
                            escaped = true;
                        }
                    } else {
                        match b {
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            34 | 39 | 96 => quote = Some(b),
                            _ => {}
                        }
                    }
                    depth == 0
                }) else {
                    return Kind::Class;
                };
                source = &source[close + 1..];
            }
            continue;
        }
        let end = source
            .iter()
            .position(|&b| !word(b))
            .unwrap_or(source.len());
        let (token, rest) = source.split_at(end);
        match token {
            b"public" | b"private" | b"protected" | b"internal" | b"abstract" | b"final"
            | b"open" | b"sealed" | b"static" | b"inner" | b"data" | b"value" | b"expect"
            | b"actual" | b"external" | b"partial" | b"fun" | b"export" | b"default" => {}
            b"interface" if rest.trim_ascii_start().starts_with(b"class ") => {}
            b"interface" | b"protocol" => return Kind::Interface,
            b"struct" => return Kind::Struct,
            b"enum" => return Kind::Enum,
            _ => return Kind::Class,
        }
        source = rest;
    }
}

fn declaration(n: Node, src: &[u8], lang: Language, local: bool) -> Option<(Kind, &[u8])> {
    use Kind::*;
    let kind = match n.ty() {
        b"class_declaration"
        | b"class_definition"
        | b"abstract_class_declaration"
        | b"object_definition" => {
            if lang == Language::Swift && n.all_children().iter().any(|c| c.ty() == b"extension") {
                return None;
            }
            // The C# mask parses extension blocks as nested classes so the
            // grammar sees their members. Keep the enclosing static owner.
            if lang == Language::CSharp && n.text(src).starts_with(b"extension") {
                return None;
            }
            class_kind(n.text(src))
        }
        b"class" if lang == Language::Haskell => Class,
        b"record_declaration" if matches!(lang, Language::Java | Language::CSharp) => Class,
        // `@interface Audited` declares the annotation type `@Audited` uses.
        b"annotation_type_declaration" if lang == Language::Java => Annotation,
        b"delegate_declaration" if lang == Language::CSharp => Type,
        b"mixin_declaration" if lang == Language::Dart => Trait,
        b"object_declaration" if lang == Language::Kotlin => Class,
        b"companion_object" if lang == Language::Kotlin => {
            return Some((
                Class,
                n.child(b"type_identifier")
                    .map_or(b"Companion", |name| name.text(src)),
            ))
        }
        b"primary_constructor" | b"secondary_constructor" if lang == Language::Kotlin => {
            return Some((Method, b"constructor"))
        }
        b"anonymous_initializer" if lang == Language::Kotlin => return Some((Method, b"init")),
        b"const_element" if lang == Language::Php => Variable,
        b"protocol_declaration" if lang == Language::Swift => Protocol,
        b"typealias_declaration" | b"associatedtype_declaration" if lang == Language::Swift => Type,
        b"protocol_function_declaration" if lang == Language::Swift => {
            return Some((Method, n.child(b"simple_identifier")?.text(src)))
        }
        b"init_declaration" if lang == Language::Swift => return Some((Method, b"init")),
        b"deinit_declaration" if lang == Language::Swift => return Some((Method, b"deinit")),
        b"subscript_declaration" if lang == Language::Swift => return Some((Method, b"subscript")),
        b"interface_declaration" | b"interface_definition" => Interface,
        b"struct_declaration" | b"struct_definition" if lang != Language::Zig => Struct,
        b"enum_declaration" if lang != Language::Zig => Enum,
        b"trait_definition" | b"trait_declaration" => Trait,
        b"type_definition" if lang == Language::FSharp => {
            return Some((Type, n.find(&[b"type_name"])?.ident(src)))
        }
        b"type_definition"
        | b"type_alias_declaration"
        | b"data_type"
        | b"newtype"
        | b"type_synomym"
        | b"abstract_definition"
        | b"primitive_definition" => Type,
        b"module_definition" | b"module_attribute" => Module,
        b"record_decl" if lang == Language::Erlang => Struct,
        b"fun_decl" if lang == Language::Erlang => {
            let pair = erlang_clause(n, src)?;
            if n.sibling(false).and_then(|c| erlang_clause(c, src)) == Some(pair) {
                return None;
            }
            return Some((Function, pair.0));
        }
        b"named_module" | b"module_defn" if lang == Language::FSharp => {
            return Some((
                Module,
                n.field(b"name")
                    .or_else(|| n.child(b"identifier"))?
                    .text(src),
            ))
        }
        b"function_or_value_defn" if lang == Language::FSharp => {
            if let Some(head) = n.child(b"function_declaration_left") {
                return Some((Function, head.child(b"identifier")?.text(src)));
            }
            let name = n
                .child(b"value_declaration_left")?
                .find(&[b"identifier_pattern"])?
                .ident(src);
            if n.field(b"body")
                .is_some_and(|b| matches!(b.ty(), b"fun_expression" | b"function_expression"))
            {
                return Some((Function, name));
            }
            if local {
                return None;
            }
            return Some((Variable, name));
        }
        b"member_defn" if lang == Language::FSharp => {
            let head = n.find(&[b"property_or_ident", b"identifier"])?;
            let name = head.text(src).rsplit(|&b| b == b'.').next()?;
            return Some((Method, name));
        }
        b"method_declaration" | b"method_definition" => Method,
        b"constructor_declaration" | b"compact_constructor_declaration"
            if matches!(lang, Language::Java | Language::CSharp) =>
        {
            Method
        }
        b"enum_constant" if lang == Language::Java && n.field(b"body").is_some() => Class,
        b"method_signature"
            if lang == Language::Dart && n.child(b"operator_signature").is_some() =>
        {
            Method
        }
        b"type_alias" if lang == Language::Dart => {
            // Old-style typedefs put the return type before the alias.
            let mut names = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"type_identifier");
            let name = if n.child(b"formal_parameter_list").is_some() {
                names.next_back()?
            } else {
                names.next()?
            };
            return Some((Type, name.text(src)));
        }
        b"extension_declaration" if lang == Language::Dart => {
            return Some((Type, n.field(b"name")?.text(src)));
        }
        b"constructor_signature"
        | b"constant_constructor_signature"
        | b"factory_constructor_signature"
        | b"redirecting_factory_constructor_signature"
            if lang == Language::Dart =>
        {
            // Named constructors have a second identifier. A const
            // constructor wraps both identifiers in a qualified node.
            let head = n.child(b"qualified").unwrap_or(n);
            let name = head
                .children()
                .into_iter()
                .rev()
                .find(|c| c.ty() == b"identifier")?;
            return Some((Method, name.text(src)));
        }
        b"getter_signature" | b"setter_signature" if lang == Language::Dart => Method,
        b"function_signature" if lang == Language::Dart => Function,
        b"function_declaration" if lang == Language::Kotlin => {
            return Some((Function, n.child(b"simple_identifier")?.text(src)))
        }
        // `let () = main ()` and `let _ = f ()` bind no name: they are
        // top-level code, not declarations.
        b"value_definition" if lang == Language::OCaml && !ocaml_binds_name(n, src) => return None,
        b"function_declaration" | b"value_definition" => Function,
        b"function_definition" if lang == Language::R => return None,
        b"function_definition" | b"macro_definition" if lang == Language::Julia => {
            return Some((Function, julia_name(n.child(b"signature")?, src)?))
        }
        b"assignment" if lang == Language::Julia => {
            return Some((Function, julia_name(*n.children().first()?, src)?))
        }
        b"function_definition" => Function,
        b"function_statement" if lang == Language::Lua => {
            let line = trim(&src[lua_head_start(n)..n.end()]);
            let head = trim(line.strip_prefix(b"local").unwrap_or(line));
            let name = trim(head.strip_prefix(b"function")?)
                .split(|&b| b == b'(')
                .next()?;
            return Some((Function, trim(name)));
        }
        b"function" | b"bind" | b"signature" if lang == Language::Haskell => {
            let name = n.field(b"name")?.text(src);
            if haskell_adjacent(n, n.ty() == b"signature").is_some_and(|other| {
                matches!(other.ty(), b"function" | b"bind")
                    && other.field(b"name").is_some_and(|c| c.text(src) == name)
            }) {
                return None;
            }
            return Some((Function, name));
        }
        b"variable_declaration" if lang == Language::Zig => {
            let kind = n.children().into_iter().find_map(|c| match c.ty() {
                b"struct_declaration" => Some(Struct),
                b"enum_declaration" => Some(Enum),
                b"union_declaration" => Some(Type),
                _ => None,
            })?;
            return Some((kind, n.child(b"identifier")?.text(src)));
        }
        b"field" if lang == Language::Cue => {
            let name = n.text(src).split(|&b| b == b':').next()?;
            return Some((Field, trim(name)));
        }
        b"list_lit" if lang == Language::Clojure => {
            let values = clojure_values(n);
            let head = clojure_symbol(*values.first()?, src)?;
            let kind = match head {
                b"defn" | b"defn-" | b"defmacro" | b"defmulti" | b"defmethod" => Function,
                b"def" | b"defonce" => Variable,
                b"defrecord" | b"deftype" => Class,
                b"defprotocol" | b"definterface" => Interface,
                _ => return None,
            };
            return Some((kind, clojure_symbol(*values.get(1)?, src)?));
        }
        b"call" if lang == Language::Elixir => match n.child(b"identifier")?.text(src) {
            b"defmodule" => return Some((Module, n.find(&[b"alias"])?.text(src))),
            b"def" | b"defp" => {
                let head = module_sites::elixir_head(n, src)?;
                let name = match head.ty() {
                    b"identifier" => head,
                    b"call" => head.child(b"identifier")?,
                    _ => return None,
                };
                return Some((Function, name.text(src)));
            }
            _ => return None,
        },
        _ => return None,
    };
    Some((kind, n.ident(src)))
}

// Normalize before metadata looks for the name token. An object reference
// can contain comments between its parts, and quoted names are literals.
fn sql_declaration(n: Node, src: &[u8]) -> Option<(Kind, Vec<u8>)> {
    use Kind::*;
    let kind = match n.ty() {
        b"create_table" => Table,
        b"create_function" | b"create_procedure" => Function,
        b"create_view" | b"create_materialized_view" => View,
        b"create_trigger" => Trigger,
        b"create_index" => Index,
        _ => return None,
    };
    let identifier = |c: Node| {
        let raw = std::str::from_utf8(c.text(src)).ok()?.trim();
        // A bracket inside a quoted PostgreSQL identifier is literal.
        // Remove just the matching delimiter pair from the source token.
        let text = match raw.as_bytes() {
            [b'[', .., b']'] | [b'"', .., b'"'] | [96, .., 96] => &raw[1..raw.len() - 1],
            _ => raw,
        };
        (matches!(c.ty(), b"identifier" | b"literal") && !text.is_empty())
            .then_some(text.as_bytes())
    };
    if kind == Index {
        // Only unnamed indexes fall back to the table reference.
        if let Some(name) = n.children().into_iter().find_map(identifier) {
            return Some((kind, name.to_vec()));
        }
    }
    let name = n
        .child(b"object_reference")
        .into_iter()
        .flat_map(Node::children)
        .filter_map(identifier)
        .collect::<Vec<_>>()
        .join(&b'.');
    if name.is_empty() {
        return Some((kind, n.find(&[b"identifier"])?.text(src).to_vec()));
    }
    Some((kind, name))
}

// The PHP mask parses a constant in an enum body as a case. In the original
// source its `case` keyword token is `const` or a modifier instead. Check
// the token, not the node: a node starts at its attributes.
fn php_enum_const(n: Node, src: &[u8]) -> bool {
    n.all_children()
        .into_iter()
        .find(|c| c.ty() == b"case")
        .is_some_and(|keyword| !src[keyword.start()..keyword.end()].eq_ignore_ascii_case(b"case"))
}

// The byte ranges of a masked enum constant's elements, each `NAME = value`
// as a const_element would span it, read from the original source.
fn php_const_elements(n: Node, src: &[u8]) -> Vec<(usize, usize)> {
    let Some(name) = n.child(b"name") else {
        return Vec::new();
    };
    let base = name.start();
    let comments = super::mask::php_blank_comments(&src[base..n.end()], true);
    let code = super::mask::php_blank_code(&src[base..n.end()], true);
    let mut spans = Vec::new();
    let (mut depth, mut from) = (0usize, 0);
    for (i, &c) in code.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' | b';' if depth == 0 => {
                spans.push((from, i));
                from = i + 1;
            }
            _ => {}
        }
    }
    spans.push((from, code.len()));
    // Trim with comments blanked, so a comment around an element is not
    // part of it; string literals stay.
    spans
        .into_iter()
        .filter_map(|(a, b)| {
            let text = &comments[a..b];
            let lead = text.len() - text.trim_ascii_start().len();
            let text = text.trim_ascii();
            (!text.is_empty()).then(|| (base + a + lead, base + a + lead + text.len()))
        })
        .collect()
}

fn php_const_name(src: &[u8], start: usize) -> &[u8] {
    let len = src[start..]
        .iter()
        .take_while(|&&c| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80)
        .count();
    &src[start..start + len]
}

fn fields(n: Node, src: &[u8], lang: Language, local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"field_declaration" if matches!(lang, Language::Java | Language::CSharp) => {
            let declaration = n.child(b"variable_declaration").unwrap_or(n);
            return declaration
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"variable_declarator")
                .map(|c| c.ident(src))
                .filter(|s| !s.is_empty())
                .collect();
        }
        b"enum_case" if lang == Language::Php && !php_enum_const(n, src) => {
            return vec![n.ident(src)]
        }
        // Constants with a class body already own their methods as classes.
        b"enum_constant" if lang == Language::Java && n.field(b"body").is_none() => {
            return vec![n.ident(src)]
        }
        b"enum_member_declaration" if lang == Language::CSharp => return vec![n.ident(src)],
        b"enum_entry" if matches!(lang, Language::Kotlin | Language::Swift) => {
            return n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"simple_identifier")
                .map(|c| c.text(src))
                .take(if lang == Language::Kotlin {
                    1
                } else {
                    usize::MAX
                })
                .collect();
        }
        b"protocol_property_declaration" if lang == Language::Swift => {
            return n
                .child(b"pattern")
                .and_then(|p| p.child(b"simple_identifier"))
                .map(|c| vec![c.text(src)])
                .unwrap_or_default()
        }
        b"class_parameter" if lang == Language::Kotlin => {
            // The production supplemental scan matches "class Name(" only,
            // excluding generic or explicitly annotated constructors.
            let ctor = unsafe { ts_node_parent(n) };
            if ctor.id.is_null() || !trim(ctor.text(src)).starts_with(b"(") {
                return vec![];
            }
            if src[..ctor.start()].trim_ascii_end().ends_with(b">") {
                return vec![];
            }
            if !n
                .all_children()
                .iter()
                .any(|c| matches!(c.text(src), b"val" | b"var"))
            {
                return vec![];
            }
            return n
                .child(b"simple_identifier")
                .map(|c| vec![c.text(src)])
                .unwrap_or_default();
        }
        b"property_declaration"
            if matches!(lang, Language::Swift | Language::CSharp | Language::Kotlin) =>
        {
            if lang == Language::Kotlin {
                let mut parent = unsafe { ts_node_parent(n) };
                // Without whitespace before the brace, the grammar wraps
                // the final property in a single error node.
                if parent.ty() == b"ERROR" && parent.children().len() == 1 {
                    parent = unsafe { ts_node_parent(parent) };
                }
                if local || parent.ty() != b"class_body" {
                    return vec![];
                }
            }
            if lang == Language::Swift {
                // A let or var in a function, closure, accessor or other
                // statement list is a local, not a stored property.
                let mut parent = unsafe { ts_node_parent(n) };
                if parent.ty() == b"ERROR" && parent.children().len() == 1 {
                    parent = unsafe { ts_node_parent(parent) };
                }
                if !matches!(parent.ty(), b"class_body" | b"enum_class_body") {
                    return vec![];
                }
            }
            let name = n.field(b"name").or_else(|| {
                n.child(b"variable_declaration")?
                    .child(b"simple_identifier")
            });
            if let Some(name) = name {
                return vec![trim(name.text(src))];
            }
        }
        _ => {}
    }
    vec![]
}

#[derive(Clone, Copy, Default)]
struct Context {
    owner: Option<usize>,
    callable: bool,
    local: bool,
    initializer: bool,
    nested_let: bool,
}

pub(super) fn walk(
    root: Node,
    src: &[u8],
    lang: Language,
    mut calls: Option<&mut bare_calls::Facts>,
) -> Declarations {
    use Kind::*;
    let mut out = Declarations::default();
    let mut r_chains = RChains::new();
    let csharp = calls.as_ref().and_then(|_| std::str::from_utf8(src).ok());
    let mut stack = vec![(root, 0, Context::default())];
    let resets = matches!(lang, Language::Swift | Language::Kotlin | Language::Php);
    while let Some((n, depth, mut ctx)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        if let (Some(facts), Some(source)) = (calls.as_deref_mut(), csharp) {
            facts.record(n, source);
        }
        let swift_type = lang == Language::Swift
            && matches!(n.ty(), b"class_declaration" | b"protocol_declaration");
        // A named type inside a Swift initializer or getter owns its body.
        // Enter at its declaration so its members cannot leak to the outer
        // type. Anonymous class bodies still inherit the field's owner.
        if ctx.initializer {
            if !swift_type && !matches!(n.ty(), b"class_body" | b"interface_body" | b"enum_body") {
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
            ctx.initializer = false;
        }
        // The PHP mask parses an enum constant as one bare case. Publish
        // each of its elements as the class constant it is.
        if lang == Language::Php && n.ty() == b"enum_case" && php_enum_const(n, src) {
            let mut line = unsafe { ts_node_start_point(n).row as usize + 1 };
            let mut at = n.start();
            for (start, end) in php_const_elements(n, src) {
                line += src[at..start].iter().filter(|&&b| b == b'\n').count();
                at = start;
                let row = out.emit(n, Variable, ctx.owner, php_const_name(src, start), ELEMENT);
                out.elements.insert(row, (start, end, line));
            }
            continue;
        }
        let value_parent = if lang == Language::OCaml && n.ty() == b"value_definition" {
            n.parent()
        } else {
            None
        };
        if let Some(item) = value_parent.and_then(|p| ocaml_modules::structure_item(n, p, src)) {
            if let ocaml_modules::StructureItem::Group(members) = item {
                for member in members {
                    let row = out.emit(
                        member.binding,
                        Method,
                        ctx.owner,
                        member.name.text(src),
                        ELEMENT,
                    );
                    let line = unsafe { ts_node_start_point(member.keyword).row as usize + 1 };
                    out.elements
                        .insert(row, (member.keyword.start(), member.binding.end(), line));
                }
            }
            // Even a hidden row for a private binding would count as a
            // duplicate when assigning symbol IDs. Still visit its body.
            ctx.local = true;
            stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
            continue;
        }
        if ctx.owner.is_some() {
            let names = fields(n, src, lang, ctx.local);
            if !names.is_empty() {
                let swift = (lang == Language::Swift && n.ty() == b"property_declaration")
                    .then(|| n.all_children());
                if let Some(tokens) = swift.filter(|ts| ts.iter().any(|c| c.ty() == b",")) {
                    for binding in swift_receivers::property_bindings(&tokens) {
                        let pattern = binding.pattern;
                        let row =
                            out.emit(pattern, Field, ctx.owner, trim(pattern.text(src)), ELEMENT);
                        let line = unsafe { ts_node_start_point(pattern).row as usize + 1 };
                        out.elements
                            .insert(row, (pattern.start(), binding.end, line));
                    }
                } else {
                    for name in names.into_iter().filter(|s| !s.is_empty()) {
                        out.emit(n, Field, ctx.owner, name, 0);
                    }
                }
                ctx.initializer = true;
                ctx.local = true;
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
        }
        if lang == Language::Swift
            && n.ty() == b"class_declaration"
            && n.all_children().iter().any(|c| c.ty() == b"extension")
        {
            // An extension scopes its children, but does not re-declare the class.
            let ty = n
                .field(b"name")
                .map_or_else(|| n.ident(src), |v| v.text(src));
            let name = trim(ty.split(|&b| b == b'<').next().unwrap_or_default());
            ctx.owner = Some(out.emit(n, Class, None, name, SCOPE_ONLY));
        }
        let sql;
        let declared = if lang == Language::Sql {
            sql = sql_declaration(n, src);
            sql.as_ref().map(|(kind, name)| (*kind, name.as_slice()))
        } else if lang == Language::R && n.ty() == b"binary_operator" {
            r_declaration(n, src, &mut r_chains)
        } else {
            declaration(n, src, lang, ctx.local || ctx.nested_let)
        };
        if let Some((mut kind, name)) = declared.filter(|(_, name)| !name.is_empty()) {
            let lua_name;
            let name = if lang == Language::Lua && n.ty() == b"function_statement" {
                // Both "A.B" and "A:B" publish the qualified name "A.B".
                // A projected Luau head keeps `<T>` in the file's text
                // before "(", which no Lua name contains. Only then, and only
                // in an intact node, the name is the identifier node instead.
                lua_name = match n.child(b"function_name") {
                    Some(qualified) => qualified
                        .children()
                        .into_iter()
                        .filter(|child| child.ty() == b"identifier")
                        .map(|child| trim(child.text(src)))
                        .collect::<Vec<_>>()
                        .join(&b'.'),
                    None => n
                        .child(b"identifier")
                        .filter(|_| name.contains(&b'<') && !n.has_error())
                        .map(|id| trim(id.text(src)).to_vec())
                        .unwrap_or_default(),
                };
                if lua_name.is_empty() {
                    name
                } else {
                    &lua_name
                }
            } else {
                name
            };
            let callable = matches!(kind, Method | Function);
            let scoped = callable
                && !(matches!(
                    lang,
                    Language::FSharp | Language::Clojure | Language::Erlang
                ) && kind == Function)
                && !(matches!(lang, Language::Julia | Language::Lua) && name.contains(&b'.'));
            if scoped && ctx.owner.is_some() {
                if ctx.callable && resets {
                    kind = Function
                } else {
                    kind = Method
                }
            }
            // Extensions contribute a scope-only owner. Protocol bodies can
            // declare associated types and aliases, handled separately below.
            let swift_member = swift_type
                && !ctx.callable
                && n.parent()
                    .is_some_and(|body| matches!(body.ty(), b"class_body" | b"enum_class_body"));
            // Enum entries and anonymous objects also have class bodies,
            // but they do not introduce an owner row in this walk.
            let kotlin_member = lang == Language::Kotlin
                && n.ty() == b"class_declaration"
                && ctx.owner.is_some_and(|owner| {
                    n.parent()
                        .filter(|body| matches!(body.ty(), b"class_body" | b"enum_class_body"))
                        .and_then(Node::parent)
                        .is_some_and(|decl| decl.id == out.rows[owner].node.id)
                });
            // A Java member type must be in the declaring type's own body.
            // Local declarations and anonymous classes can have the same
            // context, but do not belong to that enclosing type.
            let java_member = lang == Language::Java
                && matches!(kind, Class | Interface | Enum | Annotation)
                && ctx.owner.is_some_and(|owner| {
                    n.parent()
                        .and_then(|body| match body.ty() {
                            b"class_body" | b"interface_body" | b"annotation_type_body" => {
                                body.parent()
                            }
                            b"enum_body_declarations" => body.parent().and_then(Node::parent),
                            _ => None,
                        })
                        .is_some_and(|decl| decl.id == out.rows[owner].node.id)
                });
            let owner = if scoped
                || swift_member
                || kotlin_member
                || java_member
                || matches!(
                    n.ty(),
                    b"enum_constant"
                        | b"companion_object"
                        | b"const_element"
                        | b"associatedtype_declaration"
                        | b"typealias_declaration"
                        | b"delegate_declaration"
                        | b"object_declaration"
                )
                // C# has no local type declarations. The nearest type
                // owns the declaration even across preprocessor directives.
                || lang == Language::CSharp && matches!(kind, Class | Struct | Interface | Enum)
            {
                ctx.owner
            } else {
                None
            };
            let flags = if lang == Language::Swift
                && callable
                && n.parent().is_some_and(|p| p.ty() == b"protocol_body")
            {
                BODYLESS
            } else if lang == Language::OCaml {
                // A let expression also occurs outside a named callable.
                if value_parent.is_some_and(|p| p.ty() == b"let_expression") {
                    LOCAL
                } else {
                    0
                }
            } else if callable && ctx.local {
                LOCAL
            } else if lang == Language::Dart
                && callable
                && n.parent().is_some_and(|p| {
                    p.ty() == b"lambda_expression"
                        && p.parent()
                            .is_some_and(|d| d.ty() == b"local_function_declaration")
                })
            {
                // A Dart body is a sibling of its signature, so the walk
                // never enters it as a callable: mark the declaration itself.
                LOCAL
            } else {
                0
            };
            let id = out.emit(n, kind, owner, name, flags);
            // Constructor parameters are members of the enclosing class.
            if lang == Language::Kotlin && n.ty() == b"primary_constructor" {
                stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
                continue;
            }
            if matches!(
                kind,
                Class | Interface | Struct | Type | Trait | Module | Protocol
            ) || lang == Language::Java && kind == Annotation
                || kind == Enum
                    && matches!(
                        lang,
                        Language::Java
                            | Language::Swift
                            | Language::CSharp
                            | Language::Kotlin
                            | Language::Php
                    )
            {
                ctx.owner = Some(id);
                ctx.callable = false;
            }
            if callable {
                if lang != Language::R {
                    ctx.local = true
                }
                if resets && ctx.owner.is_some() {
                    ctx.owner = Some(id);
                    ctx.callable = true;
                }
            }
        }
        if lang == Language::FSharp && matches!(n.ty(), b"function_or_value_defn" | b"member_defn")
        {
            ctx.nested_let = true;
        }
        if lang == Language::R && n.ty() == b"function_definition" {
            ctx.local = true
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1, ctx)));
    }
    drop_scope_only(&mut out);
    out
}
const SCOPE_ONLY: u32 = 1 << 31;

// Drop rows that only scope their children, keeping each element span on
// the row it belongs to as the indices shift.
fn drop_scope_only(out: &mut Declarations) {
    let mut kept = 0;
    let mut elements = std::collections::HashMap::with_capacity(out.elements.len());
    for (i, row) in out.rows.iter().enumerate() {
        if row.flags & SCOPE_ONLY == 0 {
            if let Some(&span) = out.elements.get(&i) {
                elements.insert(kept, span);
            }
            kept += 1;
        }
    }
    out.elements = elements;
    out.rows.retain(|r| r.flags & SCOPE_ONLY == 0);
}

fn dart_body(n: Node) -> Option<Node> {
    let p = unsafe { ts_node_parent(n) };
    let head = if !p.id.is_null() && p.ty() == b"method_signature" {
        p
    } else {
        n
    };
    head.sibling(true).filter(|s| s.ty() == b"function_body")
}

fn extended(e: &mut Entity, last: Node, src: &[u8]) {
    e.end_line = unsafe { ts_node_end_point(last).row as usize + 1 };
    e.source_end_byte = last.end();
    e.body_hash = hash(&normalize(&String::from_utf8_lossy(
        &src[e.source_start_byte..last.end()],
    )));
}

// A symbol container spans all its nested blocks. Capture the lexical
// extent while the tree is alive, except for function-scoped var bindings.
fn enclosing_js_block(mut node: Node) -> std::ops::Range<u32> {
    loop {
        node = unsafe { ts_node_parent(node) };
        if node.id.is_null() || node.ty() == b"variable_declaration" {
            return 0..0;
        }
        if matches!(
            node.ty(),
            b"statement_block" | b"switch_body" | b"for_statement" | b"for_in_statement"
        ) {
            return node.start() as u32..node.end() as u32;
        }
    }
}

pub(super) fn adjust(
    row: &Row,
    src: &[u8],
    lang: Language,
    mut e: Entity,
    element: Option<(usize, usize, usize)>,
) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    match lang {
        Language::Lua if row.kind == Kind::Module => {
            // Keep table contents out of the signature, including data fields.
            e.signature = format!("local {}", e.name);
            let head = lua_head_start(n);
            e.start_line += src[n.start()..head].iter().filter(|&&c| c == b'\n').count();
            e.source_start_byte = head;
            let block = String::from_utf8_lossy(&src[head..n.end()]);
            e.body_hash = hash(&normalize(&block));
            e.fingerprint = fingerprint(&e, &block);
            e.declaration_line = e.start_line;
            return e;
        }
        Language::Lua if n.ty() == b"function_statement" => {
            // The Lua grammar includes preceding whitespace in the node.
            // Keep the published span, but do not consume a sibling on the
            // previous line when assigning calls to their enclosing function.
            let head = lua_head_start(n);
            let prefix = &src[n.start()..head];
            // Only a projected Luau file folds erased syntax into the span.
            // Such a declaration starts at its own keyword.
            if !prefix.iter().all(u8::is_ascii_whitespace) {
                let block = String::from_utf8_lossy(&src[head..n.end()]);
                e.start_line += prefix.iter().filter(|&&b| b == b'\n').count();
                e.source_start_byte = head;
                e.signature = normalize(&String::from_utf8_lossy(
                    &src[head..n.header_end(src).max(head)],
                ))
                .trim_end_matches(['{', ':', ';', ' ', '\t', '\r', '\n'])
                .trim()
                .to_owned();
                e.body_hash = hash(&normalize(&block));
                e.fingerprint = fingerprint(&e, &block);
                e.declaration_line = e.start_line;
                return e;
            }
            e.declaration_line = e.start_line + prefix.iter().filter(|&&b| b == b'\n').count();
            return e;
        }
        Language::JavaScript | Language::TypeScript if e.local && row.kind == Kind::Function => {
            e.js_block = enclosing_js_block(n);
        }
        Language::JavaScript | Language::TypeScript
            if matches!(n.ty(), b"method_definition" | b"pair") && row.kind == Kind::Method =>
        {
            // Only a direct object method belongs to the variable binding.
            let body = unsafe { ts_node_parent(n) };
            if !body.id.is_null() && body.ty() == b"object" {
                let decl = unsafe { ts_node_parent(body) };
                if !decl.id.is_null() && decl.ty() == b"variable_declarator" {
                    e.js_object_owner = decl.start() as u32;
                }
            }
        }
        Language::Clojure => {
            let values = clojure_values(n);
            e.signature = header(
                values
                    .get(2)
                    .filter(|v| v.ty() == b"vec_lit")
                    .unwrap_or(&values[1])
                    .end(),
            );
        }
        Language::Dart => {
            if let Some(body) = dart_body(n) {
                extended(&mut e, body, src)
            }
        }
        Language::Erlang if n.ty() == b"fun_decl" => {
            let pair = erlang_clause(n, src);
            let mut last = n;
            while let Some(next) = last
                .sibling(true)
                .filter(|s| s.ty() == b"fun_decl" && erlang_clause(*s, src) == pair)
            {
                last = next;
            }
            extended(&mut e, last, src);
            e.signature = n
                .child(b"function_clause")
                .unwrap()
                .signature(src)
                .trim_end_matches("->")
                .trim()
                .to_owned();
        }
        Language::FSharp => {
            let end = match n.ty() {
                b"named_module" => n.field(b"name").map(Node::end),
                b"module_defn" => n.child(b"identifier").map(Node::end),
                b"type_definition" => n
                    .children()
                    .into_iter()
                    .find(|c| c.ty().ends_with(b"_type_defn"))
                    .and_then(|c| c.field(b"block"))
                    .map(Node::start),
                b"member_defn" => n
                    .child(b"method_or_prop_defn")
                    .and_then(|c| c.children().last().copied())
                    .map(Node::start),
                _ => None,
            };
            if let Some(end) = end.filter(|&end| end > n.start()) {
                e.signature = header(end).trim_end_matches(['=', ':', ' ']).to_owned()
            }
        }
        Language::Julia => {
            let head = match n.ty() {
                b"function_definition" | b"macro_definition" => n.child(b"signature"),
                b"struct_definition" => n.child(b"type_head"),
                b"abstract_definition" | b"primitive_definition" => Some(n),
                b"module_definition" => n.field(b"name"),
                b"assignment" => n.children().first().copied(),
                _ => None,
            };
            if let Some(h) = head {
                e.signature = header(h.end());
                // Julia keeps its header as the signature but uses the full
                // definition as rename evidence, including one-line bodies.
                let block = String::from_utf8_lossy(n.text(src));
                let name = e
                    .name
                    .get(e.name.len().saturating_sub(row.unqualified)..)
                    .unwrap_or(&e.name);
                e.fingerprint = match block.split_once('\n') {
                    Some((_, tail)) => hash(&normalize(tail)),
                    None => hash(&normalize(&block.replace(name, "<name>"))),
                };
                return e;
            }
        }
        Language::Hcl => return super::hcl::adjust(row, src, e),
        Language::Php | Language::OCaml if row.flags & ELEMENT != 0 => {
            // A PHP constant includes the value the mask blanked. An OCaml
            // binding includes its keyword and ends before the next member.
            let Some((start, end, line)) = element else {
                return e;
            };
            let text = &src[start..end];
            let block = String::from_utf8_lossy(text);
            e.start_line = line;
            e.end_line = e.start_line + text.iter().filter(|&&b| b == b'\n').count();
            e.source_start_byte = start;
            e.source_end_byte = end;
            e.signature = normalize(&block).trim().to_owned();
            e.body_hash = hash(&normalize(&block));
            e.fingerprint = fingerprint(&e, &block);
            return e;
        }
        Language::Cue => {
            e.signature = n.signature(src);
            e.body_hash = hash(&normalize(&String::from_utf8_lossy(n.text(src))))
        }
        Language::Swift if n.ty() == b"subscript_declaration" => {
            if let Some(body) = n.child(b"computed_property") {
                e.signature = header(body.start()).trim_end().to_owned();
            }
        }
        Language::Swift if row.kind == Kind::Field => {
            let pattern = if let Some((start, end, line)) = element {
                e.source_end_byte = end;
                e.end_line = line + src[start..end].iter().filter(|&&b| b == b'\n').count();
                if let Some(annotation) = n.sibling(true).filter(|t| t.ty() == b"type_annotation") {
                    let Some(ty) = annotation.field(b"name") else {
                        return e;
                    };
                    let ty = String::from_utf8_lossy(ty.text(src));
                    e.signature.push(' ');
                    e.signature.push_str(&ty);
                    e.fingerprint = hash(&normalize(&e.signature));
                    if annotation.end() == end {
                        e.body_hash = hash(&ty);
                        return e;
                    }
                }
                n
            } else if n.ty() == b"property_declaration" && n.field(b"value").is_some() {
                let Some(pattern) = n.child(b"pattern") else {
                    return e;
                };
                pattern
            } else {
                return e;
            };
            // Splitting a declaration must not change the hash of an unchanged binding.
            let body = &src[pattern.end()..e.source_end_byte];
            e.body_hash = hash(&normalize(&String::from_utf8_lossy(body)));
            return e;
        }
        Language::CSharp | Language::Kotlin if row.kind == Kind::Field => {
            let decl = n.child(b"variable_declaration").unwrap_or(n);
            if let Some(ty) = decl.field(b"type").or_else(|| {
                decl.children()
                    .into_iter()
                    .find(|c| matches!(c.ty(), b"user_type" | b"nullable_type"))
            }) {
                let ty = String::from_utf8_lossy(trim(ty.text(src)));
                e.signature = format!("{} {}", e.name.rsplit('.').next().unwrap(), ty);
                e.body_hash = if n.ty() == b"class_parameter" {
                    let before = &src[..n.start()];
                    let blank = before.len() - before.trim_ascii_end().len();
                    e.start_line = e.start_line.saturating_sub(
                        before[before.len() - blank..]
                            .iter()
                            .filter(|&&b| b == b'\n')
                            .count(),
                    );
                    // The Kotlin grammar may stop at a shorter masked default
                    // argument. The original source through ',' or ')' defines the field.
                    let end = src[n.end()..]
                        .iter()
                        .position(|&b| matches!(b, b',' | b')' | b'\n'))
                        .map_or(n.end(), |i| n.end() + i);
                    hash(&normalize(&String::from_utf8_lossy(&src[n.start()..end])))
                } else {
                    hash(&ty)
                };
                e.fingerprint = hash(&normalize(&e.signature));
            }
            return e;
        }
        _ => return e,
    }
    e.fingerprint = fingerprint(
        &e,
        &String::from_utf8_lossy(&src[e.source_start_byte..e.source_end_byte]),
    );
    e
}

#[cfg(test)]
mod element_span_tests {
    use super::*;

    #[test]
    fn element_spans_follow_their_rows_past_scope_only_rows() {
        let mut parser = Parser::new(unsafe { tree_sitter_php() });
        let src = b"<?php\n";
        let tree = parser.parse(src).unwrap();
        let node = unsafe { ts_tree_root_node(tree.0) };
        let mut out = Declarations::default();
        out.emit(node, Kind::Class, None, b"Scope", SCOPE_ONLY);
        let first = out.emit(node, Kind::Variable, None, b"A", ELEMENT);
        out.emit(node, Kind::Class, None, b"Other", SCOPE_ONLY);
        let second = out.emit(node, Kind::Variable, None, b"B", ELEMENT);
        out.elements.insert(first, (1, 2, 3));
        out.elements.insert(second, (4, 5, 6));
        drop_scope_only(&mut out);
        assert_eq!(out.rows.len(), 2);
        assert_eq!(out.elements.get(&0), Some(&(1, 2, 3)));
        assert_eq!(out.elements.get(&1), Some(&(4, 5, 6)));
    }
}

// The pinned Lua grammar folds the whitespace before a function into its
// first token. In a projected Luau file that span can hold erased syntax
// (a type alias, an annotation), so the head starts where the keyword token
// ends, less the keyword itself. In any other file the span is whitespace.
fn lua_head_start(n: Node) -> usize {
    let Some(first) = n.all_children().into_iter().next() else {
        return n.start();
    };
    let keyword = match first.ty() {
        b"local" => 5,
        b"function_start" => 8,
        _ => return n.start(),
    };
    first
        .end()
        .checked_sub(keyword)
        .filter(|&start| start >= n.start())
        .unwrap_or(n.start())
}
