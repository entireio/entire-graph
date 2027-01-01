extern uint32_t graph_lexer_column(const void *);

// Indentation may precede a quoted word whose own first characters are
// spaces or tabs. Match that required suffix of the indentation exactly.
static bool at_terminator(TSLexer *lexer, const Word *word, bool indented) {
    uint32_t i = 0;
    if (indented) {
        while (i < word->size && (word->contents[i] == ' ' || word->contents[i] == '\t')) i++;
        Word tail = array_new();
        uint32_t n = 0;
        while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
            if (n < i) array_push(&tail, lexer->lookahead);
            else if (i) tail.contents[n % i] = lexer->lookahead;
            n++;
            advance(lexer);
        }
        bool matches = n >= i;
        for (uint32_t j = 0; matches && j < i; j++)
            matches = tail.contents[(n + j) % i] == word->contents[j];
        array_delete(&tail);
        if (!matches) return false;
    }
    while (i < word->size && lexer->lookahead == word->contents[i]) {
        advance(lexer);
        i++;
    }
    return i == word->size &&
        (lexer->lookahead == '\n' || lexer->lookahead == '\r' || lexer->eof(lexer));
}

static inline bool scan_heredoc_token(Scanner *scanner, TSLexer *lexer, const bool *valid_symbols) {
    Heredoc *heredoc = array_front(&scanner->open_heredocs);
    if (!heredoc->started && valid_symbols[HEREDOC_BODY_START] &&
        (lexer->lookahead == '\n' || lexer->lookahead == '\r')) {
        heredoc->started = true;
        lexer->result_symbol = HEREDOC_BODY_START;
        return true;
    }
    const Word *word = array_get(&scanner->words, heredoc->word);
    const uint32_t start = graph_lexer_byte(lexer);
    for (;;) {
        // Interpolation and escapes can resume scanning in mid-line.
        bool content = graph_lexer_byte(lexer) != start;
        lexer->mark_end(lexer);
        if (graph_lexer_column(lexer) == 0 &&
            at_terminator(lexer, word, heredoc->end_word_indentation_allowed)) {
            if (content) {
                lexer->result_symbol = HEREDOC_CONTENT;
            } else {
                lexer->mark_end(lexer);
                array_erase(&scanner->open_heredocs, 0);
                lexer->result_symbol = HEREDOC_BODY_END;
            }
            return true;
        }
        // A failed partial match may have consumed a prefix. An empty
        // delimiter never authorizes a zero-width content token.
        content = graph_lexer_byte(lexer) != start;
        lexer->mark_end(lexer);
        if (lexer->eof(lexer)) {
            if (content) {
                lexer->result_symbol = HEREDOC_CONTENT;
            } else {
                array_erase(&scanner->open_heredocs, 0);
                lexer->result_symbol = HEREDOC_BODY_END;
            }
            return true;
        }
        if (heredoc->allows_interpolation && lexer->lookahead == '\\') {
            lexer->result_symbol = HEREDOC_CONTENT;
            return content;
        }
        if (heredoc->allows_interpolation && lexer->lookahead == '#') {
            advance(lexer);
            if (lexer->lookahead == '{') {
                lexer->result_symbol = HEREDOC_CONTENT;
                return content;
            }
            if (scan_short_interpolation(lexer, content, HEREDOC_CONTENT)) return true;
        } else {
            advance(lexer);
        }
    }
}

static inline bool scan_heredoc_content(Scanner *scanner, TSLexer *lexer, const bool *valid_symbols) {
    uint32_t start = graph_lexer_byte(lexer);
    if (!scan_heredoc_token(scanner, lexer, valid_symbols)) return false;
    if (ruby_content && lexer->result_symbol == HEREDOC_CONTENT)
        ruby_content(ruby_data, start, graph_lexer_byte(lexer));
    return true;
}
