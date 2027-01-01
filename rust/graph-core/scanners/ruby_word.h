static bool word_char(int32_t c) {
    return c == '_' || c >= 128 || iswalnum(c);
}

// For an ambiguous quoted operand, leave << to the shift production
// unless the string actually has a terminator. Keep the token end at
// the closing quote while looking through the body.
static bool has_terminator(TSLexer *lexer, const Word *word) {
    lexer->mark_end(lexer);
    while (!lexer->eof(lexer)) {
        if (lexer->lookahead != '\n') {
            advance(lexer);
            continue;
        }
        advance(lexer);
        uint32_t i = 0;
        while (i < word->size && lexer->lookahead == word->contents[i]) {
            advance(lexer);
            i++;
        }
        if (i == word->size && (lexer->lookahead == '\n' || lexer->lookahead == '\r' || lexer->eof(lexer)))
            return true;
    }
    return false;
}

static bool scan_heredoc_word(Scanner *scanner, TSLexer *lexer, Heredoc *heredoc) {
    Word word = array_new();
    int32_t quote = lexer->lookahead;
    if (quote == '\'' || quote == '"' || quote == '`') {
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
        if (!heredoc->end_word_indentation_allowed && !has_terminator(lexer, &word)) {
            array_delete(&word);
            return false;
        }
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
