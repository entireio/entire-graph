static inline unsigned serialize(Scanner *scanner, char *buffer) {
    unsigned size = 0;

    if (scanner->literal_stack.size * 5 + 2 >= TREE_SITTER_SERIALIZATION_BUFFER_SIZE) {
        return 0;
    }

    buffer[size++] = (char)scanner->literal_stack.size;
    for (uint32_t i = 0; i < scanner->literal_stack.size; i++) {
        Literal *literal = array_get(&scanner->literal_stack, i);
        buffer[size++] = literal->type;
        buffer[size++] = (char)literal->open_delimiter;
        buffer[size++] = (char)literal->close_delimiter;
        buffer[size++] = (char)literal->nesting_depth;
        buffer[size++] = (char)literal->allows_interpolation;
    }

    // Four bytes for the spelling index and one for all three flags.
    if (scanner->open_heredocs.size > (TREE_SITTER_SERIALIZATION_BUFFER_SIZE - size - 1) / 5)
        return 0;
    buffer[size++] = (char)scanner->open_heredocs.size;
    for (uint32_t i = 0; i < scanner->open_heredocs.size; i++) {
        Heredoc *h = array_get(&scanner->open_heredocs, i);
        buffer[size++] = h->end_word_indentation_allowed | h->allows_interpolation << 1 | h->started << 2;
        memcpy(buffer + size, &h->word, sizeof(h->word));
        size += sizeof(h->word);
    }
    return size;
}

static inline void deserialize(Scanner *scanner, const char *buffer, unsigned length) {
    scanner->has_leading_whitespace = false;
    array_clear(&scanner->literal_stack);
    array_clear(&scanner->open_heredocs);
    if (length < 2) return;

    unsigned size = 0;
    unsigned depth = (uint8_t)buffer[size++];
    if (length < 2 + 5 * depth) return;
    for (unsigned i = 0; i < depth; i++) {
        Literal literal = {0};
        literal.type = (TokenType)buffer[size++];
        literal.open_delimiter = (uint8_t)buffer[size++];
        literal.close_delimiter = (uint8_t)buffer[size++];
        literal.nesting_depth = (uint8_t)buffer[size++];
        literal.allows_interpolation = buffer[size++];
        array_push(&scanner->literal_stack, literal);
    }

    unsigned count = (uint8_t)buffer[size++];
    if (size + 5 * count != length) return;
    for (unsigned i = 0; i < count; i++) {
        Heredoc h = {0};
        unsigned flags = buffer[size++];
        h.end_word_indentation_allowed = flags & 1;
        h.allows_interpolation = flags & 2;
        h.started = flags & 4;
        memcpy(&h.word, buffer + size, sizeof(h.word));
        size += sizeof(h.word);
        if (h.word >= scanner->words.size) return;
        array_push(&scanner->open_heredocs, h);
    }
}
