//! Preserve the parser's parameter and result boundaries for type and flow
//! resolution. An empty parameter list and an unknown one are distinct.
use super::*;
extern "C" {
    fn ts_node_field_name_for_child(node: Node, index: u32) -> *const c_char;
}
fn fields(n: Node) -> impl Iterator<Item = (Node, &'static [u8])> {
    n.all_children()
        .into_iter()
        .enumerate()
        .map(move |(i, c)| unsafe {
            let field = ts_node_field_name_for_child(n, i as u32);
            (
                c,
                if field.is_null() {
                    &[][..]
                } else {
                    CStr::from_ptr(field).to_bytes()
                },
            )
        })
}
fn type_node(n: Node) -> bool {
    n.ty().ends_with(b"_type")
        || matches!(
            n.ty(),
            b"type" | b"type_identifier" | b"scoped_type_identifier"
        )
}
fn parameter(n: Node) -> bool {
    let t = String::from_utf8_lossy(n.ty());
    t.contains("parameter") || t.contains("pattern")
}
fn lists(n: Node) -> (Vec<Node>, Vec<Node>) {
    let mut typed = vec![];
    let mut fielded = vec![];
    for (c, f) in fields(n) {
        if f == b"parameters" {
            fielded.push(c)
        } else if f.is_empty()
            && matches!(
                c.ty(),
                b"parameters"
                    | b"parameter_list"
                    | b"formal_parameters"
                    | b"formal_parameter_list"
                    | b"method_parameters"
                    | b"function_value_parameters"
            )
        {
            typed.push(c)
        }
    }
    let lists = if fielded.is_empty() { typed } else { fielded };
    let mut entries = vec![];
    if lists.is_empty() {
        entries.extend(n.children().into_iter().filter(|c| c.ty() == b"parameter"))
    }
    for l in &lists {
        for c in l.children() {
            if matches!(
                c.ty(),
                b"optional_formal_parameters" | b"named_formal_parameters"
            ) {
                entries.extend(c.children().into_iter().filter(|n| parameter(*n)))
            } else {
                entries.push(c)
            }
        }
    }
    (lists, entries)
}
fn text(n: Node, src: &[u8]) -> &str {
    std::str::from_utf8(n.text(src)).unwrap_or_default().trim()
}
pub(super) fn signature_types(node: Node, src: &[u8]) -> Option<Box<(String, String)>> {
    let (lists, entries) = lists(node);
    if lists.is_empty() && entries.is_empty() {
        return None;
    }
    let mut params = vec![];
    for n in entries.into_iter().filter(|&n| parameter(n)) {
        if let Some(t) = n
            .field(b"type")
            .or_else(|| n.children().into_iter().find(|c| type_node(*c)))
        {
            let v = text(t, src).trim_start_matches(':').trim();
            if !v.is_empty() {
                params.push(v)
            }
        }
    }
    let result = [&b"result"[..], b"return_type", b"returns", b"type"]
        .iter()
        .find_map(|f| node.field(f))
        .or_else(|| {
            node.children()
                .into_iter()
                .filter(|c| {
                    type_node(*c)
                        && !lists
                            .iter()
                            .any(|l| c.start() >= l.start() && c.end() <= l.end())
                })
                .min_by_key(|c| lists.iter().any(|l| c.start() < l.end()))
        });
    let ret = result.map_or("", |t| {
        text(t, src)
            .trim_start_matches(':')
            .trim()
            .trim_start_matches("->")
            .trim()
    });
    Some(Box::new((params.join(", "), ret.into())))
}
fn clean(s: &str) -> Option<String> {
    let s = s
        .trim()
        .trim_start_matches("...")
        .trim_start_matches(['*', '&', '$', '@'])
        .trim();
    (!matches!(s, "" | "_" | "self" | "this") && s.chars().all(|c| c == '_' || c.is_alphanumeric()))
        .then(|| s.into())
}
fn identifiers(n: Node, src: &[u8]) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![n];
    while let Some(c) = stack.pop() {
        if matches!(
            c.ty(),
            b"identifier"
                | b"variable_name"
                | b"simple_identifier"
                | b"field_identifier"
                | b"variable"
        ) {
            out.extend(clean(text(c, src)))
        } else if !type_node(c) {
            stack.extend(c.children().into_iter().rev())
        }
    }
    out
}
pub(super) fn parameter_names(node: Node, src: &[u8]) -> Option<Vec<String>> {
    let (lists, entries) = lists(node);
    if lists.is_empty() && entries.is_empty() {
        return None;
    }
    let mut names = vec![];
    let receiver = node
        .field(b"receiver")
        .filter(|_| !lists.is_empty())
        .into_iter()
        .flat_map(|r| r.children());
    for n in receiver.chain(entries) {
        if parameter(n) {
            let start = names.len();
            for (c, f) in fields(n) {
                match f {
                    b"name" if !type_node(c) => names.extend(clean(text(c, src))),
                    b"pattern" | b"declarator" => names.extend(identifiers(c, src)),
                    _ => (),
                }
            }
            if names.len() == start {
                names.extend(identifiers(n, src).pop())
            }
            // Forwarded splats keep their sigil. In Go, the ellipsis moves
            // from before the parameter type to after the argument name.
            let raw = text(n, src);
            let prefix = &raw[..raw.len() - raw.trim_start_matches(['*', '&']).len()];
            let prefix = if prefix.is_empty() && raw.starts_with("...") {
                "..."
            } else {
                prefix
            };
            for i in start..names.len() {
                if !prefix.is_empty() {
                    names.push(format!("{prefix}{}", names[i]));
                } else if raw
                    .split_once("...")
                    .is_some_and(|(before, _)| before.contains(&names[i]))
                {
                    names.push(format!("{}...", names[i]));
                }
            }
        } else if matches!(
            n.ty(),
            b"identifier" | b"simple_identifier" | b"variable_name"
        ) {
            names.extend(clean(text(n, src)))
        }
    }
    (!names.is_empty() || !lists.is_empty()).then_some(names)
}
