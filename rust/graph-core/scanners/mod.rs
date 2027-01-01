// Overlay only the pinned external scanners. Keep the module cache read-only
// and compile each copy against its own grammar's parser.h.
use std::{env, fs, path::Path};

fn replace(src: &mut String, start: &str, end: &str, body: &str) {
    let a = src
        .find(start)
        .unwrap_or_else(|| panic!("missing scanner anchor {start}"));
    let b = src[a..]
        .find(end)
        .unwrap_or_else(|| panic!("missing scanner anchor {end}"));
    src.replace_range(a..a + b, body);
}

fn ruby(mut src: String) -> String {
    src = src
        .replace("typedef Array(char) String;", include_str!("words.h"))
        .replace("String word;", "uint32_t word;")
        .replace(
            "Array(Heredoc) open_heredocs;",
            "Array(Heredoc) open_heredocs; Words words;",
        );
    replace(
        &mut src,
        "static inline void reset(",
        "static inline unsigned serialize(",
        "",
    );
    replace(
        &mut src,
        "    buffer[size++] = (char)scanner->open_heredocs.size;",
        "static inline bool scan_whitespace",
        include_str!("ruby_state.h"),
    );
    replace(
        &mut src,
        "static inline void scan_heredoc_word",
        "static inline bool scan_short_interpolation",
        include_str!("ruby_word.h"),
    );
    replace(
        &mut src,
        "static inline bool scan_heredoc_content",
        "static inline bool scan_literal_content",
        include_str!("ruby_content.h"),
    );
    src = src.replace(
        "scan_heredoc_content(scanner, lexer)",
        "scan_heredoc_content(scanner, lexer, valid_symbols)",
    );
    replace(
        &mut src,
        "            scan_heredoc_word(lexer",
        "            lexer->result_symbol = HEREDOC_START;",
        r#"            if (!scan_heredoc_word(scanner, lexer, &heredoc)) return false;
            // Queue siblings in declaration order, before a suspended parent.
            uint32_t i = 0;
            while (i < scanner->open_heredocs.size && !scanner->open_heredocs.contents[i].started) i++;
            array_insert(&scanner->open_heredocs, i, heredoc);
"#,
    );
    replace(
        &mut src,
        "    for (uint32_t i = 0; i < scanner->open_heredocs.size; i++) {\n        array_delete",
        "    array_delete(&scanner->open_heredocs);",
        "    free_words(&scanner->words);\n",
    );
    src
}

fn hcl(mut src: String) -> String {
    replace(
        &mut src,
        "#define VEC_POP",
        "enum TokenType",
        r#"#include "../array.h"
#define VEC_POP(vec) ((vec).len--)
#define VEC_BACK(vec) ((vec).data[(vec).len - 1])
"#,
    );
    replace(
        &mut src,
        "typedef struct {\n    uint32_t cap;",
        "static inline bool accept_inplace",
        &format!(
            "{}\n{}",
            include_str!("words.h"),
            include_str!("hcl_state.h")
        ),
    );
    replace(
        &mut src,
        "    for (int i = 0; i < scanner->context_stack.len;",
        "    free(scanner);",
        "    free_words(&scanner->words);\n    free(scanner->context_stack.data);\n",
    );
    src.replace("ctx.heredoc_identifier = string_new();", "ctx.heredoc_identifier = 0;")
        .replace("String identifier = string_new();", "Word identifier = array_new();")
        .replace("STRING_PUSH(identifier, lexer->lookahead);", "array_push(&identifier, lexer->lookahead);")
        .replace("ctx.heredoc_identifier = identifier;", "ctx.heredoc_identifier = scanner->words.size; array_push(&scanner->words, identifier);")
        .replace("String expected_identifier = VEC_BACK(scanner->context_stack).heredoc_identifier;", "Word expected_identifier = *array_get(&scanner->words, VEC_BACK(scanner->context_stack).heredoc_identifier);")
        .replace("expected_identifier.len", "expected_identifier.size")
        .replace("expected_identifier.data", "expected_identifier.contents")
}

pub fn compile(dir: &Path, grammar: &str) -> bool {
    let name = match grammar {
        "typescript/typescript" => "typescript",
        "typescript/tsx" => "tsx",
        "ruby" | "javascript" | "hcl" => grammar,
        _ => return false,
    };
    let source = fs::read_to_string(dir.join("scanner.c"))
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .replace("\r\n", "\n");
    let source = match name {
        "ruby" => ruby(source),
        "hcl" => hcl(source),
        _ => format!(
            r#"
#define tree_sitter_{name}_external_scanner_scan original_{name}_scan
{source}
#undef tree_sitter_{name}_external_scanner_scan
{}
bool tree_sitter_{name}_external_scanner_scan(void *p, TSLexer *lexer, const bool *valid) {{
    if (valid[REGEX_PATTERN] && lexer->lookahead == '[') return unfinished_class(lexer);
    return original_{name}_scan(p, lexer, valid);
}}
"#,
            include_str!("regex.h")
        ),
    };
    let out = env::var_os("OUT_DIR").unwrap_or_default();
    let path = Path::new(&out).join(format!("{name}_scanner.c"));
    fs::write(&path, source).unwrap_or_else(|e| panic!("{name}: {e}"));
    cc::Build::new()
        .include(dir)
        .warnings(false)
        .flag_if_supported("-std=gnu11")
        .opt_level(2)
        .file(path)
        .compile(&format!("{name}_scanner"));
    true
}
