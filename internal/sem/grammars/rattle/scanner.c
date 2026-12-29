// External scanner of tree-sitter-rattle (MIT). Based on tree-sitter-rust's src/scanner.c v0.24.2
// (MIT, Copyright (c) 2017 Maxim Sokolov), with its functions renamed; the Rattle parts are marked
// "Rattle:". See LICENSE and NOTICE.md.

#include "tree_sitter/alloc.h"
// Compile together to share the generated identifier ranges with the lexer.
#include "parser.c"

#include <string.h>
#include <wchar.h>
#include <wctype.h>

// Rattle: the wide-character tests take a wint_t, which is 16 bits where wchar_t is (Windows). A code
// point above U+FFFF would be cut to 16 bits there, so it is decided here instead: it is never a
// digit or a space, and it counts as a letter (as the C library says on a 32-bit wint_t for the
// letters of those planes).
#if WCHAR_MAX > 0xFFFF
static inline bool w_is_digit(int32_t c) { return iswdigit((wint_t)c); }
static inline bool w_is_space(int32_t c) { return iswspace((wint_t)c); }
static inline bool w_is_alpha(int32_t c) { return iswalpha((wint_t)c); }
#else
static inline bool w_is_digit(int32_t c) { return c >= 0 && c <= 0xFFFF && iswdigit((wint_t)c); }
static inline bool w_is_space(int32_t c) { return c >= 0 && c <= 0xFFFF && iswspace((wint_t)c); }
static inline bool w_is_alpha(int32_t c) { return c > 0xFFFF || (c >= 0 && iswalpha((wint_t)c)); }
#endif

enum TokenType {
    STRING_CONTENT,
    STRING_CLOSE,
    RAW_STRING_LITERAL_START,
    RAW_STRING_LITERAL_CONTENT,
    RAW_STRING_LITERAL_END,
    FLOAT_LITERAL,
    BLOCK_OUTER_DOC_MARKER,
    BLOCK_INNER_DOC_MARKER,
    BLOCK_COMMENT_CONTENT,
    LINE_DOC_CONTENT,
    ERROR_SENTINEL,
    // Rattle: the tokens below are added after the Rust ones, in the order of grammar.js externals.
    ANTT_TEXT,
    PIN_KW,
    SAFE_KW,
    ASM_KW,
    ALWAYS_KW,
    CANCELED_KW,
    PANICS_ONLY_IF_KW,
    SPEC_KW,
    TOTAL_IF_KW,
    LOGIC_KW,
    LEVEL_KW,
    DERIVE_KW,
    DO_KW,
    FINALLY_KW,
    ANTT_TEXT_UNCLOSED
};

typedef struct {
    uint8_t opening_hash_count;
} Scanner;

void *tree_sitter_rattle_external_scanner_create() { return ts_calloc(1, sizeof(Scanner)); }

void tree_sitter_rattle_external_scanner_destroy(void *payload) { ts_free((Scanner *)payload); }

unsigned tree_sitter_rattle_external_scanner_serialize(void *payload, char *buffer) {
    Scanner *scanner = (Scanner *)payload;
    buffer[0] = (char)scanner->opening_hash_count;
    return 1;
}

void tree_sitter_rattle_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {
    Scanner *scanner = (Scanner *)payload;
    scanner->opening_hash_count = 0;
    if (length == 1) {
        scanner->opening_hash_count = (uint8_t)buffer[0];
    }
}

static inline bool is_num_char(int32_t c) { return c == '_' || w_is_digit(c); }

static inline void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

static inline void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

static inline bool process_string(TSLexer *lexer) {
    bool has_content = false;
    for (;;) {
        if (lexer->lookahead == '\"' || lexer->lookahead == '\\') {
            break;
        }
        if (lexer->eof(lexer)) {
            return false;
        }
        has_content = true;
        advance(lexer);
    }
    lexer->result_symbol = STRING_CONTENT;
    lexer->mark_end(lexer);
    return has_content;
}

