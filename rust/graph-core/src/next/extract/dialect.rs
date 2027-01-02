//! Rattle has a Rust-compatible declaration tree with extra nodes. Unlike
//! the other dialects, it starts with its own grammar and projects only the
//! relation view, in rattle::project, which also emits specification edges.
//!
//! Dialects the bundled grammars reject. ArkTS (`.ets`) extends TypeScript
//! and Luau extends Lua. Each dialect's own grammar is used only to locate
//! its syntax: a position-preserving projection rewrites that syntax into
//! the base language, so declarations and relations still come from the
//! TypeScript and Lua walks and every offset is an offset in the file.
//!
//! Luau and ArkTS projections require a failed base parse and a successful
//! dialect parse. CUDA and Metal have no separate grammar here. Their
//! extension selects a byte-aligned projection before C++ parsing and scans,
//! even for constructs the C++ grammar accepts with a different meaning.
use super::*;
use std::borrow::Cow;
use std::ops::Range;

#[path = "../lang/c_family/kernels.rs"]
pub(crate) mod kernels;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dialect {
    ArkTs,
    Luau,
    Rattle,
}

enum Fill {
    Blank,
    Bytes(&'static [u8]),
}

type Edits = Vec<(Range<usize>, Fill)>;

impl Dialect {
    pub(super) fn of(lang: Language, path: &str) -> Option<Self> {
        #[cfg(test)]
        if WITHOUT_DIALECTS.get() {
            return None;
        }
        match lang {
            Language::Rust if rattle::stem(path).is_some() => Some(Self::Rattle),
            // Luau files keep the .lua extension as often as .luau.
            Language::Lua => Some(Self::Luau),
            Language::TypeScript
                if path
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ets")) =>
            {
                Some(Self::ArkTs)
            }
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ArkTs => "ArkTS",
            Self::Luau => "Luau",
            Self::Rattle => "Rattle",
        }
    }

    pub(super) fn base(self) -> &'static str {
        match self {
            Self::ArkTs => "TypeScript",
            Self::Luau => "Lua",
            Self::Rattle => "Rust",
        }
    }

    fn grammar(self) -> *const c_void {
        // SAFETY: LANGUAGE wraps the statically linked grammar entry point.
        unsafe {
            match self {
                Self::ArkTs => tree_sitter_arkts::LANGUAGE.into_raw()().cast(),
                Self::Rattle => tree_sitter_rattle(),
                Self::Luau => tree_sitter_luau::LANGUAGE.into_raw()().cast(),
            }
        }
    }

    /// Rewrite the dialect's syntax in `out`, a position-preserving view of
    /// `src`. None when the dialect grammar rejects `src` as well, leaving
    /// `out` untouched; otherwise whether anything was rewritten.
    pub(crate) fn project(self, src: &[u8], out: &mut [u8]) -> Option<bool> {
        debug_assert_eq!(src.len(), out.len());
        #[cfg(test)]
        DIALECT_PARSES.lock().unwrap().push(src.to_vec());

        let tree = Parser::new(self.grammar()).parse(src)?;
        let root = unsafe { ts_tree_root_node(tree.0) };
        if root.has_error() {
            return None;
        }
        let mut edits = Edits::new();
        match self {
            Self::ArkTs => arkts(root, src, &mut edits),
            Self::Luau => luau(root, src, &mut edits),
            Self::Rattle => return None, // Already using the extended grammar.
        }
        for (range, fill) in &edits {
            let span = &mut out[range.clone()];
            match fill {
                Fill::Blank => blank(span),
                Fill::Bytes(bytes) => span.copy_from_slice(bytes),
            }
        }
        Some(!edits.is_empty())
    }
}

// Every source the dialect grammars parsed, so tests can prove that files
// the base grammar accepts never reach them.

/// Parse `text`, and when the tree has errors and the file is written in a
/// dialect, project `text` and parse it again. For the parses outside the
/// declaration walk, which must read the same tree as that walk.
pub(super) fn parse(
    parser: &mut Parser,
    (lang, path): (Language, &str),
    src: &[u8],
    text: &mut Cow<[u8]>,
) -> Option<Tree> {
    let tree = parser.parse(text)?;
    let Some(dialect) = Dialect::of(lang, path) else {
        return Some(tree);
    };
    if !unsafe { ts_tree_root_node(tree.0) }.has_error()
        || dialect.project(src, text.to_mut()) != Some(true)
    {
        return Some(tree);
    }
    parser.parse(text)
}

