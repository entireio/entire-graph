//! Own the parser and tree locally. Only native Tree-sitter and its pinned
//! grammars are external. The AST walk is shared with the overlay experiment.
include!("../../rust-production/src/syntax.rs");
use crate::model::*;
mod mask;
mod proto;
mod recovery;
#[path = "routes.rs"]
pub(crate) mod registrations;
mod secondary;

const LIMIT: u32 = 5000;
const TIMEOUT_MICROS: u64 = 5_000_000;

#[repr(C)]
struct Point {
    row: u32,
    column: u32,
}

extern "C" {
    fn tree_sitter_yaml() -> *const c_void;
    fn tree_sitter_proto() -> *const c_void;
    fn tree_sitter_bash() -> *const c_void;
    fn tree_sitter_python() -> *const c_void;
    fn tree_sitter_rust() -> *const c_void;
    fn tree_sitter_ruby() -> *const c_void;
    fn tree_sitter_perl() -> *const c_void;
    fn tree_sitter_objc() -> *const c_void;
    fn tree_sitter_go() -> *const c_void;
    fn tree_sitter_javascript() -> *const c_void;
    fn tree_sitter_typescript() -> *const c_void;
    fn tree_sitter_tsx() -> *const c_void;
    fn ts_parser_new() -> *mut c_void;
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
struct Tree(*mut c_void);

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
        let end = self
            .field(b"body")
            .or_else(|| {
                self.function_value()
                    .and_then(|v| v.field(b"body").or_else(|| v.first_body()))
            })
            .or_else(|| self.first_body())
            .map(Node::start)
            .filter(|&b| b > self.start() && b <= src.len())
            .unwrap_or_else(|| self.end());
        normalize(&String::from_utf8_lossy(&src[self.start()..end]))
            .trim_end_matches(['{', ':', ';', ' ', '\t', '\r', '\n'])
            .trim()
            .to_owned()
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

fn fingerprint(entity: &Entity, block: &str) -> String {
    match block.split_once('\n') {
        Some((_, tail)) => hash(&normalize(tail)),
        None => hash(&normalize(
            &entity.signature.replace(&entity.name, "<name>"),
        )),
    }
}

fn metadata(row: &Row, names: &[u8], src: &[u8]) -> Entity {
    let n = row.node;
    let qualified = &names[row.name..row.name + row.len];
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
        ][row.kind as usize]
            .into(),
        name: String::from_utf8_lossy(qualified).into_owned(),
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
    } else {
        let block = String::from_utf8_lossy(n.text(src));
        entity.signature = n.signature(src);
        entity.body_hash = hash(&normalize(&block));
        entity.fingerprint = if row.flags & METHOD_FIELD != 0 {
            hash(&normalize(&entity.signature))
        } else {
            fingerprint(&entity, &block)
        };
    }
    entity
}