static inline bool scan_raw_string_start(Scanner *scanner, TSLexer *lexer) {
    if (lexer->lookahead == 'b' || lexer->lookahead == 'c') {
        advance(lexer);
    }
    if (lexer->lookahead != 'r') {
        return false;
    }
    advance(lexer);

    uint8_t opening_hash_count = 0;
    while (lexer->lookahead == '#') {
        advance(lexer);
        opening_hash_count++;
    }

    if (lexer->lookahead != '"') {
        return false;
    }
    advance(lexer);
    scanner->opening_hash_count = opening_hash_count;

    lexer->result_symbol = RAW_STRING_LITERAL_START;
    return true;
}

static inline bool scan_raw_string_content(Scanner *scanner, TSLexer *lexer) {
    for (;;) {
        if (lexer->eof(lexer)) {
            return false;
        }
        if (lexer->lookahead == '"') {
            lexer->mark_end(lexer);
            advance(lexer);
            unsigned hash_count = 0;
            while (lexer->lookahead == '#' && hash_count < scanner->opening_hash_count) {
                advance(lexer);
                hash_count++;
            }
            if (hash_count == scanner->opening_hash_count) {
                lexer->result_symbol = RAW_STRING_LITERAL_CONTENT;
                return true;
            }
        } else {
            advance(lexer);
        }
    }
}

static inline bool scan_raw_string_end(Scanner *scanner, TSLexer *lexer) {
    advance(lexer);
    for (unsigned i = 0; i < scanner->opening_hash_count; i++) {
        advance(lexer);
    }
    lexer->result_symbol = RAW_STRING_LITERAL_END;
    return true;
}

static inline bool process_float_literal(TSLexer *lexer) {
    lexer->result_symbol = FLOAT_LITERAL;

    advance(lexer);
    while (is_num_char(lexer->lookahead)) {
        advance(lexer);
    }

    bool has_fraction = false, has_exponent = false;

    if (lexer->lookahead == '.') {
        has_fraction = true;
        advance(lexer);
        if (w_is_alpha(lexer->lookahead)) {
            // The dot is followed by a letter: 1.max(2) => not a float but an integer
            return false;
        }

        if (lexer->lookahead == '.') {
            return false;
        }
        while (is_num_char(lexer->lookahead)) {
            advance(lexer);
        }
    }

    lexer->mark_end(lexer);

    if (lexer->lookahead == 'e' || lexer->lookahead == 'E') {
        has_exponent = true;
        advance(lexer);
        if (lexer->lookahead == '+' || lexer->lookahead == '-') {
            advance(lexer);
        }
        if (!is_num_char(lexer->lookahead)) {
            return true;
        }
        advance(lexer);
        while (is_num_char(lexer->lookahead)) {
            advance(lexer);
        }

        lexer->mark_end(lexer);
    }

    if (!has_exponent && !has_fraction) {
        return false;
    }

    if (lexer->lookahead != 'u' && lexer->lookahead != 'i' && lexer->lookahead != 'f') {
        return true;
    }
    advance(lexer);
    if (!w_is_digit(lexer->lookahead)) {
        return true;
    }

    while (w_is_digit(lexer->lookahead)) {
        advance(lexer);
    }

    lexer->mark_end(lexer);
    return true;
}

static inline bool process_line_doc_content(TSLexer *lexer) {
    lexer->result_symbol = LINE_DOC_CONTENT;
    for (;;) {
        if (lexer->eof(lexer)) {
            return true;
        }
        if (lexer->lookahead == '\n') {
            // Include the newline in the doc content node.
            // Line endings are useful for markdown injection.
            advance(lexer);
            return true;
        }
        advance(lexer);
    }
}

typedef enum {
    LeftForwardSlash,
    LeftAsterisk,
    Continuing,
} BlockCommentState;

typedef struct {
    BlockCommentState state;
    unsigned nestingDepth;
} BlockCommentProcessing;

static inline void process_left_forward_slash(BlockCommentProcessing *processing, char current) {
    if (current == '*') {
        processing->nestingDepth += 1;
    }
    processing->state = Continuing;
};

static inline void process_left_asterisk(BlockCommentProcessing *processing, char current, TSLexer *lexer) {
    if (current == '*') {
        lexer->mark_end(lexer);
        processing->state = LeftAsterisk;
        return;
    }

    if (current == '/') {
        processing->nestingDepth -= 1;
    }

    processing->state = Continuing;
}

