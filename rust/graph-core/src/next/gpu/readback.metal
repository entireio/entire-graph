// Only transfer live tokens of complete files across the discrete GPU bus.
// The delimiter stack and other temporary values stay in private storage.
kernel void graph_token_readback(device uint4 *out [[buffer(0)]],
                                 device const uint4 *files [[buffer(1)]],
                                 device const uint4 *tokens [[buffer(2)]],
                                 device const uint4 *results [[buffer(3)]],
                                 uint file [[threadgroup_position_in_grid]],
                                 uint lane [[thread_index_in_threadgroup]]) {
    uint4 r = results[file], f = files[file];
    if (r.x || r.y > f.y) return;
    for (uint i = lane; i < r.y; i += 128)
        out[f.w + i] = tokens[f.w + i];
}

// Decline inputs with unsupported constructs before the stateful lexer.
// The byte filter intentionally over-approximates. A marker in a comment
// costs an opportunity to accelerate a file but cannot publish a wrong row.
kernel void graph_choose_files(device const uchar *source [[buffer(0)]],
                               device uint4 *files [[buffer(1)]],
                               uint file [[threadgroup_position_in_grid]],
                               uint lane [[thread_index_in_threadgroup]]) {
    uint4 f = files[file];
    if (!(f.z & 8u)) return; // Unfiltered structural parser for direct probes.
    uint lang = f.z & 7u;
    bool full = f.z & 16u;
    device const uchar *s = source + f.x;
    bool reject = false;
    for (uint i = lane; i < f.y && !reject; i += 128) {
        uchar c = s[i];
        if (lang <= 2) {
            // Body definitions still require the grammar. Reject common
            // forms before tokenization, preserving structs and enums.
            if (full && c == ')' && i+1 < f.y &&
                (s[i+1]=='{' || (i+2 < f.y && (s[i+1]==' ' || s[i+1]=='\n') &&
                 s[i+2]=='{'))) reject = true;
            if (c == '\\' && i+1 < f.y && (s[i+1] == '\n' || s[i+1] == '\r')) reject = true;
        } else if (lang == 3) {
            // Simple functions and methods need no local bindings or
            // branch resolution. Skip richer bodies before tokenization.
            if (i+1 < f.y && c == ':' && s[i+1]=='=') reject = true;
            // Restrict these words to gofmt indentation. "for " is
            // common even in a declaration-only file's license header.
            if (c == '\t' && ((i+4 < f.y && equals(s,i+1,i+5,"for ")) ||
                              (i+3 < f.y && equals(s,i+1,i+4,"if ")))) reject = true;
        } else if (c == '=' && i+1 < f.y && s[i+1] == '>') {
            reject = true;
        }
    }
    threadgroup uint any[128];
    any[lane] = uint(reject);
    for (uint width = 64; width; width >>= 1) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (lane < width) any[lane] |= any[lane+width];
    }
    if (lane == 0) files[file].z = any[0] ? 0u : lang;
}
