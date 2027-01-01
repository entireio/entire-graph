//! QML's grammar includes JavaScript and typed function declarations. Walk
//! object members for declarations, then bind calls in their own functions.
use super::*;
use std::path::Path;

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    parse_view(path, src, crate::next::selected("QML"))
}

fn parse_view(path: &str, src: &[u8], bind: bool) -> Parsed {
    let mut result = Parsed::default();
    let mut parser = Parser::new(unsafe { tree_sitter_qmljs::LANGUAGE.into_raw()().cast() });
    let Some(tree) = parser.parse(src) else {
        result.failures.push(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        ));
        return result;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        result.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    }
    let Some(object) = root.field(b"root") else {
        return result;
    };
    let object = object.field(b"definition").unwrap_or(object);
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        // Qt Designer's Screen.ui.qml defines Screen, not a member named ui.
        .and_then(|s| s.split('.').next())
        .unwrap_or(path);
    let base = |node: Node| {
        node.field(b"type_name")
            .map(|n| String::from_utf8_lossy(n.text(src)))
            .unwrap_or_default()
    };
    result.entities.push(blocks::entity(
        object,
        src,
        "component",
        stem.into(),
        format!("component {stem}: {}", base(object)),
    ));

    // Only the root and inline components declare types. Child object
    // instances can have their own members, which do not belong to the type.
    let bind = bind && !root.has_error();
    let mut object_ids = std::collections::HashMap::new();
    let mut members = std::collections::HashMap::new();
    let mut functions = Vec::new();
    let mut stack = Vec::new();
    if let Some(body) = object.field(b"initializer") {
        stack.push((body, 0));
    }
    while let Some((node, owner)) = stack.pop() {
        let kind = match node.ty() {
            b"ui_binding"
                if bind
                    && node
                        .field(b"name")
                        .is_some_and(|key| key.text(src) == b"id") =>
            {
                if let Some(value) = node.field(b"value") {
                    let raw = value.text(src).trim_ascii();
                    let id = raw.strip_suffix(b";").unwrap_or(raw).trim_ascii_end();
                    object_ids
                        .entry(owner)
                        .and_modify(|o| *o = None)
                        .or_insert(Some(id));
                }
                continue;
            }
            b"ui_inline_component" => "component",
            b"ui_property" => "property",
            b"ui_signal" => "event",
            b"function_declaration" | b"generator_function_declaration" => "function",
            b"ui_object_initializer" | b"ui_annotated_object_member" => {
                stack.extend(node.children().into_iter().rev().map(|n| (n, owner)));
                continue;
            }
            _ => continue,
        };
        let Some(name) = node.field(b"name").filter(|n| n.end() > n.start()) else {
            continue;
        };
        if bind {
            // An inline component has a distinct member namespace. Repeated
            // names and properties cannot yield a unique invocation target.
            // Signals are invoked like functions, but the invocation emits an event.
            let function = kind == "function";
            members
                .entry((owner, name.text(src)))
                .and_modify(|target| *target = None)
                .or_insert_with(|| (function || kind == "event").then(|| node.start()));
            if function {
                functions.push((owner, node));
            }
        }
        let qualified = format!(
            "{}.{}",
            result.entities[owner].name,
            String::from_utf8_lossy(name.text(src))
        );
        let signature = match kind {
            "event" => normalize(&String::from_utf8_lossy(node.text(src))),
            "property" => normalize(&String::from_utf8_lossy(&src[node.start()..name.end()])),
            "component" => format!(
                "component {}: {}",
                String::from_utf8_lossy(name.text(src)),
                node.field(b"component").map(base).unwrap_or_default()
            ),
            _ => node.signature(src),
        };
        let mut entity = blocks::entity(node, src, kind, qualified, signature);
        entity.name_line = unsafe { ts_node_start_point(name).row as usize + 1 };
        if let Some(body) = node
            .field(b"component")
            .and_then(|n| n.field(b"initializer"))
        {
            stack.push((body, result.entities.len()));
        }
        result.entities.push(entity);
    }
    if !functions.is_empty() {
        let scope = local_bindings::script_scope(root, src);
        for (owner, caller) in functions {
            let mut body: Vec<_> = caller.field(b"body").into_iter().collect();
            while let Some(n) = body.pop() {
                match n.ty() {
                    // A lambda or a nested function owns its own calls. Its
                    // body need not run when the component function does.
                    b"function_declaration"
                    | b"function_expression"
                    | b"function"
                    | b"generator_function"
                    | b"generator_function_declaration"
                    | b"arrow_function"
                    | b"method_definition"
                    | b"class_declaration"
                    | b"class"
                    | b"with_statement" => continue,
                    b"call_expression" => {
                        // Also visit calls nested in the argument list or receiver.
                        body.extend(n.children().into_iter().rev());
                        let Some(callee) = n.field(b"function") else {
                            continue;
                        };
                        // A component can address its own signals and methods
                        // through its id. Check lexical shadowing on the object,
                        // never on the property token after the dot.
                        let (read, name) = match callee.ty() {
                            b"identifier" => (callee, callee),
                            b"member_expression" => {
                                let (Some(object), Some(property)) =
                                    (callee.field(b"object"), callee.field(b"property"))
                                else {
                                    continue;
                                };
                                if object.ty() != b"identifier"
                                    || object_ids.get(&owner) != Some(&Some(object.text(src)))
                                {
                                    continue;
                                }
                                (object, property)
                            }
                            _ => continue,
                        };
                        if let Some(&Some(target)) = members.get(&(owner, name.text(src))) {
                            let at = read.start();
                            if !scope.hidden.contains(&at)
                                && scope
                                    .reads
                                    .as_ref()
                                    .is_some_and(|reads| reads.contains(&at))
                            {
                                let line = unsafe { ts_node_start_point(name).row as usize + 1 };
                                result.component_calls.push((caller.start(), target, line));
                            }
                        }
                    }
                    _ => body.extend(n.children().into_iter().rev()),
                }
            }
        }
    }
    result
}

