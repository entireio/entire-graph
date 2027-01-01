// A failed class would be rewound and retried as an array, leaving an
// open bracket on each recovery stack. Preserve the first statement
// separator, but only after proving the class has no closing bracket.
// The interval is a cache of immutable input facts, independent of parser
// state. Backtracking and later patterns on the same line can reuse it.
extern uint32_t graph_lexer_byte(const void *);
typedef struct { uint32_t start, end; } Unclosed;

static bool unfinished_class(Unclosed *cache, TSLexer *lexer) {
    bool escaped = false, in_class = false, marked = false, known = false;
    uint32_t start = 0;
    while (!lexer->eof(lexer)) {
        int32_t c = lexer->lookahead;
        if (c == '\n' || c == '\r' || c == 0x2028 || c == 0x2029) break;
        if (!escaped) {
            if (!in_class) {
                if (c == '/') return false;
                if (c == '[') {
                    start = graph_lexer_byte(lexer);
                    known = start >= cache->start && start < cache->end;
                    in_class = true;
                }
            } else if (c == ']') {
                in_class = marked = false;
            } else if (c == ';' && !marked) {
                lexer->mark_end(lexer);
                marked = true;
                if (known) break;
            }
        }
        escaped = !escaped && c == '\\';
        advance(lexer);
    }
    if (!in_class) return false;
    if (!known) *cache = (Unclosed){start, graph_lexer_byte(lexer)};
    if (!marked) lexer->mark_end(lexer);
    lexer->result_symbol = REGEX_PATTERN;
    return true;
}
