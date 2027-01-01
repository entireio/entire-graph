//! Lua calls on a parenthesized global or a fresh local holding that global.
//! Do not propagate assignments or cross statements that could replace it.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

#[path = "lua_protected.rs"]
mod protected;

fn alias(statement: Node, src: &[u8]) -> Option<(&[u8], Node)> {
    let nodes = statement.children();
    let [local, decl, value] = nodes.as_slice() else {
        return None;
    };
    if local.ty() != b"local" || decl.ty() != b"variable_declarator" || value.ty() != b"identifier"
    {
        return None;
    }
    Some((decl.text(src), *value))
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error()
        || view.path.ends_with(".luau")
        || !src.windows(2).any(|s| s == b")(" || s == b"lo")
    {
        return;
    }
    if crate::next::use_family("Lua") {
        protected::collect(view, parsed);
    }
    let Some(sites) = parsed.module_sites.as_ref() else {
        return;
    };
    let forms = view.root.children();
    if forms.iter().any(|n| {
        !matches!(
            n.ty(),
            b"function_statement" | b"function_call" | b"comment"
        )
    }) {
        return;
    }
    let declarations: Vec<_> = forms
        .into_iter()
        .filter(|n| {
            n.ty() == b"function_statement"
                && n.field(b"name")
                    .is_some_and(|name| name.ty() == b"function_name" && name.children().len() == 1)
        })
        .collect();
    let mut targets = Targets::new(&parsed.entities, &declarations);
    for caller in declarations {
        let Some(body) = caller.child(b"function_body") else {
            continue;
        };
        let mut fresh = None;
        for stmt in body.children() {
            if stmt.ty() == b"comment" {
                continue;
            }
            let previous = fresh.take();
            if stmt.ty() == b"variable_declaration" && stmt.child(b"local").is_some() {
                fresh = alias(stmt, src);
                continue;
            }
            if stmt.ty() != b"function_call" {
                break;
            }
            let prefix = stmt.children();
            let target = match prefix.as_slice() {
                [open, id, close, args, ..]
                    if open.ty() == b"left_paren"
                        && id.ty() == b"identifier"
                        && close.ty() == b"right_paren"
                        && args.ty() == b"function_call_paren" =>
                {
                    *id
                }
                [id, args, ..]
                    if id.ty() == b"identifier" && args.ty() == b"function_call_paren" =>
                {
                    let Some((_, value)) = previous.filter(|(name, _)| *name == id.text(src))
                    else {
                        continue;
                    };
                    value
                }
                _ => continue,
            };
            let shadowed = |name: &str| {
                sites
                    .locals
                    .get(name)
                    .is_some_and(|defs| defs.iter().any(|d| d.scope.contains(&target.start())))
            };
            if shadowed("_ENV") || shadowed(target.text_str(src)) {
                continue;
            }
            if let Some(at) = targets
                .get(target.text(src))
                .filter(|&at| at < caller.start())
            {
                targets.record(&mut parsed.component_calls, caller, at, stmt);
            }
        }
    }
}

#[test]
fn lua_fresh_alias_stops_at_writes_and_shadowing() {
    let src = b"function total() return 1 end
function run()
    local f = total
    f()
end
function invoke()
    (total)()
end
function changed()
    local f = total
    f = other
    f()
end
function shadow(total)
    (total)()
end";
    let parsed = crate::syntax::parse("cart.lua", "Lua", src);
    let lines: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(lines, [4, 7]);
}
