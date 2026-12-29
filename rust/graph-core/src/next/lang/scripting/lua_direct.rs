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
        target: &Relation,
        tokens: &mut scip::Tokens,
    ) -> bool {
        // The module pass binds explicit imported exports independently.
        // Limit this guard to an unqualified, file-local declaration. A
        // published table member can legitimately name that same function.
        let Some(local) = self
            .file
            .get(name)
            .into_iter()
            .flatten()
            .find(|s| s.id == target.to_id && s.signature.starts_with("local function "))
        else {
            return true;
        };
        if self.source.module_sites.as_ref().is_some_and(|sites| {
            sites
                .lua_exports
                .values()
                .any(|&end| end == local.source_end_byte)
        }) {
            return true;
        }
        // A period at the end of a Lua comment can make the member
        // scanner group the next line's bare call with that comment.
        // Require a parsed selector in this block before rejecting it.
        if tokens.offsets(name).is_empty() {
            return !self.source.module_sites.as_ref().is_some_and(|sites| {
                let first = sites.calls.partition_point(|c| c.span.start < offset);
                sites.calls[first..]
                    .iter()
                    .take_while(|c| c.span.start < offset + block.len())
                    .any(|c| {
                        c.name
                            .rsplit_once('.')
                            .is_some_and(|(_, last)| last == name)
                    })
            });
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
            if r.kind == "CALLS" && r.to_id.ends_with(":charge") {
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
    assert!(has(":direct", "cart.lua"), "{edges:?}");
    assert!(has(":commented", "cart.lua"), "{edges:?}");
    assert!(has(":mixed", "cart.lua"), "{edges:?}");
    assert!(!has(":member", "cart.lua"), "{edges:?}");
    assert!(!has(":imported", "cart.lua"), "{edges:?}");
    assert!(has(":imported", "source.lua"), "{edges:?}");
}
