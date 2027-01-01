//! Own the parser and tree locally. Only native Tree-sitter and its pinned
//! grammars are external. The AST walk is shared with the overlay experiment.
include!("shared/syntax.rs");
use crate::model::*;
pub(crate) mod apex;
pub(crate) mod bare_calls;
pub(crate) mod bash_scopes;
mod bindings;
mod blocks;
pub(crate) mod blood;
pub(crate) mod c_family;
pub(crate) mod call_sites;
pub(crate) mod change;
pub(crate) mod dialect;
mod extra;
pub(crate) mod receiver_code;
pub(crate) mod swift_receivers;
pub(crate) use extra::ocaml_top_level;
mod flow;
pub(crate) mod generics;
pub(crate) mod go_dispatch;
mod go_gap;
pub(crate) mod go_values;
mod groovy;
pub(crate) mod hcl;
pub(crate) mod import_context;
mod js_parameters;
pub(crate) mod kotlin_members;
pub(crate) mod ocaml_modules;
mod parameters;
pub(crate) mod rattle;
mod reparse;
pub(crate) mod secrets;
pub(crate) mod typescript_types;
pub(crate) mod verilog;
mod vue;
mod wrapper;
use parameters::{parameter_names, signature_types};
mod csharp_paths;
pub(crate) mod desktop_bridge;
pub(crate) use csharp_paths::{path_key, same_name, same_path, spellings, UsingKind, UsingLevel};
pub(crate) mod csharp_patterns;
pub(crate) mod field_types;
pub(crate) mod http_routes;
pub(crate) mod java_scopes;
pub(crate) mod js_scopes;
pub(crate) mod julia_scopes;
pub(crate) mod lexical;
pub(crate) mod local_bindings;
mod mask;
pub(crate) mod module_sites;
pub(crate) mod namespaces;
pub(crate) mod objc;
pub(crate) use mask::{fsharp_calls, fsharp_direct};
pub(crate) mod laravel;
pub(crate) mod php_scopes;
pub(crate) mod powershell;
mod proto;
// Compile the Python family rules against this engine’s own types.
#[path = "next/lang/python/fields.rs"]
pub(crate) mod python_fields;
pub(crate) mod python_scopes;
pub(crate) mod qml;
mod recovery;
pub(crate) mod references;
pub(crate) mod ruby_scopes;
pub(crate) mod run_scripts;
pub(crate) use recovery::anonymous_default;
#[path = "routes.rs"]
pub(crate) mod registrations;
pub(crate) mod rust_receivers;
mod secondary;
pub(crate) mod solidity;
mod sql;
mod test_markers;
pub(crate) use sql::tables as sql_tables;
pub(crate) mod zig_paths;

const LIMIT: u32 = 5000;
const TIMEOUT_MICROS: u64 = 5_000_000;

#[repr(C)]
struct Point {
    row: u32,
    column: u32,
}

extern "C" {
    fn tree_sitter_clojure() -> *const c_void;
    fn tree_sitter_c_sharp() -> *const c_void;
    fn tree_sitter_cue() -> *const c_void;
    fn tree_sitter_dart() -> *const c_void;
    fn tree_sitter_elixir() -> *const c_void;
    fn tree_sitter_erlang() -> *const c_void;
    fn tree_sitter_fsharp() -> *const c_void;
    fn tree_sitter_haskell() -> *const c_void;
    fn tree_sitter_hcl() -> *const c_void;
    fn tree_sitter_java() -> *const c_void;
    fn tree_sitter_julia() -> *const c_void;
    fn tree_sitter_kotlin() -> *const c_void;
    fn tree_sitter_lua() -> *const c_void;
    fn tree_sitter_lua_external_scanner_deserialize(
        payload: *mut c_void,
        data: *const std::ffi::c_char,
        length: u32,
    );
    fn tree_sitter_ocaml() -> *const c_void;
    fn tree_sitter_php() -> *const c_void;
    fn tree_sitter_r() -> *const c_void;
    fn tree_sitter_scala() -> *const c_void;
    fn tree_sitter_sql() -> *const c_void;
    fn tree_sitter_swift() -> *const c_void;
    fn tree_sitter_zig() -> *const c_void;
    fn tree_sitter_zsh() -> *const c_void;
    fn tree_sitter_yaml() -> *const c_void;
    fn tree_sitter_proto() -> *const c_void;
    fn tree_sitter_bash() -> *const c_void;
    fn tree_sitter_blood() -> *const c_void;
    fn tree_sitter_python() -> *const c_void;
    fn tree_sitter_rattle() -> *const c_void;
    fn tree_sitter_rust() -> *const c_void;
    fn tree_sitter_ruby() -> *const c_void;
    fn tree_sitter_perl() -> *const c_void;
    fn tree_sitter_objc() -> *const c_void;
    fn tree_sitter_go() -> *const c_void;
    fn tree_sitter_javascript() -> *const c_void;
    fn tree_sitter_typescript() -> *const c_void;
    fn tree_sitter_tsx() -> *const c_void;
    fn ts_parser_new() -> *mut c_void;
    fn ts_parser_language(parser: *const c_void) -> *const c_void;
    fn ts_parser_delete(parser: *mut c_void);
    fn ts_parser_set_language(parser: *mut c_void, language: *const c_void) -> bool;
    fn ts_parser_set_timeout_micros(parser: *mut c_void, micros: u64);
    fn ts_parser_parse_string(
        parser: *mut c_void,
        tree: *const c_void,
        src: *const c_char,
        len: u32,
    ) -> *mut c_void;
    fn ts_tree_delete(tree: *mut c_void);
    fn ts_tree_root_node(tree: *const c_void) -> Node;
    fn ts_node_start_point(n: Node) -> Point;
    fn ts_node_end_point(n: Node) -> Point;
    fn ts_node_has_error(n: Node) -> bool;
    fn ts_node_is_missing(n: Node) -> bool;
}

struct Parser(*mut c_void);
pub(crate) struct Tree(*mut c_void);