static inline void process_continuing(BlockCommentProcessing *processing, char current) {
    switch (current) {
        case '/':
            processing->state = LeftForwardSlash;
            break;
        case '*':
            processing->state = LeftAsterisk;
            break;
    }
}

static inline bool process_block_comment(TSLexer *lexer, const bool *valid_symbols) {
    char first = (char)lexer->lookahead;
    // The first character is stored so we can safely advance inside
    // these if blocks. However, because we only store one, we can only
    // safely advance 1 time. Since there's a chance that an advance could
    // happen in one state, we must advance in all states to ensure that
    // the program ends up in a sane state prior to processing the block
    // comment if need be.
    if (valid_symbols[BLOCK_INNER_DOC_MARKER] && first == '!') {
        lexer->result_symbol = BLOCK_INNER_DOC_MARKER;
        advance(lexer);
        return true;
    }
    if (valid_symbols[BLOCK_OUTER_DOC_MARKER] && first == '*') {
        advance(lexer);
        lexer->mark_end(lexer);
        // If the next token is a / that means that it's an empty block comment.
        if (lexer->lookahead == '/') {
            return false;
        }
        // If the next token is a * that means that this isn't a BLOCK_OUTER_DOC_MARKER
        // as BLOCK_OUTER_DOC_MARKER's only have 2 * not 3 or more.
        if (lexer->lookahead != '*') {
            lexer->result_symbol = BLOCK_OUTER_DOC_MARKER;
            return true;
        }
    } else {
        advance(lexer);
    }

    if (valid_symbols[BLOCK_COMMENT_CONTENT]) {
        BlockCommentProcessing processing = {Continuing, 1};
        // Manually set the current state based on the first character
        switch (first) {
            case '*':
                processing.state = LeftAsterisk;
                if (lexer->lookahead == '/') {
                    // This case can happen in an empty doc block comment
                    // like /*!*/. The comment has no contents, so bail.
                    return false;
                }
                break;
            case '/':
                processing.state = LeftForwardSlash;
                break;
            default:
                processing.state = Continuing;
                break;
        }

        // For the purposes of actually parsing rust code, this
        // is incorrect as it considers an unterminated block comment
        // to be an error. However, for the purposes of syntax highlighting
        // this should be considered successful as otherwise you are not able
        // to syntax highlight a block of code prior to closing the
        // block comment
        while (!lexer->eof(lexer) && processing.nestingDepth != 0) {
            // Set first to the current lookahead as that is the second character
            // as we force an advance in the above code when we are checking if we
            // need to handle a block comment inner or outer doc comment signifier
            // node
            first = (char)lexer->lookahead;
            switch (processing.state) {
                case LeftForwardSlash:
                    process_left_forward_slash(&processing, first);
                    break;
                case LeftAsterisk:
                    process_left_asterisk(&processing, first, lexer);
                    break;
                case Continuing:
                    lexer->mark_end(lexer);
                    process_continuing(&processing, first);
                    break;
                default:
                    break;
            }
            advance(lexer);
            if (first == '/' && processing.nestingDepth != 0) {
                lexer->mark_end(lexer);
            }
        }
        lexer->result_symbol = BLOCK_COMMENT_CONTENT;
        return true;
    }

    return false;
}

// ---- Rattle: AnTT text in braces, kept opaque -------------------------------------------------
// Mirrors rattle/compiler/syntax/specs/AnttText.antt (close_antt): braces do not count inside an
// AnTT comment (`-- ...` at a word start, nested `{- ... -}`), a string ("...", ends at `"` or at a
// newline), an escaped name (« ... », ends at » or a newline) or a byte literal b'x' / b'\n'.
// `{` followed by `-` opens a comment, not a brace. The token is the whole `{ ... }`, braces included.
enum AnttMode { A_GAP, A_WORD, A_BLOCK, A_LINE, A_STRING, A_ESCNAME };

typedef struct {
    enum AnttMode mode;
    unsigned comment_depth;  // nesting below the outermost {- in A_BLOCK
    unsigned depth;          // open code braces
    bool pending_brace;      // saw `{` in code or comment; meaning depends on the next char
    bool pending_dash;       // saw `-`: in Gap it may start `--`; in a comment it may start `-}`
    bool string_escape;      // in a string, the previous char was a backslash
    int lit;                 // b'x' literal recogniser state in Gap: 0 none, 1 after b, 2 after b',
                             // 3 after b'\, 4 after b'x (or b'\n), 5 after the closing quote
    int32_t lit_buf[4];
    int lit_len;
    bool done;
} Antt;

