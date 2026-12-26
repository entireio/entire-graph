//! Zig name paths read from the syntax tree. A call through a field access
//! (`std.mem.eql(...)`, `A.Inner.init()`) with the path of names it goes
//! through, the `const` declarations that name a path (`const mem =
//! std.mem;`, `const util = @import("util.zig");`, `const Self = @This();`)
//! with the scope that declares them, the types a function's parameters and
//! return type name, and the span of every test declaration. Call and
//! signature resolution read these to bind a path only to what it names.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

/// Where a path starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Root {
    /// A name, looked up in the scope of the use.
    Name(String),
    /// `@import("...")`, with the string it imports.
    Import(String),
    /// `@This()`: the innermost container enclosing it.
    This,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Path {
    pub(crate) root: Root,
    /// The names after the root, in order.
    pub(crate) members: Vec<String>,
    /// The byte offset of the path's first byte.
    pub(crate) at: usize,
}

/// A `const` declaration whose value is a path.
#[derive(Debug)]
pub(crate) struct Alias {
    pub(crate) name: String,
    /// The bytes of the block, container or file that declares it.
    pub(crate) scope: Range<usize>,
    pub(crate) value: Path,
}

/// A type a function's signature names, as a path.
#[derive(Debug)]
pub(crate) struct TypeUse {
    pub(crate) path: Path,
    /// Whether it is in the return type rather than a parameter type.
    pub(crate) returned: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// Calls through a field access, keyed by the byte offset of the called
    /// member's name. The path ends with that name. `None` when the object
    /// is not a path of names, as in `foo().init()` or `items[0].init()`.
    pub(crate) calls: HashMap<usize, Option<Path>>,
    pub(crate) aliases: Vec<Alias>,
    /// The scope (block, container or file) of every `const` declaration,
    /// by name, with the declaration's first byte.
    pub(crate) constants: HashMap<String, Vec<(usize, Range<usize>)>>,
    /// The block, container or file holding each `usingnamespace`.
    pub(crate) usings: Vec<Range<usize>>,
    /// Every test declaration, also those inside a container.
    pub(crate) tests: Vec<Range<usize>>,
    /// The types each function declaration's signature names, by the bytes
    /// of the declaration, in source order.
    pub(crate) signatures: Vec<(Range<usize>, Vec<TypeUse>)>,
}

impl Facts {
    /// The innermost alias named `name` whose scope encloses `at`.
    pub(crate) fn alias(&self, name: &str, at: usize) -> Option<&Alias> {
        self.aliases
            .iter()
            .filter(|a| a.name == name && a.scope.contains(&at))
            .min_by_key(|a| a.scope.len())
    }

    /// The scope of the `const` declaration of `name` that starts in
    /// `span`, the bytes of its symbol.
    pub(crate) fn scope(&self, name: &str, span: Range<usize>) -> Option<&Range<usize>> {
        self.constants
            .get(name)?
            .iter()
            .find(|(at, _)| span.contains(at))
            .map(|(_, scope)| scope)
    }

    /// The types named by the signature of the function declared at
    /// `span`, the bytes of its symbol.
    pub(crate) fn signature(&self, span: Range<usize>) -> Option<&[TypeUse]> {
        self.signatures
            .iter()
            .find(|(decl, _)| span.contains(&decl.start) && decl.end <= span.end)
            .map(|(_, uses)| uses.as_slice())
    }
}

fn text(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
}

/// The path a name, field access or `@import`/`@This` expression spells.
fn path(n: Node, src: &[u8]) -> Option<Path> {
    spell(n, src).ok()
}