impl Drop for Parser {
    fn drop(&mut self) {
        unsafe { ts_parser_delete(self.0) }
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe { ts_tree_delete(self.0) }
    }
}

impl Parser {
    fn new(grammar: *const c_void) -> Self {
        unsafe {
            let parser = Self(ts_parser_new());
            assert!(
                ts_parser_set_language(parser.0, grammar),
                "incompatible Tree-sitter grammar"
            );
            ts_parser_set_timeout_micros(parser.0, TIMEOUT_MICROS);
            parser
        }
    }

    fn parse(&mut self, src: &[u8]) -> Option<Tree> {
        // The pinned Lua scanner stores its quote delimiter and bracket
        // level in process globals. Protect cold and cached parses alike.
        // Its empty-state deserialize is a no-op, so a malformed previous
        // file also needs an explicit reset to the two zero bytes.
        static LUA_SCANNER: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lua = unsafe { ts_parser_language(self.0) == tree_sitter_lua() }.then(|| {
            let guard = LUA_SCANNER.lock().unwrap_or_else(|e| e.into_inner());
            // The scanner creates a null payload and reads exactly two bytes.
            unsafe {
                tree_sitter_lua_external_scanner_deserialize(
                    std::ptr::null_mut(),
                    b"\0\0".as_ptr().cast(),
                    2,
                )
            };
            guard
        });
        let tree = unsafe {
            ts_parser_parse_string(
                self.0,
                std::ptr::null(),
                src.as_ptr().cast(),
                src.len().try_into().ok()?,
            )
        };
        (!tree.is_null()).then(|| Tree(tree))
    }
}

// Full-profile receiver facts have an independent deadline. Preserve
// declaration results when the second parse cannot complete.
fn receiver_tree(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Tree, Diagnostic> {
    let (grammar, masked) = unsafe {
        match file.language.as_str() {
            "Java" => (tree_sitter_java(), None),
            "PHP" => (tree_sitter_php(), Some(mask::php(source.as_bytes()))),
            "C#" => (tree_sitter_c_sharp(), None),
            "Rust" => (tree_sitter_rust(), None),
            "Objective-C" => (tree_sitter_objc(), Some(mask::objc(source.as_bytes()))),
            "Ruby" => (tree_sitter_ruby(), None),
            "Swift" => (tree_sitter_swift(), Some(mask::swift(source.as_bytes()))),
            _ => unreachable!(),
        }
    };
    let mut parser = Parser::new(grammar);
    if let Some((micros, _)) = budget {
        unsafe { ts_parser_set_timeout_micros(parser.0, (*micros).max(1)) };
    }
    let input = masked.as_deref().unwrap_or(source.as_bytes());
    parser.parse(input).ok_or_else(|| {
        let duration = budget.map_or("5s", |(_, label)| label.as_str());
        let mut d = diagnostic(
            &file.path,
            "E_PARSE_TIMEOUT",
            format!(
                "context deadline exceeded: tree-sitter receiver scope parse exceeded {duration}"
            ),
        );
        d.effect_on_semantic_completeness = if file.language == "PHP" {
            "PHP scope parse failed, so receiver calls and trait inheritance edges may be missing"
        } else {
            "relation-phase scope parse failed; receiver calls may be missing"
        }
        .into();
        d
    })
}

impl Node {
    fn start(self) -> usize {
        unsafe { ts_node_start_byte(self) as usize }
    }
    fn end(self) -> usize {
        unsafe { ts_node_end_byte(self) as usize }
    }
    fn has_error(self) -> bool {
        unsafe { ts_node_has_error(self) }
    }
    fn is_missing(self) -> bool {
        unsafe { ts_node_is_missing(self) }
    }
    fn start_line(self) -> usize {
        unsafe { ts_node_start_point(self).row as usize + 1 }
    }
    fn end_line(self) -> usize {
        unsafe { ts_node_end_point(self).row as usize + 1 }
    }
    fn ty_str(self) -> &'static str {
        std::str::from_utf8(self.ty()).unwrap_or("")
    }
    fn text_str(self, src: &[u8]) -> &str {
        std::str::from_utf8(self.text(src)).unwrap_or("")
    }
    fn all_children(self) -> Vec<Node> {
        let mut children = Vec::new();
        unsafe {
            let mut cursor = ts_tree_cursor_new(self);
            if ts_tree_cursor_goto_first_child(&mut cursor) {
                loop {
                    children.push(ts_tree_cursor_current_node(&cursor));
                    if !ts_tree_cursor_goto_next_sibling(&mut cursor) {
                        break;
                    }
                }
            }
            ts_tree_cursor_delete(&mut cursor);
        }
        children
    }
    fn first_body(self) -> Option<Node> {
        self.children().into_iter().find(|c| {
            matches!(
                c.ty(),
                b"block"
                    | b"statement_block"
                    | b"class_body"
                    | b"declaration_list"
                    | b"enum_body"
                    | b"field_declaration_list"
                    | b"interface_body"
                    | b"compound_statement"
                    | b"closure"
                    | b"do_block"
                    | b"function_body"
                    | b"message_body"
                    | b"service_body"
                    | b"template_body"
            )
        })
    }
    fn signature(self, src: &[u8]) -> String {
        let end = self.header_end(src);
        normalize(&String::from_utf8_lossy(&src[self.start()..end]))
            .trim_end_matches(['{', ':', ';', ' ', '\t', '\r', '\n'])
            .trim()
            .to_owned()
    }
    // The declaration header ends where its body starts, or at its end.
    fn header_end(self, src: &[u8]) -> usize {
        self.field(b"body")
            .or_else(|| {
                self.function_value()
                    .and_then(|v| v.field(b"body").or_else(|| v.first_body()))
            })
            .or_else(|| self.first_body())
            .map(Node::start)
            .filter(|&b| b > self.start() && b <= src.len())
            .unwrap_or_else(|| self.end())
    }
    fn field_type(self, src: &[u8]) -> &[u8] {
        self.field(b"type")
            .or_else(|| {
                self.children()
                    .into_iter()
                    .find(|n| n.ty() == b"type_annotation")
                    .and_then(|n| n.children().into_iter().next())
            })
            .map_or(b"", |n| trim(n.text(src)))
    }
}