fn diagnostic(path: &str, code: &str, detail: String) -> Diagnostic {
    Diagnostic{
        code:code.into(),detail,file_path:path.into(),severity:"warning".into(),effect_scope:"file".into(),
        effect_on_semantic_completeness:match code{
            "E_PARSE_TIMEOUT"=>"file record emitted but symbol parsing skipped because parser time budget was exceeded",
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
}

pub fn parse(path: &str, language: &str, src: &[u8]) -> Parsed {
    let tsx = path.to_ascii_lowercase().ends_with(".tsx");
    let (lang, grammar) = unsafe {
        match language {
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
                if path.to_ascii_lowercase().ends_with(".jsx") {
                    tree_sitter_tsx()
                } else {
                    tree_sitter_javascript()
                },
            ),
            "Bash" => (Language::Bash, tree_sitter_bash()),
            "Python" => (Language::Python, tree_sitter_python()),
            "Rust" => (Language::Rust, tree_sitter_rust()),
            "Perl" => (Language::Perl, tree_sitter_perl()),
            "Ruby" => (Language::Ruby, tree_sitter_ruby()),
            "Objective-C" => (Language::ObjectiveC, tree_sitter_objc()),
            _ => unreachable!("unexpected language {language}"),
        }
    };
    let masked = match lang {
        Language::TypeScript => std::borrow::Cow::Owned(mask::typescript(src, tsx)),
        Language::Bash => std::borrow::Cow::Owned(mask::bash(src)),
        Language::Rust => std::borrow::Cow::Owned(mask::rust(src)),
        Language::ObjectiveC => std::borrow::Cow::Owned(mask::objc(src)),
        _ => std::borrow::Cow::Borrowed(src),
    };
    parse_masked(path, src, masked, lang, grammar, 0)
}

pub fn validate_yaml(path: &str, src: &[u8], masked: &[u8]) -> Parsed {
    parse_masked(
        path,
        src,
        masked.into(),
        Language::Yaml,
        unsafe { tree_sitter_yaml() },
        0,
    )
}

pub fn validate_protobuf(path: &str, src: &[u8], masked: &[u8], line_offset: usize) -> Parsed {
    parse_masked(
        path,
        src,
        masked.into(),
        Language::Proto,
        unsafe { tree_sitter_proto() },
        line_offset,
    )
}

fn parse_masked(
    path: &str,
    src: &[u8],
    mut masked: std::borrow::Cow<[u8]>,
    lang: Language,
    grammar: *const c_void,
    line_offset: usize,
) -> Parsed {
    let mut parser = Parser::new(grammar);
    let mut parsed = Parsed::default();
    let js = matches!(lang, Language::TypeScript | Language::JavaScript);
    for pass in 0..=4 {
        let Some(tree) = parser.parse(&masked) else {
            parsed.failures.push(diagnostic(
                path,
                "E_PARSE_TIMEOUT",
                "tree-sitter parse exceeded 5s".into(),
            ));
            return parsed;
        };
        // Node and Row are borrowed from this tree. Materialize all data
        // before dropping it, including on each position-preserving retry.
        let root = unsafe { ts_tree_root_node(tree.0) };
        if pass < 4 && js && root.has_error() && mask::jsx(root, masked.to_mut()) {
            continue;
        }
        let out = match lang {
            Language::Go | Language::TypeScript | Language::JavaScript => {
                visit(root, src, lang as u32, LIMIT, &AtomicU32::new(0))
            }
            Language::Proto => proto::walk(root, src),
            _ => secondary::walk(root, src, lang),
        };
        parsed.entities = out
            .rows
            .iter()
            .map(|row| metadata(row, &out.names, src))
            .collect();
        if line_offset > 0 {
            let bytes = src
                .split_inclusive(|&b| b == b'\n')
                .take(line_offset)
                .map(<[u8]>::len)
                .sum();
            for entity in &mut parsed.entities {
                entity.start_line = entity.start_line.saturating_sub(line_offset);
                entity.end_line = entity.end_line.saturating_sub(line_offset);
                entity.source_start_byte = entity.source_start_byte.saturating_sub(bytes);
                entity.source_end_byte = entity.source_end_byte.saturating_sub(bytes);
            }
        }
        if js {
            recovery::supplement(path, src, &mut parsed.entities)
        }
        if lang == Language::ObjectiveC {
            recovery::objc_methods(src, &mut parsed.entities)
        }
        parsed.entities.sort_by(|a, b| {
            a.start_line
                .cmp(&b.start_line)
                .then_with(|| a.name.cmp(&b.name))
        });
        if root.has_error() {
            let mut detail = syntax_errors(root, src, line_offset);
            if out.exceeded {
                detail.push_str(&format!("; AST nesting also exceeded the {LIMIT}-level walk limit, so declarations nested deeper than that were not extracted"))
            }
            parsed
                .failures
                .push(diagnostic(path, "E_PARSE_ERROR", detail));
        } else if out.exceeded {
            parsed.failures.push(diagnostic(path,"E_PARSE_DEPTH_EXCEEDED",format!("AST nesting exceeded the {LIMIT}-level walk limit; declarations nested deeper than that were not extracted")));
        }
        break;
    }
    parsed
}

pub fn parse_proto(path: &str, src: &[u8]) -> Parsed {
    proto::parse(path, src)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(parsed: &'a Parsed, kind: &str, name: &str) -> &'a Entity {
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
