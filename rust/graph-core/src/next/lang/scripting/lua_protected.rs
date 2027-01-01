//! Lua's pcall invokes its first argument. Retain only a bare reference
//! to a visible local function, with no competing binding or assignment.
//! This assumes the ordinary standard environment, as for require.
use crate::{
    model::Parsed,
    syntax::{Node, View},
};
use std::collections::{HashMap, HashSet};

fn argument(call: Node, src: &[u8]) -> Option<Node> {
    let prefix = call.field(b"prefix")?;
    if prefix.ty() != b"identifier" || prefix.text_str(src).trim() != "pcall" {
        return None;
    }
    let args = call.field(b"args")?;
    if args.ty() != b"function_arguments" {
        return None;
    }
    // Check the entire prefix and argument spelling. A method, indexing,
    // concatenation or another call can have the same first identifier.
    let first = args.child(b"identifier")?;
    if std::str::from_utf8(src.get(prefix.end()..args.start())?)
        .ok()?
        .trim()
        != "("
    {
        return None;
    }
    let first_text = args.text_str(src).split(',').next()?.trim();
    (first_text == first.text_str(src).trim()).then_some(first)
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if !src.windows(5).any(|s| s == b"pcall") {
        return;
    }
    let Some(sites) = parsed.module_sites.as_ref() else {
        return;
    };
    let symbols: HashMap<_, _> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "function")
        .map(|e| (e.source_end_byte, e.source_start_byte))
        .collect();
    let mut defs = HashMap::new();
    let mut writes = HashSet::new();
    let mut uses = Vec::new();
    let mut stack = vec![(view.root, None)];
    while let Some((n, mut caller)) = stack.pop() {
        match n.ty() {
            b"function_statement" => {
                caller = symbols.get(&n.end()).copied();
                if n.child(b"local").is_some() {
                    if let Some(at) = caller {
                        defs.insert(n.start(), at);
                    }
                } else if let Some(name) = n.field(b"name") {
                    writes.insert(name.text_str(src).trim());
                }
            }
            b"function" => caller = None,
            b"variable_declarator" => {
                writes.insert(n.text_str(src).trim());
            }
            b"function_call" => {
                if let Some((owner, first)) = caller.zip(argument(n, src)) {
                    uses.push((owner, first));
                }
            }
            _ => {}
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, caller)));
    }
    if writes.contains("pcall") || writes.contains("_ENV") {
        return;
    }
    let mut pairs = HashSet::new();
    for (owner, id) in uses {
        let name = id.text_str(src).trim();
        let visible = |name: &str| {
            sites
                .locals
                .get(name)
                .into_iter()
                .flatten()
                .filter(|b| b.scope.contains(&id.start()))
        };
        if writes.contains(name)
            || visible("pcall").next().is_some()
            || visible("_ENV").next().is_some()
        {
            continue;
        }
        let mut bindings = visible(name);
        let Some(target) = bindings
            .next()
            .and_then(|b| b.function)
            .and_then(|s| defs.get(&s))
            .copied()
        else {
            continue;
        };
        if bindings.next().is_none() && target < owner && pairs.insert((owner, target)) {
            parsed
                .component_calls
                .push((owner, target, id.start_line()));
        }
    }
}

#[test]
fn lua_protected_calls_need_an_unshadowed_local_function() {
    let src = b"local function charge(x) return x end
local function run(x) return pcall(charge, x) end
local function shadow(charge) pcall(charge, 3) end
local function hidden(pcall) pcall(charge, 3) end
local function member() pcall(charge.method) end
local function lookup() pcall(charge[1]) end
local function nested() pcall(charge()) end
local function custom() wrapper.pcall(charge) end
";
    let parsed = crate::syntax::parse("probe.lua", "Lua", src);
    let lines: Vec<_> = parsed.component_calls.iter().map(|c| c.2).collect();
    assert_eq!(lines, [2]);
    for extra in ["charge = other", "pcall = noinvoke"] {
        let src = [src.as_slice(), extra.as_bytes()].concat();
        assert!(crate::syntax::parse("probe.lua", "Lua", &src)
            .component_calls
            .is_empty());
    }
}
