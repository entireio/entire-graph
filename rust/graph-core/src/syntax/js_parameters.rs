//! Private declaration metadata for direct ParseWithStatusCtx assertions.
//! Follow binding positions only. Type annotations and default expressions
//! may contain functions whose parameters do not belong to this declaration.
use super::*;

pub(super) fn names(row: &Row, src: &[u8]) -> Vec<String> {
    let declaration = if row.flags & METHOD_FIELD != 0 {
        row.node.function_value().unwrap_or(row.node)
    } else {
        row.node
    };
    let mut stack = vec![(declaration, 0u32)];
    let mut names = Vec::new();
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        match n.ty() {
            b"function_declaration"
            | b"generator_function_declaration"
            | b"function_signature"
            | b"function"
            | b"function_expression"
            | b"generator_function"
            | b"arrow_function"
            | b"method_definition"
            | b"abstract_method_signature"
            | b"method_signature" => {
                stack.clear();
                if let Some(params) = n.field(b"parameters").or_else(|| n.field(b"parameter")) {
                    stack.push((params, 0));
                }
                break;
            }
            _ => stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .map(|child| (child, depth + 1)),
            ),
        }
    }
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let field: &[u8] = match n.ty() {
            b"identifier" | b"shorthand_property_identifier_pattern" => {
                let name = n.text(src);
                if !name.is_empty() && name != b"this" {
                    names.push(String::from_utf8_lossy(name).into_owned());
                }
                continue;
            }
            b"formal_parameters" | b"object_pattern" | b"array_pattern" | b"rest_pattern" => {
                stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|child| (child, depth + 1)),
                );
                continue;
            }
            b"required_parameter" | b"optional_parameter" => b"pattern",
            b"assignment_pattern" | b"object_assignment_pattern" => b"left",
            b"pair_pattern" => b"value",
            _ => continue,
        };
        if let Some(child) = n.field(field) {
            stack.push((child, depth + 1));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formal_parameters_keep_only_bindings_in_source_order() {
        let source = br#"class Runner {
 run(this: Runner, value: Map<A, B>, other?: Client): (x: Client) => void {return null as any;}
 invoke = ({k: first, x = fallback}, [second, ...rest]) => first;
}
function noArgs<T extends (helper: string) => void>() {}
"#;
        let parsed = parse("src/run.ts", "TypeScript", source);
        let params = |name: &str| {
            parsed
                .entities
                .iter()
                .find(|e| e.name == name)
                .unwrap()
                .parameter_names
                .as_deref()
        };
        assert_eq!(params("Runner"), None);
        assert_eq!(params("Runner.run").unwrap(), ["value", "other"]);
        assert_eq!(
            params("Runner.invoke").unwrap(),
            ["first", "x", "second", "rest"]
        );
        assert_eq!(params("noArgs").unwrap().len(), 0);
    }
    #[test]
    fn single_arrow_and_generator_parameters() {
        let p = parse(
            "app.js",
            "JavaScript",
            b"const load = path => read(path);\nconst walk = function* ({root: item}, ...options) {};\n",
        );
        assert_eq!(
            p.entities
                .iter()
                .find(|e| e.name == "load")
                .unwrap()
                .parameter_names
                .as_deref()
                .unwrap(),
            ["path"]
        );
        assert_eq!(
            p.entities
                .iter()
                .find(|e| e.name == "walk")
                .unwrap()
                .parameter_names
                .as_deref()
                .unwrap(),
            ["item", "options"]
        );
    }
}
