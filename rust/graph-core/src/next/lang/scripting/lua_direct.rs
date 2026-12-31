//! Keep Lua table selectors separate from lexical function names.
use super::*;

// Lua's concatenation operator is not member access. Preserve source offsets
// so a bare call immediately after the operator keeps its measured site.
pub(super) fn mask(block: &str) -> Option<String> {
    block.contains("..").then(|| block.replace("..", "  "))
}

impl Calls<'_> {
    pub(super) fn lua_direct_sites(
        &self,
        block: &str,
        offset: usize,
        name: &str,
        target: &mut Relation,
        tokens: &mut scip::Tokens,
    ) -> bool {
        // The module pass binds explicit imported exports independently.
        // Limit this guard to an unqualified, file-local declaration. A
        // published table member can legitimately name that same function.
        let (Some(candidates), Some(sites)) =
            (self.file.get(name), self.source.module_sites.as_ref())
        else {
            return true;
        };
        let has_selector = || {
            let first = sites.calls.partition_point(|c| c.span.start < offset);
            sites.calls[first..]
                .iter()
                .take_while(|c| c.span.start < offset + block.len())
                .any(|c| {
                    c.name
                        .rsplit_once('.')
                        .is_some_and(|(_, last)| last == name)
                })
        };
        // A table method does not shadow a lexical function of the same
        // name. Refine only the two-way distance tie-breaker when every
        // bare site sees that one declaration and no intervening binding.
        // Keep the original confidence: Lua locals can be reassigned.
        if target.resolution == "name_only"
            && target.relation_scope == "file"
            && candidates.len() == 2
            && candidates
                .iter()
                .any(|s| s.id == target.to_id && s.qualified_name.contains('.'))
        {
            if let (Some(local), Some(bindings)) = (
                candidates.iter().find(|s| {
                    s.qualified_name == name && s.signature.starts_with("local function ")
                }),
                sites.locals.get(name),
            ) {
                let positions = tokens.offsets(name);
                let lexical = |&pos: &usize| {
                    if block[..pos].trim_end().ends_with([':', '.']) {
                        return false;
                    }
                    let mut visible = bindings
                        .iter()
                        .filter(|b| b.scope.contains(&(offset + pos)));
                    visible.next().and_then(|b| b.function) == Some(local.source_start_byte)
                        && visible.next().is_none()
                };
                if local.id != target.from_id
                    && !positions.is_empty()
                    && !has_selector()
                    && positions.iter().all(lexical)
                {
                    target.to_id = local.id.clone();
                    target.reason =
                        "visible Lua local function preferred over same-name table member".into();
                }
            }
            return true;
        }
        let Some(local) = candidates
            .iter()
            .find(|s| s.id == target.to_id && s.signature.starts_with("local function "))
        else {
            return true;
        };
        if sites
            .lua_exports
            .values()
            .any(|&end| end == local.source_end_byte)
        {
            return true;
        }
        // A period at the end of a Lua comment can make the member
        // scanner group the next line's bare call with that comment.
        // Require a parsed selector in this block before rejecting it.
        if tokens.offsets(name).is_empty() {
            return !has_selector();
        }
        // Colon selectors can also be seen by the generic scanner. Keep
        // independent calls of this spelling in the same body.
        tokens.retain_offsets(name, |&pos| {
            !block[..pos].trim_end_matches([' ', '\t']).ends_with(':')
        })
    }
}

#[test]
fn lua_local_functions_are_not_table_selectors() {
    let files = [
        (
            "source.lua",
            "local function charge() return 1 end\nreturn { charge = charge }",
        ),
        (
            "cart.lua",
            r#"local source = require("source")
local function request() return 1 end
local Service = {}
function Service:request() return 2 end
local function lexical()
    request()
end
local function tableonly()
    Service:request()
end
local function parameter(request)
    request()
end
--- Local helper
local function charge() return 2 end
local function member()
    vim.fn.charge()
    service:charge()
end
local function direct()
    return "total"..charge()
end
local function commented()
    if first then -- Apply the fee.
        charge()
    end
end
local function mixed()
    service:charge()
    charge()
end
local function imported()
    return source.charge()
end"#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .iter()
            .map(|(path, code)| crate::model::File {
                path: (*path).into(),
                id: format!("file:{path}"),
                language: "Lua".into(),
                content: code.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && (r.to_id.ends_with(":charge") || r.to_id.ends_with("request")) {
                edges.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let has = |from: &str, path: &str| {
        edges
            .iter()
            .any(|(a, b)| a.ends_with(from) && b.contains(path))
    };
    assert!(has(":lexical", ":function:request"), "{edges:?}");
    assert!(!has(":lexical", "Service.request"), "{edges:?}");
    assert!(has(":tableonly", "Service.request"), "{edges:?}");
    assert!(!has(":tableonly", ":function:request"), "{edges:?}");
    assert!(!has(":parameter", ":function:request"), "{edges:?}");
    assert!(has(":direct", "cart.lua"), "{edges:?}");
    assert!(has(":commented", "cart.lua"), "{edges:?}");
    assert!(has(":mixed", "cart.lua"), "{edges:?}");
    assert!(!has(":member", "cart.lua"), "{edges:?}");
    assert!(!has(":imported", "cart.lua"), "{edges:?}");
    assert!(has(":imported", "source.lua"), "{edges:?}");
}