pub(crate) fn fingerprint(entity: &Entity, block: &str) -> String {
    match block.split_once('\n') {
        Some((_, tail)) => hash(&normalize(tail)),
        None => hash(&normalize(
            &entity.signature.replace(&entity.name, "<name>"),
        )),
    }
}

fn name_line_short_name(name: &str) -> &str {
    let name = name.trim();
    let name = name.rsplit_once("::").map_or(name, |(_, tail)| tail);
    name.rsplit_once('.').map_or(name, |(_, tail)| tail)
}

// The public snapshot stores declaration spans. Raw parser callers also
// distinguish the identifier token from preceding annotations and types.
fn declaration_name_line(node: Node, name: &str, src: &[u8]) -> usize {
    let line = |n: Node| unsafe { ts_node_start_point(n).row as usize + 1 };
    let short = name_line_short_name(name);
    // An Objective-C keyword selector ends in a colon; its line is the
    // line of its first part.
    let short = match short.split_once(':') {
        Some((first, _))
            if matches!(node.ty(), b"method_definition" | b"method_declaration")
                && short.ends_with(':') =>
        {
            first
        }
        _ => short,
    }
    .as_bytes();
    if short.is_empty() {
        return 0;
    }
    let limit = node.field(b"body").map_or(node.end(), |body| body.start());
    let find = |root: Node, last: bool| {
        let mut pending = vec![root];
        for _ in 0..4096 {
            let Some(n) = pending.pop() else { break };
            if n.start() >= limit {
                continue;
            }
            let ty = n.ty();
            if matches!(
                ty,
                b"modifiers"
                    | b"type_parameters"
                    | b"type_parameter_list"
                    | b"attributes"
                    | b"attribute_list"
                    | b"attribute_item"
                    | b"inner_attribute_item"
                    | b"attribute_group"
                    | b"attribute_section"
            ) || ["comment", "string", "heredoc", "annotation", "decorator"]
                .iter()
                .any(|token| ty.windows(token.len()).any(|w| w == token.as_bytes()))
            {
                continue;
            }
            let children = n.children();
            if children.is_empty() {
                if trim(n.text(src)) == short {
                    return line(n);
                }
            } else if last {
                pending.extend(children);
            } else {
                pending.extend(children.into_iter().rev());
            }
        }
        0
    };
    // A qualified name may repeat the binding as its qualifier, as in A.A.
    for field in [b"name".as_slice(), b"property"] {
        if let Some(id) = node.field(field).filter(|n| n.start() < limit) {
            let token = find(id, true);
            if token > 0 {
                return token;
            }
            let text = trim(id.text(src));
            if text == name.as_bytes() || text == short {
                return line(id);
            }
        }
    }
    find(node, false)
}

fn metadata(row: &Row, names: &[u8], src: &[u8]) -> Entity {
    let n = row.node;
    let qualified = &names[row.name..row.name + row.len];
    let name = String::from_utf8_lossy(qualified).into_owned();
    let mut entity = Entity {
        kind: [
            "class",
            "interface",
            "type",
            "enum",
            "function",
            "method",
            "variable",
            "field",
            "struct",
            "trait",
            "message",
            "service",
            "rpc",
            "module",
            "block",
            "setting",
            "protocol",
            "table",
            "view",
            "index",
            "trigger",
            "annotation",
        ][row.kind as usize]
            .into(),
        // Go compares the complete entity name and its last component.
        // A computed member like C.[Symbol.iterator] need not match either.
        name_line: declaration_name_line(n, &name, src),
        name,
        start_line: unsafe { ts_node_start_point(n).row as usize + 1 },
        end_line: unsafe { ts_node_end_point(n).row as usize + 1 },
        local: row.flags & LOCAL != 0,
        bodyless: row.flags & BODYLESS != 0,
        source_start_byte: n.start(),
        source_end_byte: n.end(),
        ..Default::default()
    };
    if row.kind == Kind::Field {
        let ty = String::from_utf8_lossy(n.field_type(src));
        entity.signature =
            String::from_utf8_lossy(&qualified[row.len - row.unqualified..]).into_owned();
        if !ty.is_empty() {
            entity.signature.push(' ');
            entity.signature.push_str(&ty)
        }
        entity.body_hash = hash(&ty);
        entity.fingerprint = hash(&normalize(&entity.signature));
    } else if row.flags & ELEMENT == 0 {
        let block = String::from_utf8_lossy(n.text(src));
        // An assignment value can contain credentials. Only publish the name.
        entity.signature = if n.ty() == b"assignment" && row.kind == Kind::Variable {
            entity.name.clone()
        } else {
            n.signature(src)
        };
        entity.body_hash = hash(&normalize(&block));
        entity.fingerprint = if row.flags & METHOD_FIELD != 0 {
            hash(&normalize(&entity.signature))
        } else {
            fingerprint(&entity, &block)
        };
    }
    entity
}

pub(crate) fn diagnostic(path: &str, code: &str, detail: String) -> Diagnostic {
    Diagnostic{
        code:code.into(),detail,file_path:path.into(),severity:"warning".into(),effect_scope:"file".into(),
        effect_on_semantic_completeness:match code{
            "E_PARSE_TIMEOUT"=>"file record emitted but symbol parsing skipped because parser time budget was exceeded",
            "W_GO_GRAMMAR_GAP"=>"the file is valid Go (go/parser accepts it) that the bundled tree-sitter Go grammar cannot fully parse; symbols and relations inside the construct the grammar could not parse may be missing, and the rest of the file was extracted from the grammar's recovered tree",
            "E_PARSE_DEPTH_EXCEEDED"=>"file record and symbols above the parser depth limit emitted; more deeply nested declarations were not walked, so this file counts against completeness",
            _=>"file parsed with syntax errors; semantic facts may be incomplete"
        }.into(),
        ..Default::default()
    }
}

