use super::*;

pub(super) struct Js;
impl Bindings for Js {
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
        js_scopes::Scan::parse_tree(file, timeout_us)
    }
    fn scope(ty: &[u8]) -> Option<bool> {
        if matches!(
            ty,
            b"function_declaration"
                | b"generator_function_declaration"
                | b"function_expression"
                | b"function"
                | b"generator_function"
                | b"arrow_function"
                | b"method_definition"
        ) {
            return Some(true);
        }
        matches!(
            ty,
            b"statement_block"
                | b"for_statement"
                | b"for_in_statement"
                | b"catch_clause"
                | b"switch_body"
                | b"class_static_block"
                | b"class"
        )
        .then_some(false)
    }
    // An import, an export list or re-export, or `export default NAME`: module
    // statements that name bindings without reading them.
    fn declares_module_names(n: Node) -> bool {
        match n.ty() {
            b"import_statement" => true,
            b"export_statement" => {
                n.field(b"source").is_some()
                    || n.children().into_iter().any(|c| c.ty() == b"export_clause")
                    || n.field(b"value").is_some_and(|v| v.ty() == b"identifier")
            }
            _ => false,
        }
    }

    fn reference(ty: &[u8]) -> bool {
        matches!(
            ty,
            b"identifier"
                | b"shorthand_property_identifier"
                | b"shorthand_property_identifier_pattern"
        )
    }
    fn expression(n: Node, parent: Node, _grand: Option<Node>) -> bool {
        // Labels, keys, members and attribute names are other node kinds;
        // a pattern's shorthand name binds.
        // `typeof X` in a type names a type, not a run-time read.
        n.ty() != b"shorthand_property_identifier_pattern"
            && !matches!(
                parent.ty(),
                b"jsx_opening_element"
                    | b"jsx_closing_element"
                    | b"jsx_self_closing_element"
                    | b"type_query"
            )
    }
    fn outer(n: Node, _parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"lexical_declaration" | b"variable_declaration" => {
                let level = if ty == b"variable_declaration" {
                    Level::Function
                } else {
                    Level::Block
                };
                for d in n.children() {
                    if d.ty() == b"variable_declarator" {
                        if let Some(name) = d.field(b"name") {
                            bind(name, level, 0);
                        }
                    }
                }
            }
            // A TypeScript enum or namespace is a value of its name.
            b"function_declaration"
            | b"generator_function_declaration"
            | b"class_declaration"
            | b"abstract_class_declaration"
            | b"enum_declaration"
            | b"internal_module" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Block, 0);
                }
            }
            _ => {}
        }
    }
    fn own(n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"function_expression" | b"function" | b"generator_function" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Block, 0);
                }
                params(n, bind);
            }
            b"function_declaration"
            | b"generator_function_declaration"
            | b"arrow_function"
            | b"method_definition" => params(n, bind),
            b"catch_clause" => {
                if let Some(p) = n.field(b"parameter") {
                    bind(p, Level::Block, 0);
                }
            }
            b"class" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Block, 0);
                }
            }
            // `var` binds for the whole function, `let` and `const` for
            // the loop.
            b"for_in_statement" if n.field(b"kind").is_some() => {
                let level = if n.field(b"kind").is_some_and(|k| k.ty() == b"var") {
                    Level::Function
                } else {
                    Level::Block
                };
                if let Some(left) = n.field(b"left") {
                    bind(left, level, 0);
                }
            }
            _ => {}
        }
    }
    fn pattern(n: Node, stack: &mut Vec<Node>, out: &mut Vec<Node>) {
        match n.ty() {
            // The TypeScript and TSX grammars name a class with a type
            // identifier; JSX files parse with the TSX grammar.
            b"type_identifier" | b"shorthand_property_identifier_pattern" => out.push(n),
            b"pair_pattern" => stack.extend(n.field(b"value")),
            b"assignment_pattern" | b"object_assignment_pattern" => stack.extend(n.field(b"left")),
            b"required_parameter" | b"optional_parameter" => stack.extend(n.field(b"pattern")),
            b"object_pattern" | b"array_pattern" | b"rest_pattern" | b"formal_parameters" => {
                stack.extend(n.children())
            }
            _ => {}
        }
    }
}
