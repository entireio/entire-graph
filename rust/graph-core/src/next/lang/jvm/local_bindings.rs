use super::*;

pub(super) struct Java;
impl Bindings for Java {
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
        super::parse(
            unsafe { tree_sitter_java() },
            &mask::java(&file.content),
            timeout_us,
        )
    }
    fn scope(ty: &[u8]) -> Option<bool> {
        if matches!(
            ty,
            b"method_declaration" | b"constructor_declaration" | b"lambda_expression"
        ) {
            return Some(true);
        }
        matches!(
            ty,
            b"block"
                | b"for_statement"
                | b"enhanced_for_statement"
                | b"catch_clause"
                | b"try_with_resources_statement"
                | b"switch_block"
        )
        .then_some(false)
    }
    // A bare name may refer to an inherited member in an anonymous class.
    fn anonymous(n: Node, parent: Option<Node>) -> bool {
        n.ty() == b"class_body" && parent.is_some_and(|p| p.ty() == b"object_creation_expression")
    }
    fn expression(n: Node, parent: Node, _grand: Option<Node>) -> bool {
        let is = |field: &[u8]| parent.field(field).is_some_and(|c| c.id == n.id);
        let first = || parent.children().first().is_some_and(|c| c.id == n.id);
        match parent.ty() {
            b"field_access" => !is(b"field"),
            b"method_invocation" => !is(b"name"),
            b"labeled_statement" | b"break_statement" | b"continue_statement" => false,
            b"marker_annotation" | b"annotation" => !is(b"name"),
            b"method_reference" => first(),
            _ => true,
        }
    }
    fn outer(n: Node, _parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"local_variable_declaration" => {
                for d in n.children() {
                    if d.ty() == b"variable_declarator" {
                        if let Some(name) = d.field(b"name") {
                            bind(name, Level::Block, name.start());
                        }
                    }
                }
            }
            // A pattern variable, `o instanceof Other c`, from its name.
            b"instanceof_expression" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Block, name.start());
                }
            }
            b"type_pattern" | b"record_pattern_component" => {
                for c in n.children() {
                    if c.ty() == b"identifier" {
                        bind(c, Level::Block, c.start());
                    }
                }
            }
            _ => {}
        }
    }
    fn own(n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"method_declaration" | b"constructor_declaration" | b"lambda_expression" => {
                params(n, bind)
            }
            b"catch_clause" => {
                for c in n.children() {
                    if c.ty() == b"catch_formal_parameter" {
                        if let Some(name) = c.field(b"name") {
                            bind(name, Level::Block, 0);
                        }
                    }
                }
            }
            // The iterable is read before the loop variable exists.
            b"enhanced_for_statement" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Block, body_start(n));
                }
            }
            b"try_with_resources_statement" => {
                if let Some(list) = n.field(b"resources") {
                    for r in list.children() {
                        if let Some(name) = r.field(b"name") {
                            bind(name, Level::Block, name.start());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn pattern(n: Node, stack: &mut Vec<Node>, _out: &mut Vec<Node>) {
        match n.ty() {
            b"formal_parameter" | b"parameter" | b"spread_parameter" | b"variable_declarator" => {
                stack.extend(parameter_name(n))
            }
            b"formal_parameters"
            | b"parameter_list"
            | b"inferred_parameters"
            | b"tuple_pattern" => stack.extend(n.children()),
            _ => {}
        }
    }
}
