use super::*;

pub(super) struct CSharp;
impl Bindings for CSharp {
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
        super::parse(
            unsafe { tree_sitter_c_sharp() },
            &mask::csharp(&file.content),
            timeout_us,
        )
    }
    fn scope(ty: &[u8]) -> Option<bool> {
        if matches!(
            ty,
            b"method_declaration"
                | b"constructor_declaration"
                | b"local_function_statement"
                | b"lambda_expression"
                | b"anonymous_method_expression"
                | b"accessor_declaration"
        ) {
            return Some(true);
        }
        matches!(
            ty,
            b"block"
                | b"for_statement"
                | b"foreach_statement"
                | b"catch_clause"
                | b"using_statement"
                | b"switch_section"
                | b"switch_expression_arm"
                | b"query_expression"
        )
        .then_some(false)
    }
    // A C# `set`, `init`, `add` or `remove` accessor reads its
    // implicit `value` parameter.
    fn implicit(n: Node, src: &[u8]) -> Option<&'static str> {
        if n.ty() != b"accessor_declaration" {
            return None;
        }
        let head = n.field(b"body").map_or(n.end(), |b| b.start());
        let keyword = src[n.start()..head]
            .split(|b: &u8| !(b.is_ascii_alphanumeric() || *b == b'_'))
            .any(|w| matches!(w, b"set" | b"init" | b"add" | b"remove"));
        keyword.then_some("value")
    }
    fn expression(n: Node, parent: Node, grand: Option<Node>) -> bool {
        let is = |field: &[u8]| parent.field(field).is_some_and(|c| c.id == n.id);
        let first = || parent.children().first().is_some_and(|c| c.id == n.id);

        if is(b"type") || is(b"returns") {
            return false;
        }
        match parent.ty() {
            b"member_access_expression" => !is(b"name"),
            b"invocation_expression" => !is(b"function"),
            // `F(Limit: 2)` names a parameter.
            b"argument" => !is(b"name"),
            // `{ Limit: 3 }` in a property pattern and `[A(Limit = 2)]`
            // name members: the key before the pattern or value.
            b"subpattern" | b"attribute_argument" => !(first() && parent.children().len() > 1),
            b"qualified_name"
            | b"generic_name"
            | b"type_argument_list"
            | b"array_type"
            | b"nullable_type"
            | b"pointer_type"
            | b"ref_type"
            | b"base_list"
            | b"type_parameter_constraint"
            | b"attribute"
            | b"name_colon"
            | b"name_equals"
            | b"labeled_statement"
            | b"goto_statement"
            | b"tuple_element"
            | b"typeof_expression" => false,
            // `new T { Limit = 1 }` and `new { Limit = 1 }` name members.
            b"assignment_expression" if is(b"left") => {
                !grand.is_some_and(|p| p.ty() == b"initializer_expression")
            }
            b"anonymous_object_creation_expression" => false,
            _ => true,
        }
    }
    fn outer(n: Node, parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"local_declaration_statement" => {
                for v in n.children() {
                    if v.ty() == b"variable_declaration" {
                        csharp_declarators(v, bind);
                    }
                }
            }
            // A `for` initializer or a `using` resource, in force in the
            // statement's own scope.
            b"variable_declaration"
                if parent
                    .is_some_and(|p| matches!(p.ty(), b"for_statement" | b"using_statement")) =>
            {
                csharp_declarators(n, bind)
            }
            // Pattern, out and deconstruction variables, from the list
            // both scope tables share. A `foreach` target binds from the
            // loop body, below.
            _ if !(n.ty() == b"tuple_pattern"
                && parent.is_some_and(|p| p.ty() == b"foreach_statement"))
                && !csharp_patterns::declares(n).is_empty() =>
            {
                for name in csharp_patterns::declares(n) {
                    bind(name, Level::Block, name.start());
                }
            }
            // A local function is callable anywhere in its block.
            b"local_function_statement" => {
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
            b"method_declaration"
            | b"constructor_declaration"
            | b"local_function_statement"
            | b"lambda_expression"
            | b"anonymous_method_expression" => {
                params(n, bind);
                for c in n.children() {
                    if matches!(c.ty(), b"parameter_list" | b"implicit_parameter") {
                        bind(c, Level::Block, 0);
                    }
                }
            }
            b"catch_clause" => {
                for c in n.children() {
                    if c.ty() == b"catch_declaration" {
                        if let Some(name) = c.field(b"name") {
                            bind(name, Level::Block, 0);
                        }
                    }
                }
            }
            b"foreach_statement" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Block, body_start(n));
                }
            }
            _ => {}
        }
    }
    fn pattern(n: Node, stack: &mut Vec<Node>, out: &mut Vec<Node>) {
        match n.ty() {
            b"formal_parameter" | b"parameter" | b"spread_parameter" | b"variable_declarator" => {
                stack.extend(parameter_name(n))
            }
            b"formal_parameters"
            | b"parameter_list"
            | b"inferred_parameters"
            | b"tuple_pattern" => stack.extend(n.children()),
            b"implicit_parameter" => out.push(n),
            _ => {}
        }
    }
}
