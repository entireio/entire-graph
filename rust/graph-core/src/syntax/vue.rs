// Inspect the SFC's existing script tree. Only the default export's own
// options supply instance methods, including when the export lives in JS.
use super::*;
use std::collections::HashMap;

fn watcher(mut value: Node, src: &[u8]) -> Option<String> {
    if value.ty() == b"object" {
        value = value
            .children()
            .into_iter()
            .find(|n| n.field(b"key").is_some_and(|k| k.text(src) == b"handler"))?
            .field(b"value")?;
    }
    if value.ty() != b"string" || value.end() <= value.start() + 2 {
        return None;
    }
    Some(String::from_utf8_lossy(&src[value.start() + 1..value.end() - 1]).into_owned())
}

fn binding(
    entities: &mut Vec<Entity>,
    node: Node,
    key: Option<Node>,
    src: &[u8],
    vue: Option<VueDeclaration>,
) {
    let Some(key) = key.filter(|k| matches!(k.ty(), b"identifier" | b"property_identifier")) else {
        return;
    };
    let name = String::from_utf8_lossy(key.text(src)).into_owned();
    let block = String::from_utf8_lossy(node.text(src));
    let mut e = Entity {
        vue: vue.map(Box::new),
        kind: "variable".into(),
        signature: name.clone(),
        name_line: declaration_name_line(node, &name, src),
        name,
        start_line: unsafe { ts_node_start_point(node).row as usize + 1 },
        end_line: unsafe { ts_node_end_point(node).row as usize + 1 },
        source_start_byte: node.start(),
        source_end_byte: node.end(),
        body_hash: hash(&normalize(&block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    entities.push(e);
}

pub(super) fn declarations(root: Node, src: &[u8], inline: bool, entities: &mut Vec<Entity>) {
    let at: HashMap<_, _> = entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.source_start_byte, i))
        .collect();
    stores(root, src, inline, entities, &at);
    for stmt in root.children() {
        let export = stmt.ty() == b"export_statement";
        let decl = if export {
            stmt.field(b"declaration")
        } else {
            Some(stmt)
        };
        if let Some(decl) =
            decl.filter(|n| matches!(n.ty(), b"lexical_declaration" | b"variable_declaration"))
        {
            for n in decl.children() {
                let Some(call) = n.field(b"value").filter(|n| n.ty() == b"call_expression") else {
                    continue;
                };
                match call.field(b"function").map(|n| n.text(src)) {
                    Some(b"defineModel") if inline && !export => {
                        binding(entities, n, n.field(b"name"), src, None)
                    }
                    _ => {}
                }
            }
        }
        if !export {
            continue;
        }
        let Some(mut obj) = stmt.field(b"value") else {
            continue;
        };
        if obj.ty() == b"call_expression"
            && obj
                .field(b"function")
                .is_some_and(|f| f.text(src) == b"defineComponent")
        {
            let Some(arg) = obj
                .field(b"arguments")
                .and_then(|a| a.children().into_iter().next())
            else {
                continue;
            };
            obj = arg;
        }
        if obj.ty() != b"object" {
            continue;
        }
        // Ordinary modules expose methods registrations and setup's direct
        // return object, not every helper declared in the file.
        let module: HashMap<_, _> = entities
            .iter()
            .filter(|e| e.kind == "function" && !e.local)
            .map(|e| (e.name.clone(), e.source_start_byte))
            .collect();
        let mut public = HashMap::new();
        let mut setup = HashMap::new();
        for option in obj.children() {
            let (name, func) = if option.ty() == b"pair" {
                (option.field(b"key"), option.field(b"value"))
            } else {
                (option.field(b"name"), Some(option))
            };
            if let Some(f) = func.filter(|_| name.is_some_and(|k| k.text(src) == b"setup")) {
                setup = setup_members(f, src, module.clone());
            }
            if option.ty() == b"method_definition" {
                if let Some(&i) = at.get(&option.start()) {
                    entities[i].vue = Some(Box::new(VueDeclaration::Option))
                }
                continue;
            }
            let Some(key) = option.field(b"key") else {
                continue;
            };
            let section = key.text(src);
            if !matches!(section, b"computed" | b"methods" | b"watch") {
                continue;
            }
            let Some(group) = option.field(b"value").filter(|n| n.ty() == b"object") else {
                continue;
            };
            if section == b"methods" {
                object_members(group, src, &mut public, &module, &mut vec![], false);
            }
            for item in group.children() {
                if item.ty() == b"method_definition" {
                    if let Some(&i) = at.get(&item.start()) {
                        entities[i].vue = Some(Box::new(if section == b"computed" {
                            VueDeclaration::Computed
                        } else {
                            VueDeclaration::Method { template: false }
                        }))
                    }
                } else if inline && section == b"watch" {
                    if let Some(handler) = item.field(b"value").and_then(|v| watcher(v, src)) {
                        binding(
                            entities,
                            item,
                            item.field(b"key"),
                            src,
                            Some(VueDeclaration::Watch(handler)),
                        )
                    }
                }
            }
        }
        // The setup result shadows methods regardless of option order. Only
        // expose a method to templates if it survives this merge.
        public.extend(setup);
        for (name, pos) in public {
            let Some(&i) = at.get(&pos) else { continue };
            if matches!(entities[i].kind.as_str(), "function" | "method") {
                match entities[i].vue.as_deref_mut() {
                    None => {
                        entities[i].vue = Some(Box::new(VueDeclaration::TemplateNames(vec![name])))
                    }
                    Some(VueDeclaration::TemplateNames(names)) => names.push(name),
                    Some(VueDeclaration::Method { template }) => *template = true,
                    _ => {}
                }
            }
        }
    }
}

// Retain declaration offsets so returned aliases and shadowing work for
// template refs and template handlers alike.
pub(super) fn setup_members(
    f: Node,
    src: &[u8],
    mut locals: HashMap<String, usize>,
) -> HashMap<String, usize> {
    for arg in super::js_scopes::binding_names(
        src,
        f.field(b"parameters").or_else(|| f.field(b"parameter")),
    ) {
        locals.remove(arg);
    }
    let mut setup = HashMap::new();
    returned(f, src, &mut setup, locals, &mut vec![], true);
    setup
}

fn text(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
}

fn framework_imports(statements: &[Node], src: &[u8], inline: bool) -> (bool, bool) {
    let mut composition = inline;
    let mut vuex = false;
    for stmt in statements {
        match stmt.ty() {
            b"import_statement" => match stmt.field(b"source").map(|n| n.text(src)) {
                Some(b"'vue'" | b"\"vue\"" | b"'pinia'" | b"\"pinia\"") => composition = true,
                Some(b"'vuex'" | b"\"vuex\"") => vuex = true,
                _ => {}
            },
            b"export_statement" => {
                if let Some(obj) = stmt.field(b"value").filter(|v| v.ty() == b"object") {
                    vuex |= obj.children().iter().any(|p| {
                        p.field(b"key")
                            .is_some_and(|k| k.text(src) == b"namespaced")
                            && p.field(b"value").is_some_and(|v| v.ty() == b"true")
                    })
                }
            }
            _ => {}
        }
    }
    (composition, vuex)
}

// Vue mixins and Vuex actions expose members on the component or store.
// Keep their method IDs and receiver bindings under the Vue walk.
pub(super) fn option_group(decl: Node, name: Node, src: &[u8]) -> bool {
    let Some(parent) = decl.parent().and_then(Node::parent) else {
        return false;
    };
    if parent.ty() == b"export_statement"
        && decl.field(b"value").is_some_and(|obj| {
            obj.children().iter().any(|pair| {
                pair.field(b"key")
                    .is_some_and(|k| matches!(k.text(src), b"methods" | b"computed" | b"watch"))
                    && pair.field(b"value").is_some_and(|v| v.ty() == b"object")
            })
        })
    {
        return true;
    }
    if !matches!(name.text(src), b"actions" | b"getters" | b"mutations") {
        return false;
    }
    let root = if parent.ty() == b"export_statement" {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    };
    root.ty() == b"program" && framework_imports(&root.children(), src, false).1
}

// Public names point to declaration offsets, so two factories in one
// module may expose different functions under the same name.
fn stores(
    root: Node,
    src: &[u8],
    inline: bool,
    entities: &mut Vec<Entity>,
    at: &HashMap<usize, usize>,
) {
    // Check actual imports rather than mistaking an unrelated hook or
    // getters object for Vue. Vuex modules can be exported without imports.
    let statements = root.children();
    let (composition, vuex) = framework_imports(&statements, src, inline);
    let composable = |name: Node| {
        composition
            && name.ty() == b"identifier"
            && name
                .text(src)
                .strip_prefix(b"use")
                .and_then(|s| s.first())
                .is_some_and(u8::is_ascii_uppercase)
    };
    let mut arrows = Vec::new();
    let mut owners = HashMap::new();
    let mut factory = |n: Node, def: Node, pinia: bool, arrows: &mut Vec<Node>| {
        let Some(name) = n.field(b"name").filter(|n| n.ty() == b"identifier") else {
            return;
        };
        let start = arrows.len();
        let mut members = HashMap::new();
        if def.ty() == b"object" {
            options(def, src, true, &mut members, arrows)
        } else {
            returned(def, src, &mut members, HashMap::new(), arrows, false)
        }
        for item in &arrows[start..] {
            owners.insert(item.start(), text(name, src));
        }
        if pinia || !members.is_empty() {
            if let Some(&i) = at.get(&n.start()) {
                entities[i].vue = Some(Box::new(VueDeclaration::Factory { pinia, members }))
            }
        }
    };
    for stmt in statements {
        let export = stmt.ty() == b"export_statement";
        let decl = if export {
            if let Some(obj) = stmt.field(b"value").filter(|v| vuex && v.ty() == b"object") {
                options(obj, src, false, &mut HashMap::new(), &mut arrows)
            }
            let Some(d) = stmt.field(b"declaration") else {
                continue;
            };
            d
        } else {
            stmt
        };
        if export
            && decl.ty() == b"function_declaration"
            && decl.field(b"name").is_some_and(composable)
        {
            factory(decl, decl, false, &mut arrows)
        }
        if !matches!(decl.ty(), b"lexical_declaration" | b"variable_declaration") {
            continue;
        }
        for n in decl.children() {
            let (Some(name), Some(val)) = (n.field(b"name"), n.field(b"value")) else {
                continue;
            };
            if vuex && name.text(src) == b"getters" {
                group(val, src, &mut HashMap::new(), &mut arrows)
            }
            if !export {
                continue;
            }
            if val.ty() == b"call_expression"
                && val
                    .field(b"function")
                    .is_some_and(|f| f.text(src) == b"defineStore")
            {
                // Unknown option values still produce a callable factory.
                let definition = val
                    .field(b"arguments")
                    .and_then(|a| {
                        a.children().into_iter().find(|v| {
                            matches!(
                                v.ty(),
                                b"object" | b"arrow_function" | b"function_expression"
                            )
                        })
                    })
                    .unwrap_or(val);
                factory(n, definition, true, &mut arrows)
            } else if val.ty() == b"arrow_function" && composable(name) {
                factory(n, val, false, &mut arrows)
            }
        }
    }
    for item in arrows {
        if !at.contains_key(&item.start()) {
            let i = entities.len();
            binding(
                entities,
                item,
                item.field(b"key").or_else(|| item.field(b"name")),
                src,
                None,
            );
            if let Some(e) = entities.get_mut(i) {
                if item.ty() == b"pair" {
                    e.kind = "method".into();
                }
                let owner = owners.get(&item.start()).map_or("getters", String::as_str);
                e.name = format!("{owner}.{}", e.name)
            }
        }
    }
}

fn options(
    obj: Node,
    src: &[u8],
    pinia: bool,
    members: &mut HashMap<String, usize>,
    arrows: &mut Vec<Node>,
) {
    for pair in obj.children() {
        let (Some(key), Some(val)) = (pair.field(b"key"), pair.field(b"value")) else {
            continue;
        };
        if key.text(src) == b"getters" || pinia && key.text(src) == b"actions" {
            group(val, src, members, arrows)
        }
    }
}
fn group(obj: Node, src: &[u8], members: &mut HashMap<String, usize>, arrows: &mut Vec<Node>) {
    if obj.ty() != b"object" {
        return;
    }
    for item in obj.children() {
        let key = if item.ty() == b"pair" {
            if !item
                .field(b"value")
                .is_some_and(|v| v.ty() == b"arrow_function")
            {
                continue;
            }
            arrows.push(item);
            item.field(b"key")
        } else {
            item.field(b"name")
        };
        if let Some(k) = key.filter(|k| k.ty() == b"property_identifier") {
            members.insert(text(k, src), item.start());
        }
    }
}

// Traverse control flow without entering nested functions or callbacks.
fn branch_returns(node: Node) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"return_statement" => return true,
            b"statement_block" | b"if_statement" | b"else_clause" | b"switch_statement"
            | b"switch_body" | b"switch_case" | b"switch_default" | b"try_statement"
            | b"catch_clause" | b"finally_clause" | b"while_statement" | b"do_statement"
            | b"for_statement" | b"for_in_statement" | b"with_statement" | b"labeled_statement" => {
                stack.extend(n.children())
            }
            _ => {}
        }
    }
    false
}