/// Like `path`, with `Err(true)` for a chain of more than `LIMIT` members,
/// which spells no path, and `Err(false)` for any other expression.
fn spell(n: Node, src: &[u8]) -> Result<Path, bool> {
    // Walk from the outermost member down to the root, without recursion.
    let mut members = vec![];
    let mut n = n;
    while n.ty() == b"field_expression" {
        if members.len() >= LIMIT as usize {
            return Err(true);
        }
        let member = n.field(b"member").ok_or(false)?;
        if member.ty() != b"identifier" {
            return Err(false);
        }
        members.push(text(member, src));
        n = n.field(b"object").ok_or(false)?;
    }
    members.reverse();
    let root = match n.ty() {
        b"identifier" => Root::Name(text(n, src)),
        b"builtin_function" => {
            let kids = n.children();
            let name = kids
                .iter()
                .find(|c| c.ty() == b"builtin_identifier")
                .ok_or(false)?;
            let args: Vec<_> = kids
                .iter()
                .find(|c| c.ty() == b"arguments")
                .map(|a| a.children())
                .unwrap_or_default();
            match (name.text(src), args.as_slice()) {
                (b"@This", []) => Root::This,
                (b"@import", [arg]) if arg.ty() == b"string" => Root::Import(
                    arg.children()
                        .into_iter()
                        .find(|c| c.ty() == b"string_content")
                        .map(|c| text(c, src))
                        .unwrap_or_default(),
                ),
                _ => return Err(false),
            }
        }
        _ => return Err(false),
    };
    Ok(Path {
        root,
        members,
        at: n.start(),
    })
}

