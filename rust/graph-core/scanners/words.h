// Keep immutable delimiter spellings for the lifetime of this parser.
// Restoring an earlier branch only restores an index, never a pointer or
// a truncated copy of the spelling. Each parse starts with a fresh scanner.
typedef Array(int32_t) Word;
typedef Array(Word) Words;

static void free_words(Words *words) {
    for (uint32_t i = 0; i < words->size; i++)
        array_delete(array_get(words, i));
    array_delete(words);
}