// Do not expose nested helpers or private declarations omitted from return.
fn returned(
    f: Node,
    src: &[u8],
    members: &mut HashMap<String, usize>,
    mut locals: HashMap<String, usize>,
    arrows: &mut Vec<Node>,
    setup: bool,
) {
    let Some(body) = f.field(b"body") else { return };
    let mut computed = Vec::new();
    let mut remember = |n: Node| {
        if let Some(k) = n.field(b"name").filter(|k| k.ty() == b"identifier") {
            locals.insert(text(k, src), n.start());
            if n.field(b"value")
                .filter(|v| v.ty() == b"call_expression")
                .and_then(|v| v.field(b"function"))
                .is_some_and(|f| f.text(src) == b"computed")
            {
                computed.push(n)
            }
        } else {
            // A pattern shadows module handlers without providing a known callable.
            for name in super::js_scopes::binding_names(src, n.field(b"name")) {
                locals.remove(name);
            }
        }
    };
    let mut obj = Some(body);
    if body.ty() == b"statement_block" {
        obj = None;
        for n in body.children() {
            match n.ty() {
                b"return_statement" => {
                    if obj.is_some() {
                        return;
                    }
                    obj = n.children().into_iter().next();
                    if obj.is_none() {
                        return;
                    }
                }
                b"function_declaration" => remember(n),
                b"lexical_declaration" | b"variable_declaration" => {
                    n.children().into_iter().for_each(&mut remember)
                }
                _ if branch_returns(n) => return,
                _ => {}
            }
        }
        super::js_scopes::remove_reassigned(body, src, &mut locals);
    }
    if let Some(n) = obj.filter(|n| n.ty() == b"parenthesized_expression") {
        obj = n.children().into_iter().next()
    }
    let Some(obj) = obj.filter(|n| n.ty() == b"object") else {
        return;
    };
    object_members(obj, src, members, &locals, arrows, setup);
    arrows.extend(
        computed
            .into_iter()
            .filter(|n| members.values().any(|&offset| offset == n.start())),
    );
}