/// The outermost paths in a type expression, such as `std.mem.Allocator`
/// and `Inner` in `?*const std.ArrayList(Inner)`. A chain of more than
/// `LIMIT` members names no type, nor does anything inside it.
fn type_paths(n: Node, src: &[u8], returned: bool, out: &mut Vec<TypeUse>) {
    let mut stack = vec![(n, 0u32)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        if matches!(
            n.ty(),
            b"identifier" | b"field_expression" | b"builtin_function"
        ) {
            match spell(n, src) {
                Ok(path) => {
                    out.push(TypeUse { path, returned });
                    continue;
                }
                Err(true) => continue,
                Err(false) => {}
            }
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
}

/// `None` when the file cannot be parsed.
pub(crate) fn read(src: &[u8]) -> Option<Facts> {
    let mut parser = Parser::new(unsafe { tree_sitter_zig() });
    let tree = parser.parse(src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    let mut stack = vec![(root, 0..src.len(), 0u32)];
    while let Some((n, scope, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        match n.ty() {
            b"call_expression" => {
                if let Some(callee) = n
                    .field(b"function")
                    .filter(|f| f.ty() == b"field_expression")
                {
                    if let Some(member) = callee.field(b"member") {
                        facts.calls.insert(member.start(), path(callee, src));
                    }
                }
            }
            b"variable_declaration" => {
                let kids = n.all_children();
                let constant = kids.iter().any(|c| c.ty() == b"const");
                let name = kids.iter().find(|c| c.ty() == b"identifier");
                // The value follows `=`.
                let value = kids
                    .iter()
                    .skip_while(|c| c.ty() != b"=")
                    .nth(1)
                    .and_then(|v| path(*v, src));
                if let (true, Some(name)) = (constant, name) {
                    facts
                        .constants
                        .entry(text(*name, src))
                        .or_default()
                        .push((n.start(), scope.clone()));
                    if let Some(value) = value {
                        facts.aliases.push(Alias {
                            name: text(*name, src),
                            scope: scope.clone(),
                            value,
                        });
                    }
                }
            }
            b"test_declaration" => facts.tests.push(n.start()..n.end()),
            b"using_namespace_declaration" => facts.usings.push(scope.clone()),
            b"function_declaration" => {
                let mut uses = vec![];
                if let Some(params) = n.children().into_iter().find(|c| c.ty() == b"parameters") {
                    for p in params.children() {
                        if let Some(ty) = p.field(b"type") {
                            type_paths(ty, src, false, &mut uses);
                        }
                    }
                }
                if let Some(ty) = n.field(b"type") {
                    type_paths(ty, src, true, &mut uses);
                }
                facts.signatures.push((n.start()..n.end(), uses));
            }
            _ => {}
        }
        // A block or container is the scope of the declarations it holds.
        let inner = if matches!(
            n.ty(),
            b"block"
                | b"struct_declaration"
                | b"enum_declaration"
                | b"union_declaration"
                | b"opaque_declaration"
        ) {
            n.start()..n.end()
        } else {
            scope
        };
        for c in n.children().into_iter().rev() {
            stack.push((c, inner.clone(), depth + 1));
        }
    }
    facts
        .signatures
        .sort_unstable_by_key(|(span, _)| span.start);
    Some(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> Root {
        Root::Name(s.into())
    }

    #[test]
    fn calls_aliases_signatures_and_tests() {
        let src = r#"const std = @import("std");
const mem = std.mem;
const Self = @This();
var counter = std.mem;
pub fn run(a: std.mem.Allocator, b: ?*Inner) A.Inner {
    const local = A.Inner;
    _ = std.mem.eql(u8, "é", "b");
    _ = @import("std").debug.print("", .{});
    _ = foo().Inner.init();
    _ = items[0].Inner.init();
    try self.list.append(x);
    return local.init();
}
const A = struct {
    test "t" { const T = struct {}; _ = T; }
    pub usingnamespace @import("more.zig");
};
"#;
        let facts = read(src.as_bytes()).unwrap();
        let call = |member: &str| {
            let at = src.find(&format!(".{member}(")).unwrap() + 1;
            facts.calls.get(&at).unwrap().clone()
        };
        let members = |p: Option<Path>| p.map(|p| (p.root, p.members));
        assert_eq!(
            members(call("eql")),
            Some((name("std"), vec!["mem".into(), "eql".into()]))
        );
        assert_eq!(
            members(call("print")),
            Some((
                Root::Import("std".into()),
                vec!["debug".into(), "print".into()]
            ))
        );
        assert_eq!(call("init"), None);
        assert_eq!(
            members(call("append")),
            Some((name("self"), vec!["list".into(), "append".into()]))
        );
        // `var` declares a value, not an alias.
        let aliases: Vec<_> = facts
            .aliases
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.value.root.clone(),
                    a.value.members.clone(),
                )
            })
            .collect();
        assert_eq!(
            aliases,
            [
                ("std", Root::Import("std".into()), vec![]),
                ("mem", name("std"), vec!["mem".into()]),
                ("Self", Root::This, vec![]),
                ("local", name("A"), vec!["Inner".into()]),
            ]
        );
        // `local` is visible only in the body that declares it.
        let body = src.find("const local").unwrap();
        assert!(facts.alias("local", body + 40).is_some());
        assert!(facts.alias("local", 3).is_none());
        let [(span, uses)] = facts.signatures.as_slice() else {
            panic!("{:?}", facts.signatures)
        };
        assert_eq!(span.start, src.find("pub fn run").unwrap());
        let uses: Vec<_> = uses
            .iter()
            .map(|u| (u.path.root.clone(), u.path.members.clone(), u.returned))
            .collect();
        assert_eq!(
            uses,
            [
                (name("std"), vec!["mem".into(), "Allocator".into()], false),
                (name("Inner"), vec![], false),
                (name("A"), vec!["Inner".into()], true),
            ]
        );
        let test = src.find("test \"t\"").unwrap();
        let close = src.find("; }\n").unwrap() + 3;
        assert_eq!(facts.tests, [test..close]);
        // A's body holds the `usingnamespace`.
        let body = src.find("struct {\n    test").unwrap();
        assert_eq!(facts.usings, [body..src.len() - 2]);
    }

    #[test]
    fn a_chain_past_the_walk_limit_spells_no_path() {
        // One chain to a source, so each parse stays well inside its time
        // budget.
        let limit = LIMIT as usize;
        for (members, spelled) in [(limit, true), (limit + 1, false), (100_000, false)] {
            let chain = format!("a{}", ".b".repeat(members));
            let read = |src: String| read(src.as_bytes()).unwrap();
            let facts = read(format!("const c = {chain};\n"));
            let alias = facts.aliases.iter().find(|a| a.name == "c");
            assert_eq!(alias.is_some(), spelled, "{members}");
            if let Some(alias) = alias {
                assert_eq!(alias.value.members.len(), members);
            }
            let facts = read(format!("fn f() void {{ _ = {chain}(); }}\n"));
            let call = facts.calls.values().next().unwrap();
            assert_eq!(call.is_some(), spelled, "{members}");
            let facts = read(format!("fn f(x: {chain}) void {{ _ = x; }}\n"));
            let [(_, uses)] = facts.signatures.as_slice() else {
                panic!("{members}")
            };
            assert_eq!(uses.len(), usize::from(spelled), "{members}");
        }
    }
}
