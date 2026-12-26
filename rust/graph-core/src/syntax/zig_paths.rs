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

/// Where a `const` declaration is.
#[derive(Debug)]
pub(crate) struct Constant {
    /// The declaration's first byte.
    pub(crate) at: usize,
    /// The block, container or file that declares it.
    pub(crate) scope: Range<usize>,
    /// Whether that scope is a block, where a declaration is visible only
    /// after it, rather than a container or the file, where every
    /// declaration is visible throughout.
    pub(crate) ordered: bool,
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
    pub(crate) constants: HashMap<String, Vec<Constant>>,
    /// The block, container or file holding each `usingnamespace`, with the
    /// path its operand spells (`None` for any other expression).
    pub(crate) usings: Vec<(Range<usize>, Option<Path>)>,
    /// The bytes of the name of every function declaration.
    pub(crate) functions: Vec<Range<usize>>,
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

    /// The `const` declaration of `name` that starts in `span`, the bytes
    /// of its symbol.
    pub(crate) fn constant(&self, name: &str, span: Range<usize>) -> Option<&Constant> {
        self.constants
            .get(name)?
            .iter()
            .find(|c| span.contains(&c.at))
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
    let (members, n) = chain(n, src)?;
    Ok(Path {
        root: root(n, src)?,
        members,
        at: n.start(),
    })
}

/// The member names of a field access chain, in order, and the expression
/// at its root. `Err(true)` for a chain of more than `LIMIT` members,
/// `Err(false)` for a member that is not a name.
fn chain(n: Node, src: &[u8]) -> Result<(Vec<String>, Node), bool> {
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
    Ok((members, n))
}

/// Where a path whose root expression is `n` starts.
fn root(n: Node, src: &[u8]) -> Result<Root, bool> {
    Ok(match n.ty() {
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
    })
}

/// The type a prefix type operator applies to, with the error set of an
/// error union, which is a type of its own. The syntax tree puts every such
/// operator (`?`, `!`, `E!`, any pointer, slice or array, and their
/// `const`, `volatile`, `allowzero`, `align` and `addrspace` qualifiers)
/// above the operand that directly follows it, so `?A.Inner` reads as the
/// member `Inner` of `?A`; the operand is its last child. `None` for any
/// other node.
fn wrapped(n: Node) -> Option<(Node, Option<Node>)> {
    match n.ty() {
        b"nullable_type" | b"pointer_type" | b"slice_type" | b"array_type" | b"anyframe_type" => {
            Some((*n.all_children().last()?, None))
        }
        b"error_union_type" => Some((n.field(b"ok")?, n.field(b"error"))),
        _ => None,
    }
}

/// The outermost paths in a type expression, such as `std.mem.Allocator`
/// and `Inner` in `?*const std.ArrayList(Inner)`. A chain of more than
/// `LIMIT` members names no type, nor does anything inside it. The prefix
/// type operators at the root of a chain apply to the whole path:
/// `?*const A.Inner` names `A.Inner`. A member of a chain whose root is any
/// other expression, such as `Slice` in `std.ArrayList(Inner).Slice`, names
/// nothing on its own; the root's own paths still count. The names an error
/// set lists are not types.
fn type_paths(n: Node, src: &[u8], returned: bool, out: &mut Vec<TypeUse>) {
    let mut stack = vec![(n, 0u32)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        match n.ty() {
            b"identifier" | b"builtin_function" => match spell(n, src) {
                Ok(path) => {
                    out.push(TypeUse { path, returned });
                    continue;
                }
                Err(true) => continue,
                Err(false) => {}
            },
            b"field_expression" => {
                let Ok((members, mut base)) = chain(n, src) else {
                    continue;
                };
                // Peel the operators off the root, at most `LIMIT` of them.
                let mut peeled = 0;
                while let Some((operand, error)) = wrapped(base) {
                    peeled += 1;
                    if peeled > LIMIT {
                        break;
                    }
                    stack.extend(error.map(|e| (e, depth + 1)));
                    base = operand;
                }
                match root(base, src) {
                    Ok(root) if peeled <= LIMIT => out.push(TypeUse {
                        path: Path {
                            root,
                            members,
                            at: base.start(),
                        },
                        returned,
                    }),
                    // Not a path: only the root expression's own paths count.
                    _ => stack.push((base, depth + 1)),
                }
                continue;
            }
            // `error{A, B}` lists error names, not types.
            b"error_set_declaration" => continue,
            _ => {}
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
    // The spans of the blocks, the scopes whose declarations are ordered.
    let mut blocks = std::collections::HashSet::new();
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
                        .push(Constant {
                            at: n.start(),
                            scope: scope.clone(),
                            ordered: blocks.contains(&(scope.start, scope.end)),
                        });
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
            b"using_namespace_declaration" => {
                // The operand follows the keyword.
                let operand = n
                    .all_children()
                    .into_iter()
                    .skip_while(|c| c.ty() != b"usingnamespace")
                    .nth(1)
                    .and_then(|o| path(o, src));
                facts.usings.push((scope.clone(), operand));
            }
            b"function_declaration" => {
                if let Some(name) = n.field(b"name") {
                    facts.functions.push(name.start()..name.end());
                }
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
            if n.ty() == b"block" {
                blocks.insert((n.start(), n.end()));
            }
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
        let usings: Vec<_> = facts
            .usings
            .iter()
            .map(|(scope, operand)| (scope.clone(), operand.as_ref().map(|p| p.root.clone())))
            .collect();
        assert_eq!(
            usings,
            [(body..src.len() - 2, Some(Root::Import("more.zig".into())))]
        );
    }

    // The syntax tree reads `?A.Inner` as the member `Inner` of `?A`. The
    // prefix type operators at the root of a path apply to the whole path,
    // and the error set of an error union is a type of its own. A member of
    // a chain whose root is not a path names nothing on its own.
    #[test]
    fn prefix_type_operators_apply_to_the_whole_path() {
        let path = |root: &str| (name(root), vec!["Inner".to_owned()]);
        for (ty, want) in [
            ("?A.Inner", vec![path("A")]),
            ("!A.Inner", vec![path("A")]),
            ("E!A.Inner", vec![path("A"), (name("E"), vec![])]),
            ("*A.Inner", vec![path("A")]),
            ("*const A.Inner", vec![path("A")]),
            ("*align(4) volatile allowzero A.Inner", vec![path("A")]),
            ("*addrspace(.generic) A.Inner", vec![path("A")]),
            ("[*]A.Inner", vec![path("A")]),
            ("[*:0]const A.Inner", vec![path("A")]),
            ("[*c]A.Inner", vec![path("A")]),
            ("[]A.Inner", vec![path("A")]),
            ("[:0]align(8) const A.Inner", vec![path("A")]),
            ("[4]A.Inner", vec![path("A")]),
            ("?*A.Inner", vec![path("A")]),
            ("?[]const A.Inner", vec![path("A")]),
            ("anyerror!?*A.Inner", vec![path("A")]),
            ("error{X}!A.Inner", vec![path("A")]),
            ("anyframe->A.Inner", vec![path("A")]),
            ("?(A.Inner)", vec![path("A")]),
            (
                "?A.Inner.Deep",
                vec![(name("A"), vec!["Inner".into(), "Deep".into()])],
            ),
            (
                "?@import(\"a.zig\").Inner",
                vec![(Root::Import("a.zig".into()), vec!["Inner".into()])],
            ),
            (
                "std.ArrayList(Inner).Slice",
                vec![
                    (name("std"), vec!["ArrayList".into()]),
                    (name("Inner"), vec![]),
                ],
            ),
            (
                "?*const std.ArrayList(Inner).Slice",
                vec![
                    (name("std"), vec!["ArrayList".into()]),
                    (name("Inner"), vec![]),
                ],
            ),
        ] {
            for src in [
                format!("fn f() {ty} {{}}\n"),
                format!("fn f(x: {ty}) void {{ _ = x; }}\n"),
            ] {
                let facts = read(src.as_bytes()).unwrap();
                let [(_, uses)] = facts.signatures.as_slice() else {
                    panic!("{src}")
                };
                let uses: Vec<_> = uses
                    .iter()
                    .map(|u| (u.path.root.clone(), u.path.members.clone()))
                    .collect();
                assert_eq!(uses, want, "{src}");
            }
        }
    }

    // A local constant is visible only after its declaration in its block;
    // a declaration in a container or at file level is visible throughout.
    #[test]
    fn declarations_in_a_block_are_ordered() {
        let src = "const A = struct { const B = struct {}; };\nfn f() void { const C = struct {}; _ = C; }\n";
        let facts = read(src.as_bytes()).unwrap();
        let ordered = |n: &str| {
            facts.constants[n]
                .iter()
                .map(|c| c.ordered)
                .collect::<Vec<_>>()
        };
        assert_eq!(ordered("A"), [false]);
        assert_eq!(ordered("B"), [false]);
        assert_eq!(ordered("C"), [true]);
        // The names of the declared functions.
        let names: Vec<_> = facts.functions.iter().map(|r| &src[r.clone()]).collect();
        assert_eq!(names, ["f"]);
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