static bool antt_delim(int32_t c) {
    return c == ' ' || c == '\n' || c == '\r' || c == '\t' || c == '(' || c == ')' || c == '{' ||
           c == '}' || c == '.' || c == ';' || c == ',' || c == '@';
}
static bool antt_ends_word(int32_t c) {
    return antt_delim(c) || c == '"' || c == 0x00AB || c == 0x00BB || c == 0x2983 || c == 0x2984;
}
static bool antt_plain(int32_t c) { return c >= ' ' && c <= '~' && c != '\'' && c != '\\'; }
static bool antt_escape(int32_t c) {
    return c == '\\' || c == '"' || c == '\'' || c == 'n' || c == 'r' || c == 't' || c == '0';
}

static void antt_feed(Antt *a, int32_t c);

// A char in code mode (Gap or Word) once pending states are resolved.
static void antt_code_char(Antt *a, int32_t c) {
    if (c == '{') { a->pending_brace = true; return; }
    if (c == '}') {
        if (a->depth == 1) { a->done = true; return; }
        a->depth--;
        a->mode = A_GAP;
        return;
    }
    if (a->mode == A_GAP) {
        if (c == '-') { a->pending_dash = true; return; }
        if (c == 'b') { a->lit = 1; a->lit_len = 0; a->lit_buf[a->lit_len++] = c; return; }
    }
    if (c == '"') { a->mode = A_STRING; a->string_escape = false; return; }
    if (c == 0x00AB) { a->mode = A_ESCNAME; return; }
    if (c == 0x2983 || c == 0x2984) { a->mode = A_GAP; return; }
    if (c == '.') { a->mode = A_WORD; return; }  // `.` then `b'` is a word (spec: step_in_word)
    a->mode = antt_delim(c) ? A_GAP : A_WORD;
}

static void antt_replay_as_word(Antt *a) {
    int n = a->lit_len;
    int32_t buf[4];
    for (int i = 0; i < n; i++) buf[i] = a->lit_buf[i];
    a->lit = 0;
    a->lit_len = 0;
    a->mode = A_WORD;
    for (int i = 1; i < n; i++) antt_feed(a, buf[i]);  // buf[0] is the `b`, a word char
}

static void antt_feed(Antt *a, int32_t c) {
    if (a->done) return;
    switch (a->mode) {
        case A_GAP:
        case A_WORD:
            if (a->pending_brace) {
                a->pending_brace = false;
                if (c == '-') { a->mode = A_BLOCK; a->comment_depth = 0; return; }
                a->depth++;
                a->mode = A_GAP;
            }
            if (a->pending_dash) {
                a->pending_dash = false;
                if (c == '-') { a->mode = A_LINE; return; }
                a->mode = A_WORD;
            }
            if (a->lit) {
                switch (a->lit) {
                    case 1:
                        if (c == '\'') { a->lit = 2; a->lit_buf[a->lit_len++] = c; return; }
                        break;
                    case 2:
                        if (antt_plain(c)) { a->lit = 4; a->lit_buf[a->lit_len++] = c; return; }
                        if (c == '\\') { a->lit = 3; a->lit_buf[a->lit_len++] = c; return; }
                        break;
                    case 3:
                        if (antt_escape(c)) { a->lit = 4; a->lit_buf[a->lit_len++] = c; return; }
                        break;
                    case 4:
                        if (c == '\'') { a->lit = 5; return; }
                        break;
                    case 5:
                        // b'x' closes only if a word ends after it.
                        if (antt_ends_word(c)) { a->lit = 0; a->lit_len = 0; a->mode = A_WORD; antt_code_char(a, c); return; }
                        a->lit_buf[a->lit_len < 4 ? a->lit_len++ : 3] = '\'';
                        break;
                }
                antt_replay_as_word(a);
                antt_feed(a, c);
                return;
            }
            antt_code_char(a, c);
            return;
        case A_BLOCK:
            if (a->pending_brace) {
                a->pending_brace = false;
                if (c == '-') { a->comment_depth++; return; }
            }
            if (a->pending_dash) {
                a->pending_dash = false;
                if (c == '}') {
                    if (a->comment_depth == 0) a->mode = A_GAP; else a->comment_depth--;
                    return;
                }
            }
            if (c == '{') a->pending_brace = true;
            else if (c == '-') a->pending_dash = true;
            return;
        case A_LINE:
            if (c == '\n') a->mode = A_GAP;
            return;
        case A_STRING:
            if (a->string_escape) { a->string_escape = false; if (c != '\n') return; }
            if (c == '\n' || c == '"') { a->mode = A_GAP; return; }
            if (c == '\\') a->string_escape = true;
            return;
        case A_ESCNAME:
            if (c == '\n' || c == 0x00BB) a->mode = A_GAP;
            return;
    }
}