fn syntax_errors(root: Node, src: &[u8], line_offset: usize) -> String {
    let mut stack = vec![(root, 0)];
    let mut details = Vec::new();
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let missing = unsafe { ts_node_is_missing(n) };
        if missing || n.ty() == b"ERROR" {
            let p = unsafe { ts_node_start_point(n) };
            let kind = if missing { "missing" } else { "error" };
            let mut snippet = trim(n.text(src));
            if snippet.is_empty() {
                snippet = trim(
                    src.split(|&b| b == b'\n')
                        .nth(p.row as usize)
                        .unwrap_or_default(),
                )
            }
            let text = if snippet.len() > 80 {
                format!("{}...", String::from_utf8_lossy(&snippet[..80]))
            } else {
                String::from_utf8_lossy(snippet).into_owned()
            };
            details.push(format!(
                "{} {} at line {} column {} near {}",
                kind,
                String::from_utf8_lossy(n.ty()),
                (p.row as usize).saturating_sub(line_offset) + 1,
                p.column + 1,
                serde_json::to_string(&text).unwrap()
            ));
            if details.len() == 5 {
                break;
            }
        }
        stack.extend(n.all_children().into_iter().rev().map(|n| (n, depth + 1)));
    }
    let mut result = String::from("tree-sitter syntax error nodes present");
    if !details.is_empty() {
        result.push_str(": ");
        result.push_str(&details.join("; "))
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Go,
    TypeScript,
    JavaScript,
    Bash,
    Python,
    Rust,
    Yaml,
    Proto,
    Perl,
    Ruby,
    ObjectiveC,
    Clojure,
    CSharp,
    Cue,
    Dart,
    Elixir,
    Erlang,
    FSharp,
    Haskell,
    Hcl,
    Java,
    Julia,
    Kotlin,
    Lua,
    OCaml,
    Php,
    R,
    Scala,
    Sql,
    Swift,
    Zig,
    Zsh,
}

pub fn supports(language: &str) -> bool {
    matches!(
        language,
        "Apex"
            | "Blood"
            | "ClojureScript"
            | "Groovy"
            | "Clojure"
            | "C#"
            | "CUE"
            | "Dart"
            | "Elixir"
            | "Erlang"
            | "F#"
            | "Haskell"
            | "HCL"
            | "Java"
            | "Julia"
            | "Kotlin"
            | "Lua"
            | "OCaml"
            | "PHP"
            | "R"
            | "Rattle"
            | "Scala"
            | "SQL"
            | "Solidity"
            | "Swift"
            | "Zig"
            | "Zsh"
    )
}

pub fn parse(path: &str, language: &str, src: &[u8]) -> Parsed {
    parse_source(path, language, src, false)
}

/// As `parse`, and when `keep` is given it receives the tree of `src` itself
/// (no masked or recovered bytes, no syntax error), so the change keys can
/// read it instead of parsing the file again.
pub(crate) fn parse_keeping(
    path: &str,
    language: &str,
    src: &[u8],
    keep: Option<&mut Option<Tree>>,
) -> Parsed {
    parse_tree(path, language, src, ParseMode::Source, keep)
}
pub(crate) fn parse_source(path: &str, language: &str, src: &[u8], inline_vue: bool) -> Parsed {
    parse_mode(
        path,
        language,
        src,
        if inline_vue {
            ParseMode::InlineVue
        } else {
            ParseMode::Source
        },
    )
}

pub(crate) fn parse_for_sites(f: &File) -> Parsed {
    parse_mode(
        &f.path,
        &f.language,
        &f.content,
        ParseMode::Scip { cached: f.cached },
    )
}

#[derive(Clone, Copy, PartialEq)]
enum ParseMode {
    Source,
    Scip { cached: bool },
    InlineVue,
    Exclusions,
}

fn grammar_for(
    language: &str,
    path: &str,
    flow: bool,
    tsx: bool,
) -> Option<(Language, *const c_void)> {
    unsafe {
        Some(match language {
            "Go" => (Language::Go, tree_sitter_go()),
            "TypeScript" => (
                Language::TypeScript,
                if tsx {
                    tree_sitter_tsx()
                } else {
                    tree_sitter_typescript()
                },
            ),
            "JavaScript" => (
                Language::JavaScript,
                if flow || path.to_ascii_lowercase().ends_with(".jsx") {
                    tree_sitter_tsx()
                } else {
                    tree_sitter_javascript()
                },
            ),
            "Bash" => (Language::Bash, tree_sitter_bash()),
            "Python" => (Language::Python, tree_sitter_python()),
            "Rust" => (Language::Rust, tree_sitter_rust()),
            "Rattle" => (Language::Rust, tree_sitter_rattle()),
            "Perl" => (Language::Perl, tree_sitter_perl()),
            "Ruby" => (Language::Ruby, tree_sitter_ruby()),
            "Objective-C" => (Language::ObjectiveC, tree_sitter_objc()),
            "Clojure" | "ClojureScript" => (Language::Clojure, tree_sitter_clojure()),
            "C#" => (Language::CSharp, tree_sitter_c_sharp()),
            "CUE" => (Language::Cue, tree_sitter_cue()),
            "Dart" => (Language::Dart, tree_sitter_dart()),
            "Elixir" => (Language::Elixir, tree_sitter_elixir()),
            "Erlang" => (Language::Erlang, tree_sitter_erlang()),
            "F#" => (Language::FSharp, tree_sitter_fsharp()),
            "Haskell" => (Language::Haskell, tree_sitter_haskell()),
            "HCL" => (Language::Hcl, tree_sitter_hcl()),
            "Java" => (Language::Java, tree_sitter_java()),
            "Julia" => (Language::Julia, tree_sitter_julia()),
            "Kotlin" => (Language::Kotlin, tree_sitter_kotlin()),
            "Lua" => (Language::Lua, tree_sitter_lua()),
            "OCaml" => (Language::OCaml, tree_sitter_ocaml()),
            "PHP" => (Language::Php, tree_sitter_php()),
            "R" => (Language::R, tree_sitter_r()),
            "Scala" => (Language::Scala, tree_sitter_scala()),
            "SQL" => (Language::Sql, tree_sitter_sql()),
            "Swift" => (Language::Swift, tree_sitter_swift()),
            "Zig" => (Language::Zig, tree_sitter_zig()),
            "Zsh" => (Language::Zsh, tree_sitter_zsh()),
            _ => return None,
        })
    }
}

