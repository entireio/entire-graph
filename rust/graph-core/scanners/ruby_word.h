static bool word_char(int32_t c) {
    return c == '_' || c >= 128 || iswalnum(c);
}

// The worker first parses ambiguous operands as shifts to identify local
// receivers. A second parse needs only a byte-indexed decision per opener.
// Each disposable worker enters one parser at a time.
extern uint32_t graph_lexer_byte(const void *);
static const uint8_t *local_shifts;
static bool saw_quote;

void graph_ruby_start(const uint8_t *shifts) {
    local_shifts = shifts;
    saw_quote = false;
}

bool graph_ruby_needs_replay(void) { return saw_quote; }

static bool scan_heredoc_word(Scanner *scanner, TSLexer *lexer, Heredoc *heredoc) {
    Word word = array_new();
    int32_t quote = lexer->lookahead;
    if (quote == '\'' || quote == '"' || quote == '`') {
        if (!heredoc->end_word_indentation_allowed) {
            saw_quote = true;
            if (!local_shifts || local_shifts[graph_lexer_byte(lexer)]) return false;
        }
        advance(lexer);
        while (lexer->lookahead != quote) {
            if (lexer->eof(lexer) || lexer->lookahead == '\n' || lexer->lookahead == '\r') {
                array_delete(&word);
                return false;
            }
            array_push(&word, lexer->lookahead);
            advance(lexer);
        }
        advance(lexer);
    } else {
        if (!word_char(lexer->lookahead)) return false;
        while (word_char(lexer->lookahead)) {
            array_push(&word, lexer->lookahead);
            advance(lexer);
        }
    }
    heredoc->word = scanner->words.size;
    heredoc->allows_interpolation = quote != '\'';
    array_push(&scanner->words, word);
    return true;
}