// A line-leading brace may open a nested argument or a block comment.
// Let antt_feed decide. If the text never closes, recover at the first
// line break so later declarations are still available to the parser.
static bool scan_antt_text(TSLexer *lexer) {
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t' || lexer->lookahead == '\n' ||
           lexer->lookahead == '\r') {
        skip(lexer);
    }
    if (lexer->lookahead != '{') return false;
    advance(lexer);
    Antt a = {0};
    a.mode = A_GAP;
    a.depth = 1;
    bool first_line_marked = false;
    // The first `{` is the opener; `{-` right after it would start a comment in AnTT, but the
    // Rattle spec (matched_len) drops the first byte, so `{-` here is a brace and a word `-`.
    while (!lexer->eof(lexer)) {
        int32_t c = lexer->lookahead;
        if (c == '\n' && !first_line_marked) {
            lexer->mark_end(lexer);
            first_line_marked = true;
        }
        advance(lexer);
        antt_feed(&a, c);
        if (a.done) {
            lexer->mark_end(lexer);
            lexer->result_symbol = ANTT_TEXT;
            return true;
        }
    }
    if (first_line_marked) {
        lexer->result_symbol = ANTT_TEXT_UNCLOSED;
        return true;
    }
    return false;
}
// ---- end Rattle ---------------------------------------------------------------------------------

// ---- Rattle: contextual words, decided by looking past the word (the Rust lexer cannot) -------
// Each word is a keyword only where the grammar allows it AND the text after it fits; anywhere
// else it stays a plain identifier. From the Rattle syntax specification:
//   pin     before mut, const, self or a name that is not a keyword:
//           `&pin mut x`, `(pin T)`, `let pin x`                     Grammar/Words.antt at_pin
//   safe    before `fn`/`static`; asm before `fn`                  Grammar/Items.antt at_modifier_word
//   always canceled panics_only_if spec total_if  before `*`, `{` or a name   Internal/Tests.antt at_clause
//   logic, level  before a name                                    Types.antt at_logic, Items.antt at_level
//   derive  before `(`, as the head of a macro rule                docs/MACROS.md
//   do, finally  before `{`                                         Grammar/Expressions.antt do_finally
enum CtxFollow { F_WORD, F_FN_STATIC, F_FN, F_CLAUSE, F_PIN, F_PAREN, F_BRACE };
typedef struct { const char *word; enum TokenType token; enum CtxFollow follow; } CtxWord;
static const CtxWord CTX_WORDS[] = {
    {"pin", PIN_KW, F_PIN},          {"safe", SAFE_KW, F_FN_STATIC},  {"asm", ASM_KW, F_FN},
    {"always", ALWAYS_KW, F_CLAUSE}, {"canceled", CANCELED_KW, F_CLAUSE},
    {"panics_only_if", PANICS_ONLY_IF_KW, F_CLAUSE},                  {"spec", SPEC_KW, F_CLAUSE},
    {"total_if", TOTAL_IF_KW, F_CLAUSE}, {"logic", LOGIC_KW, F_WORD}, {"level", LEVEL_KW, F_WORD},
    {"derive", DERIVE_KW, F_PAREN},  {"do", DO_KW, F_BRACE},          {"finally", FINALLY_KW, F_BRACE},
};
#define CTX_COUNT (sizeof CTX_WORDS / sizeof CTX_WORDS[0])

