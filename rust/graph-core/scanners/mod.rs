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
    // The edits below assume these exact scanner layouts and token tables.
    // Fail closed on pin changes, including changes outside splice anchors.
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(source.as_bytes());
    if matches!(name, "tsx" | "typescript") {
        let header =
            fs::read_to_string(dir.join("scanner.h")).unwrap_or_else(|e| panic!("{name}: {e}"));
        digest.update(header.replace("\r\n", "\n").as_bytes());
    }
    let expected = match name {
        "ruby" => "872f658b9a8c7ae8721b4a91beb00ace64a7d02f745d670a3159c91265461526",
        "hcl" => "cabba57495dbee3a863bb374e7cda267b95d5b178bba19dcdf5b7941f58f0c3f",
        "javascript" => "f28201ecd6b7fdf471346de4da02998e5e7e69cc37c1472a729f3a1e5befde97",
        "typescript" => "f0ded842bd0ffd5a6b801ac0f2a160f58f1359a2e458c00bf401449d71411bcf",
        "tsx" => "bf599c10558d51bbc588d7a58ad1b77469a90d38d4c9c768d909839127660cc8",
        _ => unreachable!(),
    };
    assert_eq!(
        digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        expected,
        "review changes to {name} scanner"
    );
    let source = match name {
        "ruby" => ruby(source),
        "hcl" => hcl(source),
        _ => format!(
            r#"
#define tree_sitter_{name}_external_scanner_create original_{name}_create
#define tree_sitter_{name}_external_scanner_destroy original_{name}_destroy
#define tree_sitter_{name}_external_scanner_scan original_{name}_scan
{source}
#undef tree_sitter_{name}_external_scanner_scan
#undef tree_sitter_{name}_external_scanner_create
#undef tree_sitter_{name}_external_scanner_destroy
#include "alloc.h"
{}
void *tree_sitter_{name}_external_scanner_create(void) {{ return ts_calloc(1, sizeof(Unclosed)); }}
void tree_sitter_{name}_external_scanner_destroy(void *p) {{ ts_free(p); }}
bool tree_sitter_{name}_external_scanner_scan(void *p, TSLexer *lexer, const bool *valid) {{
    // During error recovery all external tokens are valid.
    if (valid[REGEX_PATTERN] && !(valid[TEMPLATE_CHARS] && valid[AUTOMATIC_SEMICOLON]))
        return unfinished_class(p, lexer);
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
        .include(env::var_os("TREE_SITTER_DIR").expect("grammar runtime"))
        .warnings(false)
        .flag_if_supported("-std=gnu11")
        .opt_level(2)
        .file(path)
        .compile(&format!("{name}_scanner"));
    true
}