fn parse_mode(path: &str, language: &str, src: &[u8], mode: ParseMode) -> Parsed {
    parse_tree(path, language, src, mode, None)
}

fn parse_tree(
    path: &str,
    language: &str,
    src: &[u8],
    mode: ParseMode,
    keep: Option<&mut Option<Tree>>,
) -> Parsed {
    if language == "Apex" {
        return apex::parse(path, src);
    }
    if language == "Solidity" {
        return solidity::parse(path, src);
    }
    if language == "Blood" {
        return blood::parse(path, src);
    }
    if language == "Groovy" {
        return groovy::parse(path, src);
    }
    let flow = language == "JavaScript" && flow::detected(src);
    let tsx = path.to_ascii_lowercase().ends_with(".tsx");
    let (lang, grammar) = grammar_for(language, path, flow, tsx)
        .unwrap_or_else(|| unreachable!("unexpected language {language}"));
    if mode == ParseMode::Exclusions
        && !call_sites::needed(lang, src)
        && !import_context::supported(lang)
    {
        return Parsed::default();
    }
    if lang == Language::Sql {
        let sql::Prepared {
            masked,
            mut ddl,
            invalid_hint,
            tree,
        } = sql::prepare(src);
        let mut parsed = parse_masked(
            path,
            src,
            (masked.into(), tree),
            (lang, grammar),
            0,
            mode,
            keep,
        );
        if let Some(at) = invalid_hint.filter(|_| parsed.failures.is_empty()) {
            parsed.failures.push(diagnostic(
                path,
                "E_PARSE_ERROR",
                format!("invalid index hint at byte {at}"),
            ));
        }
        parsed.entities.append(&mut ddl);
        parsed
            .entities
            .sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
        return parsed;
    }
    let masked = match lang {
        Language::TypeScript => std::borrow::Cow::Owned(mask::typescript(src, tsx)),
        Language::Java => std::borrow::Cow::Owned(mask::java(src)),
        Language::FSharp => std::borrow::Cow::Owned(mask::fsharp(src)),
        Language::CSharp => std::borrow::Cow::Owned(mask::csharp(src)),
        Language::Kotlin => std::borrow::Cow::Owned(mask::kotlin(src, path.ends_with(".kts"))),
        Language::Php => std::borrow::Cow::Owned(mask::php(src)),
        Language::Swift => std::borrow::Cow::Owned(mask::swift(src)),
        Language::OCaml if path.ends_with(".mli") => {
            std::borrow::Cow::Owned(mask::ocaml_interface(src))
        }
        Language::JavaScript if flow => std::borrow::Cow::Owned(flow::mask(src)),
        Language::Rust => std::borrow::Cow::Owned(mask::rust(src)),
        Language::ObjectiveC => std::borrow::Cow::Owned(mask::objc(src)),
        _ => module_sites::masked(lang, src),
    };
    parse_masked(path, src, (masked, None), (lang, grammar), 0, mode, keep)
}