/// Relation scans use the declaration projection. For CUDA and Metal the
/// extension selects the rewrite without a grammar probe. For Luau and
/// ArkTS the dialect grammar must accept what the base grammar rejected.
/// Luau interpolated strings become tables of their
/// expressions, so the calls inside the braces are scanned like any other
/// while the literal text stays blank; an ArkTS `import lazy` reads as the
/// import it is. A Lua file is only parsed here when it holds a backtick,
/// the one Luau syntax whose calls the original text hides.
pub(crate) fn relation_text(language: &str, path: &str, content: &[u8]) -> Option<Vec<u8>> {
    let (dialect, grammar, base) = match language {
        "C++" => return kernels::project(path, content),
        "Lua" if content.contains(&b'`') => (
            Dialect::Luau,
            unsafe { tree_sitter_lua() },
            Cow::Borrowed(content),
        ),
        "TypeScript" if Dialect::of(Language::TypeScript, path) == Some(Dialect::ArkTs) => (
            Dialect::ArkTs,
            unsafe { tree_sitter_typescript() },
            Cow::Owned(super::mask::typescript(content, false)),
        ),
        _ => return None,
    };
    let tree = Parser::new(grammar).parse(&base)?;
    if !unsafe { ts_tree_root_node(tree.0) }.has_error() {
        return None;
    }
    let mut out = content.to_vec();
    (dialect.project(content, &mut out) == Some(true)).then_some(out)
}

pub(super) fn blank(span: &mut [u8]) {
    for b in span {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' '
        }
    }
}

fn named(n: Node) -> bool {
    unsafe { ts_node_is_named(n) }
}

fn token(n: Node, text: &[u8]) -> bool {
    !named(n) && n.ty() == text
}

