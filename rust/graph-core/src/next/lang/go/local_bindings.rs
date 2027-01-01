use super::*;

pub(super) struct Go;
impl Bindings for Go {
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
        super::parse(unsafe { tree_sitter_go() }, &file.content, timeout_us)
    }
    fn scope(ty: &[u8]) -> Option<bool> {
        if matches!(
            ty,
            b"function_declaration" | b"method_declaration" | b"func_literal"
        ) {
            return Some(true);
        }
        matches!(
            ty,
            b"block"
                | b"if_statement"
                | b"for_statement"
                | b"expression_switch_statement"
                | b"type_switch_statement"
                | b"select_statement"
                | b"expression_case"
                | b"type_case"
                | b"default_case"
                | b"communication_case"
        )
        .then_some(false)
    }
    fn exclude_keys(n: Node, parent: Option<Node>, keys: &mut HashSet<usize>) {
        if n.ty() == b"literal_value" {
            // Map, array and slice keys are values; a struct's, a named
            // type's or an elided type's may be field names.
            let values = parent.is_some_and(|p| {
                p.ty() == b"composite_literal"
                    && p.field(b"type").is_some_and(|t| {
                        matches!(
                            t.ty(),
                            b"map_type"
                                | b"array_type"
                                | b"slice_type"
                                | b"implicit_length_array_type"
                        )
                    })
            });
            if !values {
                for k in n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"keyed_element")
                {
                    if let Some(key) = k
                        .children()
                        .first()
                        .and_then(|e| e.children().first().copied())
                    {
                        keys.insert(key.start());
                    }
                }
            }
        }
    }
    // A Go name is in force after its declaration: `n := LIMIT;
    // LIMIT := 2` reads the package constant first.
    fn outer(n: Node, _parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();
        match ty {
            b"short_var_declaration" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Block, n.end());
                }
            }
            b"var_spec" | b"const_spec" => {
                for c in n.children() {
                    if c.ty() == b"identifier" {
                        bind(c, Level::Block, n.end());
                    }
                }
            }
            b"range_clause" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Block, n.end());
                }
            }
            // `case v := <-ch:` in a select binds in its case.
            b"receive_statement" => {
                if let Some(left) = n.field(b"left") {
                    bind(left, Level::Block, n.end());
                }
            }
            _ => {}
        }
    }
    fn own(n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
        let ty = n.ty();

        // `switch v := x.(type)` binds v in every case.
        if ty == b"type_switch_statement" {
            if let Some(alias) = n.field(b"alias") {
                bind(alias, Level::Block, alias.end());
            }
        }
        if matches!(
            ty,
            b"function_declaration" | b"method_declaration" | b"func_literal"
        ) {
            for key in [&b"receiver"[..], b"parameters", b"result"] {
                if let Some(list) = n.field(key) {
                    for p in list.children() {
                        if matches!(
                            p.ty(),
                            b"parameter_declaration" | b"variadic_parameter_declaration"
                        ) {
                            for c in p.children() {
                                if c.ty() == b"identifier" {
                                    bind(c, Level::Block, 0);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    fn pattern(n: Node, stack: &mut Vec<Node>, _out: &mut Vec<Node>) {
        if n.ty() == b"expression_list" {
            stack.extend(n.children());
        }
    }
}
