#ifndef SPIKE_BRIDGE_H
#define SPIKE_BRIDGE_H

#include <stdint.h>

typedef struct SpikeParser SpikeParser;

// All ranges are half-open byte offsets into the input. Kinds are function
// (1), method (2), type (3), direct call (4), qualified call (5), import (6).
typedef struct {
    uint32_t kind, start, end, name_start, name_end;
} SpikeSpan;

// Use one parser per worker. No input pointer survives spike_parse.
SpikeParser *spike_new(void);
void spike_free(SpikeParser *);

// Languages are C (1), Go (2), TypeScript (3), TSX (4). A successful parse
// returns 0 or 1 (tree has syntax errors). Fatal failures return -1.
// Output spans are in preorder and live until the next call or spike_free.
// The pointer may be NULL when the count is zero.
int spike_parse(SpikeParser *parser, uint32_t lang, const uint8_t *data,
                uint32_t len, const SpikeSpan **out, uint32_t *count);

#endif
