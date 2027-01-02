static bool word_char(int32_t c) {
    return c == '_' || c >= 128 || iswalnum(c);
}

// The single-threaded worker installs these for one file. Only the
// replay reports literal spans, leaving interpolation expressions live.
extern uint32_t graph_lexer_byte(const void *);
static void *ruby_data;
static bool (*ruby_shift)(void *, uint32_t);
static void (*ruby_content)(void *, uint32_t, uint32_t);

void graph_ruby_start(void *data, bool (*shift)(void *, uint32_t),
                      void (*content)(void *, uint32_t, uint32_t)) {
    ruby_data = data;
    ruby_shift = shift;
    ruby_content = content;
}

static bool scan_heredoc_word(Scanner *scanner, TSLexer *lexer, Heredoc *heredoc) {
    Word word = array_new();
    int32_t quote = lexer->lookahead;
    if (quote == '\'' || quote == '"' || quote == '`') {
        if (!heredoc->end_word_indentation_allowed && ruby_shift &&
            ruby_shift(ruby_data, graph_lexer_byte(lexer))) return false;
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
