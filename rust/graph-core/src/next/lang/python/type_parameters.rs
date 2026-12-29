use super::*;

// Names a Python class body defines directly, by a nested class or an
// assignment, hide the module's names of that spelling from the headers of
// the class's own methods; a TypeVar assigned in the body binds there
// instead. Functions nested deeper skip the class namespace, so each scope
// spans one method header, from `def` to the colon before its body.
pub(super) fn python_members(class: Node, src: &[u8], out: &mut Vec<Scope>) {
    let Some(body) = class.field(b"body") else {
        return;
    };
    let (mut names, mut hides, mut methods) = (Vec::new(), Vec::new(), Vec::new());
    for statement in body.children() {
        if let Some(n) = python_type_var(statement, src) {
            names.push((n, statement.start()));
            continue;
        }
        let definition = if statement.ty() == b"decorated_definition" {
            statement.field(b"definition")
        } else {
            Some(statement)
        };
        let target = match definition.map(|d| d.ty()) {
            Some(b"function_definition") => {
                methods.extend(definition);
                None
            }
            Some(b"class_definition") => definition.and_then(|d| d.field(b"name")),
            _ if statement.ty() == b"expression_statement" => statement
                .children()
                .into_iter()
                .find(|c| c.ty() == b"assignment")
                .and_then(|a| a.field(b"left")),
            _ => None,
        };
        hides.extend(target.filter(|t| identifier(*t)).and_then(|t| name(t, src)));
    }
    if names.is_empty() && hides.is_empty() {
        return;
    }
    for method in methods {
        // A TypeVar assigned after the method binds nothing in its header.
        let names: Vec<_> = names
            .iter()
            .filter(|(_, at)| *at < method.start())
            .map(|(n, _)| n.clone())
            .collect();
        if names.is_empty() && hides.is_empty() {
            continue;
        }
        let Some(block) = method.field(b"body") else {
            continue;
        };
        let Some(header) = method
            .children()
            .into_iter()
            .take_while(|c| c.end() <= block.start())
            .last()
        else {
            continue;
        };
        let (start, end) = unsafe { (ts_node_start_point(method), ts_node_end_point(header)) };
        out.push(Scope {
            start: method.start(),
            end: header.end(),
            row: (start.row as usize, end.row as usize),
            names,
            hides: hides.clone(),
            barrier: false,
            assigned: true,
        });
    }
}

// Names a Python function body defines, by a nested class or an assignment,
// are its locals: functions nested in the body see them before the module
// TypeVars of those names, the only ones they can hide here.
// A TypeVar assigned in the body binds there instead. The function's own
// header is outside the body and keeps the module's names.
pub(super) fn python_locals(
    function: Node,
    src: &[u8],
    module_vars: &[String],
    out: &mut Vec<Scope>,
) {
    let Some(body) = function.field(b"body") else {
        return;
    };
    let (mut names, mut hides) = (Vec::new(), Vec::new());
    for statement in body.children() {
        if let Some(n) = python_type_var(statement, src) {
            names.push((n, statement));
            continue;
        }
        let definition = if statement.ty() == b"decorated_definition" {
            statement.field(b"definition")
        } else {
            Some(statement)
        };
        let target = match definition.map(|d| d.ty()) {
            Some(b"class_definition") => definition.and_then(|d| d.field(b"name")),
            _ if statement.ty() == b"expression_statement" => statement
                .children()
                .into_iter()
                .find(|c| c.ty() == b"assignment")
                .and_then(|a| a.field(b"left")),
            _ => None,
        };
        hides.extend(
            target
                .filter(|t| identifier(*t))
                .and_then(|t| name(t, src))
                .filter(|n| module_vars.contains(n)),
        );
    }
    if names.is_empty() && hides.is_empty() {
        return;
    }
    // Each TypeVar binds from its own assignment to the end of the body.
    let scopes = (!hides.is_empty())
        .then(|| (body, Vec::new(), hides))
        .into_iter()
        .chain(names.into_iter().map(|(n, at)| (at, vec![n], Vec::new())));
    for (from, names, hides) in scopes {
        out.push(Scope {
            start: from.start(),
            end: body.end(),
            row: (point(from, true), point(body, false)),
            names,
            hides,
            barrier: false,
            assigned: true,
        });
    }
}

// Module assignments such as `T = TypeVar("T")`, with where each starts.
pub(super) fn python_type_vars(root: Node, src: &[u8]) -> Vec<(String, Node)> {
    root.children()
        .into_iter()
        .filter_map(|statement| Some((python_type_var(statement, src)?, statement)))
        .collect()
}

// The name a statement such as `T = TypeVar("T")` assigns.
pub(super) fn python_type_var(statement: Node, src: &[u8]) -> Option<String> {
    let assignment = statement
        .children()
        .into_iter()
        .find(|c| c.ty() == b"assignment")?;
    let (left, right) = (assignment.field(b"left")?, assignment.field(b"right")?);
    let function = right.field(b"function").filter(|_| right.ty() == b"call")?;
    let callee = trim(function.text(src));
    let callee = callee.rsplit(|&b| b == b'.').next().unwrap_or_default();
    (identifier(left) && matches!(callee, b"TypeVar" | b"ParamSpec" | b"TypeVarTuple"))
        .then(|| name(left, src))
        .flatten()
}
