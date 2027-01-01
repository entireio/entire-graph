typedef struct {
    uint32_t type;

    // valid if type == HEREDOC_TEMPLATE
    uint32_t heredoc_identifier;
} Context;

typedef struct {
    uint32_t len;
    uint32_t cap;
    Context *data;
} context_vec;

typedef struct {
    context_vec context_stack;
    Words words;
} Scanner;

static inline void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

static inline void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

static unsigned serialize(Scanner *scanner, char *buf) {
    unsigned n = scanner->context_stack.len;
    if (n > TREE_SITTER_SERIALIZATION_BUFFER_SIZE / sizeof(Context)) return 0;
    if (n) memcpy(buf, scanner->context_stack.data, n * sizeof(Context));
    return n * sizeof(Context);
}

static void deserialize(Scanner *scanner, const char *buffer, unsigned length) {
    scanner->context_stack.len = 0;
    while (length >= sizeof(Context)) {
        Context ctx;
        memcpy(&ctx, buffer, sizeof(ctx));
        VEC_PUSH(scanner->context_stack, ctx);
        buffer += sizeof(ctx);
        length -= sizeof(ctx);
    }
}
