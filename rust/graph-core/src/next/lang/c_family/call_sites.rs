use super::*;

pub(in super::super) fn c_exclusions(root: Node) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        match node.ty() {
            // A definition's parameter types are needed for receiver and
            // field resolution. Only a prototype should be excluded.
            b"function_definition" => todo.extend(node.field(b"body")),
            b"function_declarator" => {
                // In void (*callbacks[n()])(void), n() sizes a local array.
                // Follow only the declarator spine: bounds in a prototype's
                // parameter list are not evaluated. Outer array dimensions
                // come last in the source, so mask backwards around them.
                let mut end = node.end();
                let mut declarator = node.field(b"declarator");
                while let Some(part) = declarator {
                    if part.ty() == b"array_declarator" {
                        if let Some(size) = part.field(b"size") {
                            ranges.push(size.end()..end);
                            end = size.start();
                        }
                    }
                    declarator = if part.ty() == b"parenthesized_declarator" {
                        part.children()
                            .into_iter()
                            .find(|child| child.ty().ends_with(b"declarator"))
                    } else {
                        part.field(b"declarator")
                    };
                }
                ranges.push(node.start()..end);
            }
            b"compound_statement" => {
                // Only a direct return terminates this block. A label can be
                // reached by a jump even if it follows that return.
                let mut dead = false;
                for child in node.children() {
                    if matches!(child.ty(), b"labeled_statement" | b"case_statement")
                        || child.ty().starts_with(b"preproc_")
                    {
                        dead = false;
                    }
                    if dead {
                        // A goto may enter a nested statement. Preserve the
                        // reachable suffix and still scan it for further returns.
                        let mut nested = vec![child];
                        let mut resume = child.end();
                        let mut loops = Vec::new();
                        while let Some(n) = nested.pop() {
                            if matches!(n.ty(), b"labeled_statement" | b"case_statement") {
                                resume = n.start();
                                break;
                            }
                            if matches!(n.ty(), b"while_statement" | b"for_statement") {
                                loops.push(n);
                            }
                            nested.extend(n.children().into_iter().rev());
                        }
                        // A jump into a loop bypasses its initializer but
                        // reaches the update and condition on the back edge.
                        let mut start = child.start();
                        for enclosing in loops.into_iter().filter(|n| n.end() > resume) {
                            for field in [b"condition".as_slice(), b"update"] {
                                if let Some(part) = enclosing.field(field) {
                                    if part.start() >= start && part.end() <= resume {
                                        ranges.push(start..part.start());
                                        start = part.end();
                                    }
                                }
                            }
                        }
                        ranges.push(start..resume);
                        if resume < child.end() {
                            dead = false;
                            todo.push(child);
                        }
                    } else {
                        todo.push(child);
                        dead = child.ty() == b"return_statement";
                    }
                }
            }
            b"return_statement" | b"expression_statement" | b"initializer_list" => (),
            _ => todo.extend(node.children()),
        }
    }
    ranges
}
