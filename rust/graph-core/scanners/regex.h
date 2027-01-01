// REGEX_PATTERN is valid only inside a regex literal. A failed class would
// otherwise be rewound and reparsed as an array, leaving an open bracket
// on each recovery stack. Keep the failed class in one token. The required
// closing slash remains missing and the parser reports the error.
static bool unfinished_class(TSLexer *lexer) {
    advance(lexer);
    bool escaped = false;
    bool separator = false;
    while (!lexer->eof(lexer) && lexer->lookahead != '\n' && lexer->lookahead != '\r') {
        if (!escaped && lexer->lookahead == ']') return false;
        separator = !escaped && lexer->lookahead == ';';
        if (separator) lexer->mark_end(lexer);
        escaped = !escaped && lexer->lookahead == '\\';
        advance(lexer);
    }
    if (!separator) lexer->mark_end(lexer);
    lexer->result_symbol = REGEX_PATTERN;
    return true;
}