// A local function binds from the opening brace of its enclosing block,
// including uses before its declaration. Keep offsets in the original
// member so the caller can match them to its byte-preserving masked text.
pub(crate) fn razor_local_functions<'a>(member: &'a str, mut emit: impl FnMut(usize, &'a str)) {
    let mut parser = Parser::new(unsafe { tree_sitter_c_sharp() });
    let source = crate::fallback::templates::member_syntax(member);
    let Some(tree) = parser.parse(&source) else {
        return;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut stack = vec![(root, None)];
    while let Some((node, mut block)) = stack.pop() {
        match node.ty() {
            b"block" | b"switch_body" => block = Some(node.start() + 1),
            b"local_function_statement" => {
                // A standalone method may itself parse as a top-level
                // function. Only declarations inside its body are local.
                if let (Some(scope), Some(id)) = (block, node.field(b"name")) {
                    if let Some(name) = member.get(id.start()..id.end()) {
                        emit(scope, name.trim_start_matches('@'));
                    }
                }
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().map(|child| (child, block)));
    }
}

// The synthetic class occupies exactly one line, so the same offset
// correction as protobuf maps declarations and diagnostics back to Razor.
pub(crate) fn razor_members(path: &str, src: &[u8]) -> Parsed {
    parse_masked(
        path,
        src,
        (mask::csharp(src).into(), None),
        (Language::CSharp, unsafe { tree_sitter_c_sharp() }),
        1,
        ParseMode::Source,
        None,
    )
}

pub fn validate_yaml(path: &str, src: &[u8], masked: &[u8]) -> Parsed {
    parse_masked(
        path,
        src,
        (masked.into(), None),
        (Language::Yaml, unsafe { tree_sitter_yaml() }),
        0,
        ParseMode::Source,
        None,
    )
}

pub fn validate_protobuf(path: &str, src: &[u8], masked: &[u8], line_offset: usize) -> Parsed {
    parse_masked(
        path,
        src,
        (masked.into(), None),
        (Language::Proto, unsafe { tree_sitter_proto() }),
        line_offset,
        ParseMode::Source,
        None,
    )
}

#[cfg(test)]
thread_local! {
    // One-shot clock input for the declaration retry budget, isolated to this test thread.
    pub(super) static FIRST_PARSE_MICROS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn parse_masked(
    path: &str,
    src: &[u8],
    (mut masked, mut initial): (std::borrow::Cow<[u8]>, Option<Tree>),
    (lang, grammar): (Language, *const c_void),
    line_offset: usize,
    mode: ParseMode,
    keep: Option<&mut Option<Tree>>,
) -> Parsed {
    let inline = mode == ParseMode::InlineVue;
    let mut parser = Parser::new(grammar);
    let mut parsed = Parsed::default();
    let js = matches!(lang, Language::TypeScript | Language::JavaScript);
    // These grammars reject some identifiers outside ASCII. The others accept
    // them, and their trees are left exactly as before.
    if let Some(names) = mask::names_for(lang).filter(|_| !masked.is_ascii()) {
        mask::identifiers(masked.to_mut(), names);
    }
    let dialect = dialect::Dialect::of(lang, path);
    // Whether the dialect's own grammar accepted the file.
    let mut dialect_valid = false;
    let mut objc_suffixes = Vec::new();
    // A supplied tree has no measured parse cost, so do not grant it a retry.
    let mut retry_micros = matches!(lang, Language::Python | Language::Rust).then_some(0);
    for pass in 0..=4 {
        let Some(tree) = initial.take().or_else(|| {
            let Some(remaining) = retry_micros.as_mut() else {
                return parser.parse(&masked);
            };
            // Charge only the parser, excluding projections and tree walks.
            let started = std::time::Instant::now();
            let tree = parser.parse(&masked);
            let elapsed = started.elapsed().as_micros() as u64;
            #[cfg(test)]
            let elapsed = FIRST_PARSE_MICROS.take().unwrap_or(elapsed);
            *remaining = TIMEOUT_MICROS.saturating_sub(elapsed);
            tree
        }) else {
            parsed.failures.push(diagnostic(
                path,
                "E_PARSE_TIMEOUT",
                "tree-sitter parse exceeded 5s".into(),
            ));
            return parsed;
        };
        // A clean first tree of unmasked bytes is the tree of `src` itself;
        // recovery and the retries below only ever change a tree with errors.
        let clean = (keep.is_some() || lang == Language::Go)
            && *masked == *src
            && !unsafe { ts_tree_root_node(tree.0) }.has_error();
        // Node and Row are borrowed from this tree. Materialize all data
        // before dropping it, including on each position-preserving retry.
        let tree = reparse::recover(&mut parser, tree, &masked, lang);
        let root = unsafe { ts_tree_root_node(tree.0) };
        if pass == 0 && root.has_error() {
            // Plain Rust can use Rattle keywords as names. Keep the dialect
            // diagnostic but use a complete Rust tree instead of recovery.
            if dialect == Some(dialect::Dialect::Rattle) {
                if let Some(rust) = rattle::plain_rust(&masked) {
                    parsed.failures.push(diagnostic(
                        path,
                        "E_PARSE_ERROR",
                        syntax_errors(root, src, line_offset),
                    ));
                    initial = Some(rust);
                    continue;
                }
            } else if let Some(changed) = dialect.and_then(|d| d.project(src, masked.to_mut())) {
                dialect_valid = true;
                if changed {
                    continue;
                }
            }
        }
        if pass < 4 && js && root.has_error() && mask::jsx(root, masked.to_mut()) {
            continue;
        }
        if pass < 4 && lang == Language::Kotlin && mask::kotlin_lost(root, masked.to_mut()) {
            continue;
        }
        // An annotation can also be a clean but misleading declarator.
        if pass == 0
            && lang == Language::ObjectiveC
            && objc::declarations::project(root, masked.to_mut(), &mut objc_suffixes)
        {
            continue;
        }
        if pass < 4 && lang == Language::ObjectiveC && root.has_error() {
            let types = c_family::macros::type_arguments(root, &masked, grammar, None);
            if !types.is_empty() {
                c_family::macros::apply(masked.to_mut(), &types);
                continue;
            }
        }
        // TypeScript's declaration mask can hide a real loader followed by
        // a property access, e.g. import("./part").then(...). Only the
        // original tree can establish the scope of such a call.
        parsed.import_sites = if lang == Language::TypeScript && *masked != *src {
            match parser.parse(src) {
                Some(raw) => {
                    let original = unsafe { ts_tree_root_node(raw.0) };
                    import_context::collect(original, src, lang)
                }
                None => {
                    parsed.failures.push(diagnostic(
                        path,
                        "E_PARSE_TIMEOUT",
                        "tree-sitter parse exceeded 5s while recovering import sites".into(),
                    ));
                    import_context::collect(root, src, lang)
                }
            }
        } else {
            import_context::collect(root, src, lang)
        };
        // Lua identifier nodes can include preceding whitespace. In Luau
        // that span can cover an erased annotation on the previous line.
        let module_src = if lang == Language::Lua { &*masked } else { src };
        if lang == Language::Scala {
            let (sites, declarations) = call_sites::scala::collect(root, src);
            parsed.call_exclusions = sites;
            parsed.scala = Some(declarations);
        } else if let ParseMode::Scip { cached } = mode {
            parsed.call_exclusions = call_sites::scip_exclusions(root, src, lang, clean);
            if cached {
                parsed.module_sites =
                    module_sites::collect_with_lua_exports(root, module_src, lang, path, None);
                return parsed;
            }
        } else {
            parsed.call_exclusions = call_sites::native_exclusions(root, src, lang, clean);
        }
        if mode == ParseMode::Exclusions {
            return parsed;
        }
        // A single retry supplies declaration rows only. Keep using
        // the original tree for diagnostics and file-wide sites, including
        // any imports or calls inside the masked gap.
        let mut retry = if let Some(micros) = retry_micros.filter(|_| root.has_error()) {
            // Preserve Rust's earlier position-preserving macro projection.
            let input = if lang == Language::Rust {
                &*masked
            } else {
                src
            };
            reparse::declarations(&mut parser, root, src, input, lang, micros).unwrap_or_else(
                |()| {
                    parsed.recovery_timed_out = true;
                    let mut failure = diagnostic(
                        path,
                        "E_PARSE_TIMEOUT",
                        "tree-sitter exhausted the remaining parse budget during declaration recovery".into(),
                    );
                    failure.effect_on_semantic_completeness =
                        "original declarations retained, later declarations may be missing".into();
                    parsed.failures.push(failure);
                    None
                },
            )
        } else {
            None
        };
        let mut out = match lang {
            Language::Go | Language::TypeScript | Language::JavaScript => {
                visit(root, src, lang as u32, inline, LIMIT, &AtomicU32::new(0))
            }
            Language::Proto => proto::walk(root, src),
            Language::Hcl => hcl::walk(root, src),
            Language::Python | Language::Rust => retry.as_mut().map_or_else(
                || secondary::walk(root, src, lang),
                |r| std::mem::take(&mut r.declarations),
            ),
            Language::Bash
            | Language::Ruby
            | Language::ObjectiveC
            | Language::Perl
            | Language::Yaml => secondary::walk(root, src, lang),
            _ => {
                if lang == Language::CSharp {
                    // Cache a negative result too. A missing entry means
                    // declarations were restored from a symbols-only cache.
                    parsed.bare_calls = Some(Box::new(bare_calls::Facts::new(root.has_error())));
                }
                extra::walk(
                    root,
                    src,
                    lang,
                    parsed.bare_calls.as_deref_mut().filter(|f| !f.unreadable),
                )
            }
        };
        if lang == Language::ObjectiveC
            && !objc::declarations::members(&mut out, &masked)
            && !root.has_error()
        {
            parsed.failures.push(diagnostic(
                path,
                "E_PARSE_ERROR",
                "unreadable Objective-C member declaration".into(),
            ));
        }
        let (lua_owners, lua_exports) = (lang == Language::Lua)
            .then(|| extra::lua::modules(root, module_src, Some(&mut out)))
            .unzip();
        parsed.module_sites =
            module_sites::collect_with_lua_exports(root, module_src, lang, path, lua_exports);
        parsed.entities = out
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mut e = metadata(row, &out.names, src);
                e.recovered = retry.as_ref().is_some_and(|r| r.added[i]);
                if let Some(owners) = &lua_owners {
                    e.lua_owner = owners.get(&row.node.end()).copied();
                }
                extra::adjust(row, src, lang, e, out.elements.get(&i).copied())
            })
            .collect();
        for (row, entity) in out.rows.iter().zip(&mut parsed.entities) {
            if lang == Language::ObjectiveC {
                objc::declarations::signature(row.node, entity, src, &masked, &objc_suffixes);
            }
            if lang == Language::Python {
                wrapper::extend(entity, row.node, src);
            }
            if matches!(
                lang,
                Language::Python
                    | Language::JavaScript
                    | Language::TypeScript
                    | Language::Kotlin
                    | Language::Php
            ) {
                secrets::redact_defaults(row.node, src, entity);
                secrets::redact_decorators(row.node, src, entity);
            }
            if matches!(row.kind, Kind::Function | Kind::Method) {
                entity.parameter_names = if js {
                    Some(js_parameters::names(row, src))
                } else {
                    parameter_names(row.node, src)
                };
                entity.signature_types = signature_types(row.node, src);
                entity.test_marker = test_markers::marked(row.node, src, lang);
            }
        }
        blocks::entities(root, src, lang, &mut parsed.entities);
        if lang == Language::Python {
            python_fields::entities(root, src, &out, &mut parsed.entities);
        }
        if dialect == Some(dialect::Dialect::Rattle) && pass == 0 {
            rattle::declarations(root, src, path, &mut parsed);
        }
        if line_offset > 0 {
            let bytes = src
                .split_inclusive(|&b| b == b'\n')
                .take(line_offset)
                .map(<[u8]>::len)
                .sum();
            for entity in &mut parsed.entities {
                entity.start_line = entity.start_line.saturating_sub(line_offset);
                {
                    entity.name_line = entity.name_line.saturating_sub(line_offset);
                }
                entity.end_line = entity.end_line.saturating_sub(line_offset);
                entity.source_start_byte = entity.source_start_byte.saturating_sub(bytes);
                entity.source_end_byte = entity.source_end_byte.saturating_sub(bytes);
            }
        }
        if js {
            let declared = parsed.entities.len();
            recovery::supplement(path, src, &mut parsed.entities);
            if parsed.entities.len() > declared {
                secrets::redact_supplemented(root, src, &mut parsed.entities[declared..]);
            }
            if inline
                || src.windows(6).any(|s| s == b"export")
                    && (src.windows(7).any(|s| s == b"default")
                        || src.windows(11).any(|s| s == b"defineStore")
                        || src.windows(3).any(|s| s == b"vue")
                        || src.windows(5).any(|s| s == b"pinia"))
            {
                vue::declarations(root, src, inline, &mut parsed.entities);
            }
        }
        if lang == Language::ObjectiveC {
            recovery::objc_methods(src, &mut parsed.entities)
        }
        if lang == Language::Php {
            parsed.namespace_sites = Some(Box::new(namespaces::php(
                root,
                src,
                Some(&mut parsed.entities),
            )));
        }
        if lang == Language::Php && parsed.entities.iter().any(|e| e.kind == "namespace") {
            parsed.entities.sort_by_key(|e| e.source_start_byte);
        } else {
            parsed.entities.sort_by(|a, b| {
                a.relation_start()
                    .cmp(&b.relation_start())
                    .then_with(|| a.name.cmp(&b.name))
            });
        }
        if root.has_error()
            && !(lang == Language::Kotlin
                && !out.exceeded
                && reparse::kotlin_member_separators(&mut parser, root, &masked))
        {
            let mut detail = syntax_errors(root, src, line_offset);
            if let Some(d) = dialect.filter(|_| dialect_valid) {
                detail.push_str(&format!(
                    "; the file is valid {}, but a construct could not be mapped onto the {} grammar",
                    d.name(),
                    d.base()
                ));
            }
            if out.exceeded {
                detail.push_str(&format!("; AST nesting also exceeded the {LIMIT}-level walk limit, so declarations nested deeper than that were not extracted"))
            } else if lang == Language::Go {
                if let Some(lost) = go_gap::check(src, &out) {
                    detail.push_str(&go_gap::detail(&lost));
                    if lost.is_empty() {
                        parsed
                            .warnings
                            .push(diagnostic(path, "W_GO_GRAMMAR_GAP", detail));
                        break;
                    }
                }
            }
            parsed
                .failures
                .push(diagnostic(path, "E_PARSE_ERROR", detail));
        } else if out.exceeded {
            parsed.failures.push(diagnostic(path,"E_PARSE_DEPTH_EXCEEDED",format!("AST nesting exceeded the {LIMIT}-level walk limit; declarations nested deeper than that were not extracted")));
        }
        if let Some(keep) = keep.filter(|_| clean) {
            *keep = Some(tree);
        }
        break;
    }
    parsed
}

pub fn parse_proto(path: &str, src: &[u8]) -> Parsed {
    proto::parse(path, src)
}

#[cfg(test)]
#[path = "syntax/tests.rs"]
mod language_tests;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn lookup<'a>(parsed: &'a Parsed, kind: &str, name: &str) -> &'a Entity {
        parsed
            .entities
            .iter()
            .find(|e| e.kind == kind && e.name == name)
            .unwrap_or_else(|| panic!("missing {kind} {name} in {parsed:?}"))
    }

    #[test]
    fn go_field_and_method_metadata() {
        let src = b"package p\ntype T struct { A, B []int }\nfunc (t *T) F(\n x int,\n) {}\n";
        let parsed = parse("f.go", "Go", src);
        assert!(parsed.failures.is_empty());
        let field = lookup(&parsed, "field", "T.B");
        assert_eq!(field.signature, "B []int");
        assert_eq!(field.body_hash, hash("[]int"));
        let method = lookup(&parsed, "method", "T.F");
        assert_eq!(method.signature, "func (t *T) F( x int, )");
        assert_eq!((method.start_line, method.end_line), (3, 5));
        assert_eq!(
            &src[method.source_start_byte..method.source_end_byte],
            b"func (t *T) F(\n x int,\n) {}"
        );
    }

    #[test]
    fn javascript_supplement_and_binding_collapse() {
        let src=b"export const a = () => 1;\nFoo.prototype.run = function() {\n  a();\n};\nexport default value => value;\n";
        let parsed = parse("runner.test.js", "JavaScript", src);
        assert_eq!(parsed.entities.iter().filter(|e| e.name == "a").count(), 1);
        assert_eq!(lookup(&parsed, "function", "a").signature, "a = () =>");
        assert_eq!(lookup(&parsed, "method", "Foo.prototype.run").end_line, 4);
        assert_eq!(lookup(&parsed, "function", "runner").start_line, 5);
    }

    #[test]
    fn computed_typescript_name_lines() {
        let src =
            b"class C {\n [Property.OWNER]?: string;\n [Symbol.iterator]: () => Iterator<T> = getIterator();\n [key]: string;\n}";
        let parsed = parse("f.ts", "TypeScript", src);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert_eq!(lookup(&parsed, "field", "C.[Property.OWNER]").name_line, 0);
        assert_eq!(lookup(&parsed, "field", "C.[Symbol.iterator]").name_line, 0);
        assert_eq!(lookup(&parsed, "field", "C.[key]").name_line, 4);
    }

    #[test]
    fn typed_default_export_and_masking_preserve_offsets() {
        let src=b"export type * from './m';\nexport default function(): { x: number } {\n return {x: 2};\n}\n";
        let parsed = parse("main.ts", "TypeScript", src);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let e = lookup(&parsed, "function", "main");
        assert_eq!((e.start_line, e.end_line), (2, 4));
        assert_eq!(
            e.body_hash,
            hash("export default function(): { x: number } { return {x: 2}; }")
        );
    }

    #[test]
    fn python_local_and_overload() {
        let src=b"class C:\n  @typing.overload\n  def f(self): ...\n  def f(self):\n    def nested(): pass\n";
        let parsed = parse("m.py", "Python", src);
        assert_eq!(
            parsed.entities.iter().filter(|e| e.name == "C.f").count(),
            1
        );
        assert!(lookup(&parsed, "function", "C.f.nested").local);
    }

    #[test]
    fn rust_item_wrappers_and_shell_offsets() {
        let src = b"cfg_unix! { impl Foo { fn run(&self) {} } }\n";
        let parsed = parse("m.rs", "Rust", src);
        assert_eq!(
            lookup(&parsed, "method", "Foo.run").signature,
            "fn run(&self)"
        );
        let src = b"echo \"${arg:$i:1}\"\nf() { echo ok; }\n";
        let parsed = parse("m.sh", "Bash", src);
        assert!(parsed.failures.is_empty());
        assert_eq!(lookup(&parsed, "function", "f").start_line, 2);
    }

    #[test]
    fn supplemental_grammars_preserve_scope() {
        let perl = parse("f.pm", "Perl", b"package P { sub run { return 1; } }\n");
        assert_eq!(lookup(&perl, "function", "P.run").signature, "sub run");
        let ruby = parse(
            "f.rb",
            "Ruby",
            b"module M\n  class C\n    def run(x)\n      x\n    end\n  end\nend\n",
        );
        assert_eq!(lookup(&ruby, "method", "C.run").start_line, 3);
        let objc=parse("f.m","Objective-C", b"NS_ASSUME_NONNULL_BEGIN\n@implementation C\n- (int)run { return 1; }\n@end\nNS_ASSUME_NONNULL_END\n");
        assert!(objc.failures.is_empty(), "{objc:?}");
        assert_eq!(lookup(&objc, "method", "C.run").start_line, 3);
    }

    #[test]
    fn parse_error_includes_visible_source() {
        let parsed = parse("bad.ts", "TypeScript", b"const x = ;\n");
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert!(parsed.failures[0].detail.contains("at line 1 column "));
    }
}