#[test]
fn qml_calls_stay_in_their_component() {
    let src = br#"import QtQml 2.12
QtObject {
    function east() { return 13 }
    function west() { return 17 }
    function pickup() { return east() }
    function deliver() { return west() }
    function shadow(east) { return east() }
    function local() { const west = () => 0; return west() }
    function other() { return obj.east() }
    component Inner: QtObject {
        function east() { return 0 }
        function pickup() { return east() }
        function isolated() { return west() }
    }
}"#;
    let parsed = parse_view("Probe.qml", src, true);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let name = |at| {
        parsed
            .entities
            .iter()
            .find(|s| s.source_start_byte == at)
            .unwrap()
            .name
            .as_str()
    };
    let calls: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(from, to, line)| (name(from), name(to), line))
        .collect();
    assert_eq!(
        calls,
        [
            ("Probe.pickup", "Probe.east", 5),
            ("Probe.deliver", "Probe.west", 6),
            ("Probe.Inner.pickup", "Probe.Inner.east", 12),
        ]
    );
    assert!(parse_view("Probe.qml", src, false)
        .component_calls
        .is_empty());
}

#[test]
fn qml_signal_invocations_respect_component_and_parameter_scope() {
    let src = br#"QtObject {
    signal ready(int count)
    function run() { ready(2) }
    function shadow(ready) { ready(2) }
    component Child: QtObject {
        signal ready()
        function run() { ready() }
    }
}"#;
    let parsed = parse_view("Probe.qml", src, true);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let events = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "event")
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].name, "Probe.ready");
    assert_eq!(events[1].name, "Probe.Child.ready");
    let mut sites = parsed
        .component_calls
        .iter()
        .map(|&(_, to, line)| (line, to))
        .collect::<Vec<_>>();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (3, events[0].source_start_byte),
            (7, events[1].source_start_byte)
        ]
    );
}

#[test]
fn component_id_signal_calls_require_an_unshadowed_receiver() {
    let src = br#"Item {
    id: container
    signal closed()
    function hide() { container.closed() }
    function other(container) { container.closed() }
    function nested() { child.closed() }
    Item { id: child; signal closed() }
}"#;
    let p = parse_view("Dialog.qml", src, true);
    assert!(p.failures.is_empty(), "{:?}", p.failures);
    assert_eq!(p.component_calls.len(), 1, "{:?}", p.component_calls);
    assert_eq!(p.component_calls[0].2, 4);
}

#[test]
fn qt6_sibling_calls_bind_in_source_order_across_forward_and_cyclic_methods() {
    // probe/qml/triangle and probe/qml/cycle. Qt 6 resolves each bare
    // method to the owning Item, including calls to later declarations.
    for (src, expected) in [
        (
            "function run() { step(); leaf(); }\nfunction step() { leaf(); }\nfunction leaf() {}",
            [
                ("Probe.run", "Probe.step", 3),
                ("Probe.run", "Probe.leaf", 3),
                ("Probe.step", "Probe.leaf", 4),
            ],
        ),
        (
            "function run() { step(); }\nfunction leaf() { run(); }\nfunction step() { leaf(); }",
            [
                ("Probe.run", "Probe.step", 3),
                ("Probe.leaf", "Probe.run", 4),
                ("Probe.step", "Probe.leaf", 5),
            ],
        ),
    ] {
        let src = format!("import QtQuick\nItem {{\n{src}\n}}");
        let parsed = parse_view("Probe.qml", src.as_bytes(), true);
        assert!(parsed.failures.is_empty());
        let name = |at| {
            parsed
                .entities
                .iter()
                .find(|s| s.source_start_byte == at)
                .unwrap()
                .name
                .as_str()
        };
        let actual = parsed
            .component_calls
            .iter()
            .map(|&(from, to, line)| (name(from), name(to), line))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}