// Words that end a pattern or start other code: after `pin` they keep `pin` a plain name
// (`for pin in pins`, `pin if ready =>`). `mut`, `const` and `self` are not in the list.
static const char *const PIN_STOP_WORDS[] = {
    "as",    "async",  "await",  "break", "continue", "crate",  "dyn",   "else",     "ensures",
    "enum",  "extern", "false",  "fn",    "for",      "ghost",  "if",    "impl",     "in",
    "let",   "loop",   "match",  "mod",   "move",     "pub",    "ref",   "requires", "return",
    "static", "struct", "super", "trait", "true",     "type",   "unsafe", "use",     "where",
    "while", "yield",
};
#define PIN_STOP_COUNT (sizeof PIN_STOP_WORDS / sizeof PIN_STOP_WORDS[0])

// The pinned Rust identifier rule includes '_' in both XID sets.
static bool ctx_ident_start(int32_t c) {
    const TSCharacterRange *ranges = sym_identifier_character_set_1;
    return set_contains(ranges, sizeof sym_identifier_character_set_1 / sizeof *ranges, c);
}

static bool ctx_ident_continue(int32_t c) {
    const TSCharacterRange *ranges = sym_identifier_character_set_3;
    return set_contains(ranges, sizeof sym_identifier_character_set_3 / sizeof *ranges, c);
}

static bool ctx_any_valid(const bool *valid_symbols) {
    for (unsigned i = 0; i < CTX_COUNT; i++) if (valid_symbols[CTX_WORDS[i].token]) return true;
    return false;
}

// Only ASCII words can match a keyword. A Unicode continuation makes the
// entire candidate a name (e.g. ifα), even when the prefix is a keyword.
static bool ctx_read_word(TSLexer *lexer, char *buf, unsigned size) {
    unsigned n = 0;
    while (ctx_ident_continue(lexer->lookahead)) {
        if (lexer->lookahead > 0x7f || n + 1 >= size) return false;
        buf[n++] = (char)lexer->lookahead;
        advance(lexer);
    }
    buf[n] = 0;
    return true;
}

// Look past Rust extras without moving the keyword's marked end. The parser
// still reads each comment separately, including nested block comments.
static bool ctx_skip_trivia(TSLexer *lexer) {
    for (;;) {
        while (w_is_space(lexer->lookahead)) advance(lexer);
        if (lexer->lookahead != '/') return true;
        advance(lexer);
        if (lexer->lookahead == '/') {
            while (!lexer->eof(lexer) && lexer->lookahead != '\n') advance(lexer);
            continue;
        }
        if (lexer->lookahead != '*') return false;
        advance(lexer);
        unsigned depth = 1;
        while (depth != 0) {
            if (lexer->eof(lexer)) return false;
            int32_t c = lexer->lookahead;
            advance(lexer);
            if (c == '/' && lexer->lookahead == '*') {
                advance(lexer);
                depth++;
            } else if (c == '*' && lexer->lookahead == '/') {
                advance(lexer);
                depth--;
            }
        }
    }
}

