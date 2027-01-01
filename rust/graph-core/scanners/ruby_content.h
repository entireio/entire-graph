static inline bool scan_heredoc_content(Scanner *scanner, TSLexer *lexer, const bool *valid_symbols) {
    Heredoc *heredoc = array_front(&scanner->open_heredocs);
    if (!heredoc->started && valid_symbols[HEREDOC_BODY_START] &&
        (lexer->lookahead == '\n' || lexer->lookahead == '\r')) {
        heredoc->started = true;
        lexer->result_symbol = HEREDOC_BODY_START;
        return true;
    }
    const Word *word = array_get(&scanner->words, heredoc->word);
    size_t position_in_word = 0;
    // An empty word ends at a blank line, never the opening newline.
    bool look_for_heredoc_end = word->size != 0 || lexer->get_column(lexer) == 0;
    bool has_content = false;

    for (;;) {
        if (look_for_heredoc_end && position_in_word == word->size) {
            if (!has_content) {
                lexer->mark_end(lexer);
            }
            if (lexer->lookahead == '\n' || lexer->lookahead == '\r' || lexer->eof(lexer)) {
                if (has_content) {
                    lexer->result_symbol = HEREDOC_CONTENT;
                } else {
                    array_erase(&scanner->open_heredocs, 0);
                    lexer->result_symbol = HEREDOC_BODY_END;
                }
                return true;
            }
            has_content = true;
            look_for_heredoc_end = false;
            position_in_word = 0;
        }

        if (lexer->eof(lexer)) {
            lexer->mark_end(lexer);
            if (has_content) {
                lexer->result_symbol = HEREDOC_CONTENT;
            } else {
                array_erase(&scanner->open_heredocs, 0);
                lexer->result_symbol = HEREDOC_BODY_END;
            }
            return true;
        }

        if (look_for_heredoc_end && lexer->lookahead == word->contents[position_in_word]) {
            advance(lexer);
            position_in_word++;
        } else {
            position_in_word = 0;
            look_for_heredoc_end = false;

            if (heredoc->allows_interpolation && lexer->lookahead == '\\') {
                if (has_content) {
                    lexer->result_symbol = HEREDOC_CONTENT;
                    return true;
                }
                return false;
            }

            if (heredoc->allows_interpolation && lexer->lookahead == '#') {
                lexer->mark_end(lexer);
                advance(lexer);
                if (lexer->lookahead == '{') {
                    if (has_content) {
                        lexer->result_symbol = HEREDOC_CONTENT;
                        return true;
                    }
                    return false;
                }
                if (scan_short_interpolation(lexer, has_content, HEREDOC_CONTENT)) {
                    return true;
                }
            } else if (lexer->lookahead == '\r' || lexer->lookahead == '\n') {
                if (lexer->lookahead == '\r') {
                    advance(lexer);
                    if (lexer->lookahead == '\n') {
                        advance(lexer);
                    }
                } else {
                    advance(lexer);
                }
                has_content = true;
                look_for_heredoc_end = true;
                if (heredoc->end_word_indentation_allowed) {
                    while (lexer->lookahead == ' ' || lexer->lookahead == '\t')
                        advance(lexer);
                }
                lexer->mark_end(lexer);
            } else {
                has_content = true;
                advance(lexer);
                lexer->mark_end(lexer);
            }
        }
    }
}
