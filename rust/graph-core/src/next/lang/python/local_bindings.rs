use super::*;

pub(super) struct Python;
impl Bindings for Python {
    const SHARED_TREE: bool = false;
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
        super::parse(unsafe { tree_sitter_python() }, &file.content, timeout_us)
    }
    fn scope(ty: &[u8]) -> Option<bool> {
        if matches!(ty, b"function_definition" | b"lambda" | b"class_definition") {
            return Some(true);
        }
        matches!(
            ty,
            b"list_comprehension"
                | b"set_comprehension"
                | b"dictionary_comprehension"
                | b"generator_expression"
        )
        .then_some(false)
    }
    fn class(ty: &[u8]) -> bool {
        ty == b"class_definition"
    }
    fn nonlocal(n: Node) -> bool {
        matches!(n.ty(), b"global_statement" | b"nonlocal_statement")
    }
    // Only the first iterable of a comprehension executes
    // outside its scope, even when the target has the same name.
    fn outer_iterable(n: Node) -> Option<std::ops::Range<usize>> {
        n.children()
            .into_iter()
            .find(|c| c.ty() == b"for_in_clause")
            .and_then(|c| c.field(b"right"))
            .map(|expr| expr.start()..expr.end())
    }
    fn expression(_n: Node, parent: Node, _grand: Option<Node>) -> bool {
        !matches!(parent.ty(), b"global_statement" | b"nonlocal_statement")
    }
    // An assignment anywhere in a Python function makes the name
    // local to all of it, as do nested definitions and loop targets;
    // in a class body, from the end of the statement.
    fn outer(n: Node, _parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            // An import binds its alias, or the first name it imports,
            // as a local of the function around it.
            b"import_statement" | b"import_from_statement" => {
                let module = n.field(b"module_name").map(|m| m.id);
                for c in n.children() {
                    if Some(c.id) == module {
                        continue;
                    }
                    let name = match c.ty() {
                        b"aliased_import" => c.field(b"alias"),
                        b"dotted_name" => {
                            c.children().into_iter().find(|i| i.ty() == b"identifier")
                        }
                        _ => None,
                    };
                    if let Some(name) = name {
                        bind(name, Level::Function, 0);
                    }
                }
            }
            b"assignment" | b"augmented_assignment" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Function, 0);
                }
            }
            // `with cm as name`, `except E as name` and `name := value`
            // bind too.
            b"as_pattern" => {
                if let Some(alias) = n.field(b"alias").or_else(|| {
                    let parts = n.children();
                    parts
                        .iter()
                        .copied()
                        .find(|c| c.ty() == b"as_pattern_target")
                        .or_else(|| parts.into_iter().rev().find(|c| c.ty() == b"identifier"))
                }) {
                    for c in std::iter::once(alias).chain(alias.children()) {
                        if c.ty() == b"identifier" {
                            bind(c, Level::Function, 0);
                        }
                    }
                }
            }
            b"except_clause" => {
                if let Some(name) = n.field(b"alias") {
                    bind(name, Level::Function, 0);
                }
            }
            // A match capture: a pattern that is one bare name, a
            // keyword pattern's value, a splat, or a case's `as` name.
            // A dotted name is a value pattern.
            b"case_pattern" | b"keyword_pattern" | b"splat_pattern" => {
                for c in n.children() {
                    let name = match c.ty() {
                        b"dotted_name" if n.ty() != b"splat_pattern" => {
                            let parts = c.children();
                            (parts.len() == 1).then(|| parts[0])
                        }
                        b"identifier" if n.ty() == b"splat_pattern" => Some(c),
                        _ => None,
                    };
                    if let Some(name) = name.filter(|p| p.ty() == b"identifier") {
                        bind(name, Level::Function, 0);
                    }
                }
            }
            b"named_expression" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Function, 0);
                }
            }
            b"for_in_clause" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Block, 0);
                }
            }
            b"for_statement" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Function, 0);
                }
            }
            b"function_definition" | b"class_definition" => {
                if let Some(name) = n.field(b"name") {
                    bind(name, Level::Function, 0);
                }
            }
            _ => {}
        }
    }
    fn own(n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();

        if matches!(ty, b"function_definition" | b"lambda") {
            params(n, bind);
        }
    }
    fn pattern(n: Node, stack: &mut Vec<Node>, _out: &mut Vec<Node>) {
        match n.ty() {
            b"default_parameter" | b"typed_default_parameter" => stack.extend(n.field(b"name")),
            b"typed_parameter" | b"list_splat_pattern" | b"dictionary_splat_pattern" => {
                stack.extend(n.children().into_iter().find(|c| c.ty() == b"identifier"))
            }
            b"parameters" | b"lambda_parameters" | b"expression_list" | b"pattern_list"
            | b"tuple_pattern" | b"list_pattern" => stack.extend(n.children()),
            _ => {}
        }
    }
}