fn object_members(
    obj: Node,
    src: &[u8],
    members: &mut HashMap<String, usize>,
    locals: &HashMap<String, usize>,
    arrows: &mut Vec<Node>,
    setup: bool,
) {
    // A spread or dynamic property can replace every earlier binding.
    // Explicit keys overwrite only themselves, even for unresolved values.
    for n in obj.children() {
        let key = match n.ty() {
            b"comment" => continue,
            b"method_definition" => n.field(b"name"),
            b"pair" => n.field(b"key"),
            b"shorthand_property_identifier" => Some(n),
            _ => None,
        };
        let Some(k) = key else {
            members.clear();
            continue;
        };
        let k = if k.ty() == b"computed_property_name" {
            k.children().into_iter().next().unwrap_or(k)
        } else {
            k
        };
        let name = text(k, src);
        if name.contains('\\') {
            members.clear();
            continue;
        }
        match k.ty() {
            b"number" => continue,
            b"string" => {
                members.remove(name.trim_matches(['\'', '"']));
                continue;
            }
            b"property_identifier" | b"shorthand_property_identifier" => {
                members.remove(&name);
            }
            _ => {
                members.clear();
                continue;
            }
        }
        match n.ty() {
            b"shorthand_property_identifier" => {
                if let Some(&offset) = locals.get(&name) {
                    members.insert(name, offset);
                } else if setup {
                    // Even a non-callable setup value hides a method of that name.
                    members.insert(name, usize::MAX);
                }
            }
            b"method_definition" => {
                members.insert(name, n.start());
            }
            b"pair" => {
                let Some(v) = n.field(b"value") else { continue };
                if v.ty() == b"arrow_function" {
                    arrows.push(n);
                    members.insert(name, n.start());
                } else if let Some(&offset) = locals.get(&text(v, src)) {
                    members.insert(name, offset);
                } else if setup {
                    members.insert(name, usize::MAX);
                }
            }
            _ => {}
        }
    }
}
