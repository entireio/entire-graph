use super::*;
use Kind::*;

// The pinned Lua grammar folds the whitespace before a function into its
// first token. In a projected Luau file that span can hold erased syntax
// (a type alias, an annotation), so the head starts where the keyword token
// ends, less the keyword itself. Lua also attaches Emmy documentation and
// subsequent comments to the statement, before this keyword.
fn lua_head_start(n: Node) -> usize {
    let Some(first) = n.all_children().into_iter().find(|c| {
        n.ty() != b"function_statement" || !matches!(c.ty(), b"emmy_documentation" | b"comment")
    }) else {
        return n.start();
    };
    let keyword = match first.ty() {
        b"local" => 5,
        b"function_start" => 8,
        _ => return n.start(),
    };
    first
        .end()
        .checked_sub(keyword)
        .filter(|&start| start >= n.start())
        .unwrap_or(n.start())
}

fn lua(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"function_statement" => {
            // An unsupported Emmy annotation can produce an error in the
            // documentation alone. Do not recover declarations with errors
            // in the function itself, e.g. a missing end spanning siblings.
            if n.has_error()
                && n.field(b"documentation").is_some()
                && n.all_children()
                    .iter()
                    .any(|c| c.ty() != b"emmy_documentation" && c.has_error())
            {
                return None;
            }
            let line = trim(&src[lua_head_start(n)..n.end()]);
            let head = trim(line.strip_prefix(b"local").unwrap_or(line));
            let name = trim(head.strip_prefix(b"function")?)
                .split(|&b| b == b'(')
                .next()?;
            return Some((Function, trim(name)));
        }
        _ => declaration(n, src, _local),
    }
}

fn qualify(n: Node, src: &[u8], name: &[u8]) -> Vec<u8> {
    if n.ty() != b"function_statement" {
        return Vec::new();
    }
    // Both "A.B" and "A:B" publish the qualified name "A.B".
    // A projected Luau head keeps `<T>` in the file's text
    // before "(", which no Lua name contains. Only then, and only
    // in an intact node, the name is the identifier node instead.
    match n.child(b"function_name") {
        Some(qualified) => qualified
            .children()
            .into_iter()
            .filter(|child| child.ty() == b"identifier")
            .map(|child| trim(child.text(src)))
            .collect::<Vec<_>>()
            .join(&b'.'),
        None => n
            .child(b"identifier")
            .filter(|_| name.contains(&b'<') && !n.has_error())
            .map(|id| trim(id.text(src)).to_vec())
            .unwrap_or_default(),
    }
}

fn lua_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    if row.kind == Kind::Module {
        // Keep table contents out of the signature, including data fields.
        e.signature = format!("local {}", e.name);
        let head = lua_head_start(n);
        e.start_line += src[n.start()..head].iter().filter(|&&c| c == b'\n').count();
        e.source_start_byte = head;
        let block = String::from_utf8_lossy(&src[head..n.end()]);
        e.body_hash = hash(&normalize(&block));
        e.fingerprint = fingerprint(&e, &block);
        e.declaration_line = e.start_line;
        return e;
    }
    if n.ty() == b"function_statement" {
        // The Lua grammar includes preceding whitespace in the node.
        // Keep the published span, but do not consume a sibling on the
        // previous line when assigning calls to their enclosing function.
        let head = lua_head_start(n);
        let prefix = &src[n.start()..head];
        // A documented Lua function or a projected Luau function can have
        // more than whitespace in the span. Start at its own keyword.
        if !prefix.iter().all(u8::is_ascii_whitespace) {
            let block = String::from_utf8_lossy(&src[head..n.end()]);
            e.start_line += prefix.iter().filter(|&&b| b == b'\n').count();
            e.source_start_byte = head;
            e.signature = normalize(&String::from_utf8_lossy(
                &src[head..n.header_end(src).max(head)],
            ))
            .trim_end_matches(['{', ':', ';', ' ', '\t', '\r', '\n'])
            .trim()
            .to_owned();
            e.body_hash = hash(&normalize(&block));
            e.fingerprint = fingerprint(&e, &block);
            e.declaration_line = e.start_line;
            return e;
        }
        e.declaration_line = e.start_line + prefix.iter().filter(|&&b| b == b'\n').count();
        return e;
    }
    e
}

pub(in crate::syntax) const LUA: Rules = Rules {
    declare: lua,
    metadata: lua_metadata,
    qualified: true,
    qualify: Some(qualify),
    ..Rules::DEFAULT
};

#[test]
fn lua_documentation_is_not_part_of_the_declaration_head() {
    let src = b"--- Return the argument.
---@param x string
local function calculate(x)
    return x
end
--- Run the computation.
-- Additional text
local function run()
    return calculate(1)
end
----------------------------------------
function finish()
    run()
end";
    let parsed = crate::syntax::parse("cart.lua", "Lua", src);
    let funcs: Vec<_> = parsed
        .entities
        .iter()
        .map(|e| {
            (
                e.name.as_str(),
                e.start_line,
                e.declaration_line,
                e.signature.as_str(),
            )
        })
        .collect();
    assert_eq!(
        funcs,
        [
            ("calculate", 3, 3, "local function calculate(x)"),
            ("run", 8, 8, "local function run()"),
            ("finish", 12, 12, "function finish()"),
        ]
    );

    let broken = crate::syntax::parse(
        "cart.lua",
        "Lua",
        b"--- Incomplete
local function broken()
    if missing then
        return 4
    end
local function later() end",
    );
    assert!(broken.entities.iter().all(|e| e.name != "broken"));
}