// 0: not a contextual word (only whitespace consumed), 1: matched, 2: a word was consumed, no match.
static int scan_contextual(TSLexer *lexer, const bool *valid_symbols) {
    while (w_is_space(lexer->lookahead)) skip(lexer);
    int32_t c = lexer->lookahead;
    // `c"..."` / `cr"..."` / `b..`/`r..` belong to the raw string scanner.
    if ((c == 'c' || c == 'b' || c == 'r') && valid_symbols[RAW_STRING_LITERAL_START]) return 0;
    bool start = false;
    for (unsigned i = 0; i < CTX_COUNT; i++) {
        if (valid_symbols[CTX_WORDS[i].token] && CTX_WORDS[i].word[0] == c) start = true;
    }
    if (!start) return 0;
    char buf[32];
    if (!ctx_read_word(lexer, buf, sizeof buf)) return 2;
    const CtxWord *hit = NULL;
    for (unsigned i = 0; i < CTX_COUNT; i++) {
        if (valid_symbols[CTX_WORDS[i].token] && strcmp(buf, CTX_WORDS[i].word) == 0) hit = &CTX_WORDS[i];
    }
    if (!hit) return 2;
    lexer->mark_end(lexer);
    if (!ctx_skip_trivia(lexer)) return 2;
    int32_t f = lexer->lookahead;
    bool ok = false;
    switch (hit->follow) {
        case F_PAREN:
            ok = f == '(';
            break;
        case F_BRACE:
            ok = f == '{';
            break;
        case F_CLAUSE:
            ok = f == '*' || f == '{' || ctx_ident_start(f);
            break;
        case F_WORD:
            ok = ctx_ident_start(f);
            break;
        case F_PIN:
            if (ctx_ident_start(f)) {
                char next[16];
                ok = true;
                if (ctx_read_word(lexer, next, sizeof next)) {
                    for (unsigned i = 0; i < PIN_STOP_COUNT; i++) {
                        if (strcmp(next, PIN_STOP_WORDS[i]) == 0) ok = false;
                    }
                }
            }
            break;
        case F_FN:
        case F_FN_STATIC:
            if (ctx_ident_start(f)) {
                char next[8];
                ok = ctx_read_word(lexer, next, sizeof next) &&
                     (strcmp(next, "fn") == 0 || (hit->follow == F_FN_STATIC && strcmp(next, "static") == 0));
            }
            break;
    }
    if (!ok) return 2;
    lexer->result_symbol = (TSSymbol)hit->token;
    return 1;
}
// ---- end Rattle contextual words ----------------------------------------------------------------

bool tree_sitter_rattle_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
    // The documentation states that if the lexical analysis fails for some reason
    // they will mark every state as valid and pass it to the external scanner
    // However, we can't do anything to help them recover in that case so we
    // should just fail.
    /*
      link: https://tree-sitter.github.io/tree-sitter/creating-parsers#external-scanners
      If a syntax error is encountered during regular parsing, Tree-sitter’s
      first action during error recovery will be to call the external scanner’s
      scan function with all tokens marked valid. The scanner should detect this
      case and handle it appropriately. One simple method of detection is to add
      an unused token to the end of the externals array, for example

      externals: $ => [$.token1, $.token2, $.error_sentinel],

      then check whether that token is marked valid to determine whether
      Tree-sitter is in error correction mode.
    */
    if (valid_symbols[ERROR_SENTINEL]) {
        return false;
    }

    Scanner *scanner = (Scanner *)payload;

    if (valid_symbols[ANTT_TEXT]) {
        return scan_antt_text(lexer);
    }

    if (ctx_any_valid(valid_symbols)) {
        int r = scan_contextual(lexer, valid_symbols);
        if (r == 1) return true;
        if (r == 2) return false;
    }

    if (valid_symbols[BLOCK_COMMENT_CONTENT] || valid_symbols[BLOCK_INNER_DOC_MARKER] ||
        valid_symbols[BLOCK_OUTER_DOC_MARKER]) {
        return process_block_comment(lexer, valid_symbols);
    }

    if (valid_symbols[STRING_CONTENT] && !valid_symbols[FLOAT_LITERAL]) {
        if (process_string(lexer)) return true;
        // process_string returns false when the next char is '"' or '\' (no
        // content to emit). Fall through so STRING_CLOSE can consume the '"'.
    }

    if (valid_symbols[STRING_CLOSE] && lexer->lookahead == '"') {
        advance(lexer);
        lexer->result_symbol = STRING_CLOSE;
        lexer->mark_end(lexer);
        return true;
    }

    if (valid_symbols[LINE_DOC_CONTENT]) {
        return process_line_doc_content(lexer);
    }

    while (w_is_space(lexer->lookahead)) {
        skip(lexer);
    }

    if (valid_symbols[RAW_STRING_LITERAL_START] &&
        (lexer->lookahead == 'r' || lexer->lookahead == 'b' || lexer->lookahead == 'c')) {
        return scan_raw_string_start(scanner, lexer);
    }

    if (valid_symbols[RAW_STRING_LITERAL_CONTENT]) {
        return scan_raw_string_content(scanner, lexer);
    }

    if (valid_symbols[RAW_STRING_LITERAL_END] && lexer->lookahead == '"') {
        return scan_raw_string_end(scanner, lexer);
    }

    if (valid_symbols[FLOAT_LITERAL] && w_is_digit(lexer->lookahead)) {
        return process_float_literal(lexer);
    }

    return false;
}