// Luau over Lua: types, generic parameter lists and type aliases are
// erased; the remaining expression syntax becomes Lua of the same length.
fn luau(root: Node, src: &[u8], edits: &mut Edits) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let children = n.all_children();
        match n.ty() {
            // The base grammar interprets triple dashes as Emmy syntax.
            // Only a comment confirmed by a clean Luau parse may be
            // downgraded to an ordinary line comment on this retry.
            b"comment" if n.text(src).starts_with(b"---") => {
                edits.push((n.start() + 2..n.start() + 3, Fill::Blank));
                continue;
            }
            b"type_definition" | b"generic_type_list" => {
                edits.push((n.start()..n.end(), Fill::Blank));
                continue;
            }
            // `name: T`, `(...): T` and `expr :: T`. A method name's colon
            // belongs to its method_index_expression, never to these.
            kind @ (b"parameter"
            | b"variable_list"
            | b"function_declaration"
            | b"function_definition"
            | b"cast_expression") => {
                let mark: &[u8] = if kind == b"cast_expression" {
                    b"::"
                } else {
                    b":"
                };
                for pair in children.windows(2) {
                    if token(pair[0], mark) {
                        edits.push((pair[0].start()..pair[1].end(), Fill::Blank));
                    }
                }
            }
            // `n += 1` is read as `n = 1`: the target and the value keep
            // their positions, only the operator loses its arithmetic.
            b"update_statement" => {
                if let Some(op) = children
                    .iter()
                    .find(|c| !named(**c) && c.ty().len() > 1 && c.ty().ends_with(b"="))
                {
                    edits.push((op.start()..op.end() - 1, Fill::Blank));
                }
            }
            b"continue_statement" if n.end() - n.start() == 8 => {
                edits.push((n.start()..n.end(), Fill::Bytes(b"do end  ")));
            }
            // `if c then a elseif d then b else e` becomes
            // `   c and  a or     d and  b or   e`. Only the clauses of this
            // expression are rewritten; an `if` statement's clauses are other
            // nodes and stay as written.
            b"if_expression" => {
                let clauses = children
                    .iter()
                    .filter(|c| matches!(c.ty(), b"elseif_clause" | b"else_clause"))
                    .flat_map(|c| c.all_children());
                for c in children.iter().copied().chain(clauses) {
                    let fill: &'static [u8] = match (named(c), c.ty()) {
                        (false, b"if") => b"  ",
                        (false, b"then") => b"and ",
                        (false, b"elseif") => b"or    ",
                        (false, b"else") => b"or  ",
                        _ => continue,
                    };
                    edits.push((c.start()..c.end(), Fill::Bytes(fill)));
                }
            }
            // An interpolated string becomes a table of its expressions:
            // `sum {a} and {b}` reads as `{    a,     b,}`.
            b"string"
                if children.len() >= 2
                    && token(children[0], b"`")
                    && token(children[children.len() - 1], b"`") =>
            {
                let (first, last) = (n.start(), n.end() - 1);
                edits.push((first..first + 1, Fill::Bytes(b"{")));
                edits.push((last..last + 1, Fill::Bytes(b"}")));
                for c in &children[1..children.len() - 1] {
                    if c.ty() != b"interpolation" {
                        edits.push((c.start()..c.end(), Fill::Blank));
                        continue;
                    }
                    for part in c.all_children() {
                        if token(part, b"{") {
                            edits.push((part.start()..part.end(), Fill::Blank));
                        } else if token(part, b"}") {
                            edits.push((part.start()..part.end(), Fill::Bytes(b",")));
                        } else {
                            stack.push(part);
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        stack.extend(children);
    }
}

// ArkTS over TypeScript: a struct is a class, and the ArkUI statement forms
// become statements of the same length. Attribute calls in a chain are
// erased, never turned into free calls a same-named function could claim.
fn arkts(root: Node, src: &[u8], edits: &mut Edits) {
    let mut stack = vec![(root, &b""[..])];
    while let Some((n, parent)) = stack.pop() {
        let children = n.all_children();
        match n.ty() {
            b"struct_declaration" => {
                if let Some(keyword) = children.iter().find(|c| token(**c, b"struct")) {
                    edits.push((keyword.start()..keyword.end(), Fill::Bytes(b"class ")));
                }
            }
            // `@Builder function f()`; TypeScript decorates classes only.
            b"decorator"
                if matches!(
                    parent,
                    b"function_declaration" | b"generator_function_declaration"
                ) =>
            {
                edits.push((n.start()..n.end(), Fill::Blank));
                continue;
            }
            b"lazy_import_statement" => {
                if let Some(lazy) = children.iter().find(|c| token(**c, b"lazy")) {
                    edits.push((lazy.start()..lazy.end(), Fill::Blank));
                }
            }
            // `@interface Name { ... }` declares an annotation. Its marker is
            // one hidden token that opens the declaration.
            b"annotation_declaration" if src.get(n.start()) == Some(&b'@') => {
                edits.push((n.start()..n.start() + 1, Fill::Blank));
            }
            b"annotation_property_definition" => {
                if let Some(eq) = children.iter().find(|c| token(**c, b"=")) {
                    edits.push((eq.start()..n.end(), Fill::Blank));
                }
            }
            b"arkui_component_expression" if parent == b"expression_statement" => {
                component(&children, src, edits);
            }
            b"leading_dot_expression" if parent == b"expression_statement" => {
                let mut planned = Edits::new();
                if let [dot, expression] = children.as_slice() {
                    if token(*dot, b".") && attribute_chain(*expression, &mut planned) {
                        planned.push((dot.start()..dot.end(), Fill::Blank));
                        edits.append(&mut planned);
                    }
                }
            }
            _ => {}
        }
        let kind = n.ty();
        stack.extend(children.into_iter().map(|c| (c, kind)));
    }
}

// `Column() { ... }.width(1)` becomes `Column();{ ... };     (1)`: the call,
// then its children as a block, then each attribute's arguments.
fn component(children: &[Node], src: &[u8], edits: &mut Edits) {
    let Some(at) = children.iter().position(|c| c.ty() == b"arkui_children") else {
        return;
    };
    let Some(arguments) = at.checked_sub(1).map(|i| children[i]) else {
        return;
    };
    // The call and its children block are separated by whitespace only. A
    // line break there already ends the call statement, and is never
    // overwritten; otherwise a space or tab becomes the separator.
    let gap = arguments.end()..children[at].start();
    if gap.is_empty() || !src[gap.clone()].iter().all(u8::is_ascii_whitespace) {
        return;
    }
    let mut planned = Edits::new();
    if !src[gap.clone()].iter().any(|b| matches!(b, b'\n' | b'\r')) {
        planned.push((gap.start..gap.start + 1, Fill::Bytes(b";")));
    }
    for c in &children[at + 1..] {
        match c.ty() {
            b"." if !named(*c) => planned.push((c.start()..c.end(), Fill::Bytes(b";"))),
            b"property_identifier" | b"type_arguments" => {
                planned.push((c.start()..c.end(), Fill::Blank))
            }
            b"arguments" => arguments_statement(*c, &mut planned),
            _ => return,
        }
    }
    edits.append(&mut planned);
}

// Attribute arguments stand alone as a parenthesized expression; an empty
// list has none, so it becomes `0`.
fn arguments_statement(arguments: Node, edits: &mut Edits) {
    if arguments.children().iter().all(|c| c.ty() == b"comment") {
        edits.push((arguments.start()..arguments.start() + 1, Fill::Bytes(b"0")));
        edits.push((arguments.end() - 1..arguments.end(), Fill::Blank));
    }
}

// `.width(100).height(200)` in an @Styles or @Extend body becomes
// `      (100);      (200)`. False for a chain this cannot place.
fn attribute_chain(n: Node, edits: &mut Edits) -> bool {
    match n.ty() {
        b"identifier" => {
            edits.push((n.start()..n.end(), Fill::Blank));
            true
        }
        b"call_expression" => {
            let (Some(function), Some(arguments)) = (n.field(b"function"), n.field(b"arguments"))
            else {
                return false;
            };
            if arguments.ty() != b"arguments" {
                return false;
            }
            arguments_statement(arguments, edits);
            attribute_chain(function, edits)
        }
        b"member_expression" => {
            let (Some(object), Some(property)) = (n.field(b"object"), n.field(b"property")) else {
                return false;
            };
            let Some(dot) = n.all_children().into_iter().find(|c| token(*c, b".")) else {
                return false;
            };
            edits.push((dot.start()..dot.end(), Fill::Bytes(b";")));
            edits.push((property.start()..property.end(), Fill::Blank));
            attribute_chain(object, edits)
        }
        _ => false,
    }
}

#[test]
fn luau_retry_treats_emmy_annotations_as_comments_only() {
    let src = b"--- A documented helper\r\n---@param pos [integer,integer]\r\nlocal function helper(pos)\r\n    return '---literal', [=[---@param pos]=]\r\nend\r\n--[[---block]]\r\nlocal function run() return helper({1,2}) end";
    let mut view = src.to_vec();
    assert_eq!(Dialect::Luau.project(src, &mut view), Some(true));
    let mut expected = src.to_vec();
    expected[2] = b' ';
    expected[b"--- A documented helper\r\n".len() + 2] = b' ';
    assert_eq!(view, expected);

    let parsed = crate::syntax::parse("probe.lua", "Lua", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let helper = parsed.entities.iter().find(|e| e.name == "helper").unwrap();
    assert_eq!(helper.declaration_line, 3);
    let run = parsed.entities.iter().find(|e| e.name == "run").unwrap();
    assert_eq!(run.declaration_line, 7);

    let broken = b"---@param pos [integer,integer]\nlocal function broken(";
    let mut copy = broken.to_vec();
    assert_eq!(Dialect::Luau.project(broken, &mut copy), None);
    assert_eq!(copy, broken);
}

// Every source the dialect grammars parsed, so tests can prove that files
// the base grammar accepts never reach them.
#[cfg(test)]
thread_local! {
    // Parses on this thread take the path main took: no dialect at all.
    pub(crate) static WITHOUT_DIALECTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) static DIALECT_PARSES: std::sync::Mutex<Vec<Vec<u8>>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
mod tests {
    use super::*;

    fn projected(dialect: Dialect, src: &str) -> String {
        let mut out = src.as_bytes().to_vec();
        assert_eq!(dialect.project(src.as_bytes(), &mut out), Some(true));
        let lines = |text: &[u8]| -> Vec<usize> {
            text.iter()
                .enumerate()
                .filter(|(_, b)| matches!(b, b'\n' | b'\r'))
                .map(|(i, _)| i)
                .collect()
        };
        assert_eq!(lines(&out), lines(src.as_bytes()), "line breaks moved");
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn luau_projects_onto_lua_of_the_same_length() {
        let src = "export type P<T> = { x: T }
local function f<T>(a: T, ...: number): (T, number)
  local n: number, s: string = a :: number, `{a} \\{x} {g(a)}`
  n //= 2; s ..= ``
  for k: string, v in pairs(a) do if k then continue end end
  return if n then a elseif s then 1 else 2, function<U>(u: U): U return u end
end
function M:m(x: number?): () end
";
        let want = "                          \x20
local function f   (a   , ...        )            \x20
  local n        , s         = a          , { a,       g(a),}
  n   = 2; s   = {}
  for k        , v in pairs(a) do if k then do end   end end
  return    n and  a or     s and  1 or   2, function   (u   )    return u end
end
function M:m(x         )     end
";
        assert_eq!(projected(Dialect::Luau, src), want);
    }

    #[test]
    fn arkts_projects_onto_typescript_of_the_same_length() {
        let src = "import lazy { A } from './a'
@Component
export struct C<T> {
  @Styles s() { .width(1).height() }
  build() {
    Column({ space: 1 }) { Text('a').fontSize(2) }
    .padding(3)
  }
}
@Builder function b() { Row() {} }
@interface Note { level: number = 1 }
";
        let want = "import      { A } from './a'
@Component
export class  C<T> {
  @Styles s() {       (1);      0  }
  build() {
    Column({ space: 1 });{ Text('a').fontSize(2) }
    ;       (3)
  }
}
         function b() { Row();{} }
 interface Note { level: number     }
";
        assert_eq!(projected(Dialect::ArkTs, src), want);
    }

    #[test]
    fn a_children_block_on_its_own_line_keeps_the_line_break() {
        let src = "struct A {\n  build() {\n    Column()\n    {\n      Text('a')\n    }\n    Row()\r\n{ Text('b') }\n  }\n}\n";
        let want = "class  A {\n  build() {\n    Column()\n    {\n      Text('a')\n    }\n    Row()\r\n{ Text('b') }\n  }\n}\n";
        assert_eq!(projected(Dialect::ArkTs, src), want);
    }

    #[test]
    fn rattle_requires_the_rust_base_and_an_exact_extension() {
        assert_eq!(
            Dialect::of(Language::Rust, "src/spec.RT"),
            Some(Dialect::Rattle)
        );
        for path in ["rt", "a.rs", "a.rt.rs", "a.rt/mod.rs", "a.rtt"] {
            assert_eq!(Dialect::of(Language::Rust, path), None, "{path}");
        }
        assert_eq!(Dialect::of(Language::TypeScript, "a.rt"), None);
    }

    #[test]
    fn only_lua_and_ets_files_are_dialects() {
        assert_eq!(Dialect::of(Language::Lua, "a.lua"), Some(Dialect::Luau));
        assert_eq!(Dialect::of(Language::Lua, "a.luau"), Some(Dialect::Luau));
        assert_eq!(
            Dialect::of(Language::TypeScript, "pages/A.ETS"),
            Some(Dialect::ArkTs)
        );
        for path in ["a.ts", "a.mts", "ets", "a.ets.ts"] {
            assert_eq!(Dialect::of(Language::TypeScript, path), None, "{path}");
        }
        assert_eq!(Dialect::of(Language::JavaScript, "a.ets"), None);
    }

    #[test]
    fn rejected_source_is_left_alone() {
        let src = b"local function f(: end\n";
        let mut out = src.to_vec();
        assert_eq!(Dialect::Luau.project(src, &mut out), None);
        assert_eq!(out, src);
    }
}
