#include <metal_stdlib>
using namespace metal;

// Each file owns at most one token per source byte. Temporary lexical
// metadata in the high bits of kind is private to these two passes.
constant uint none = 0xffffffffu;
constant uint first_on_line = 0x80000000u;
constant uint ident = 1, number = 2, quoted = 3, punct = 4;
constant uint line_comment = 5, block_comment = 6, directive = 7;

inline bool alpha(uchar c) {
  return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_';
}
inline bool decimal(uchar c) { return c >= '0' && c <= '9'; }
inline bool horizontal(uchar c) {
  return c == ' ' || c == '\t' || c == '\r' || c == '\v' || c == '\f';
}
inline bool opening(uchar c) { return c == '(' || c == '[' || c == '{'; }
inline bool closing(uchar c) { return c == ')' || c == ']' || c == '}'; }
inline uchar partner(uchar c) { return c == ')' ? '(' : c == ']' ? '[' : '{'; }
inline bool splice(device const uchar *s, uint i, uint n) {
  return s[i] == '\\' && i + 1 < n && (s[i + 1] == '\n' || s[i + 1] == '\r');
}

// Input shards begin at physical line boundaries. Only block comments
// and raw strings may cross a boundary in the supported grammar. A first
// pass computes an outgoing state, token count and signed depth delta for
// each possible incoming state. The second pass writes disjoint token ranges.
constant uint code_state = 0, comment_state = 1, raw_state = 2, failed = 3;
template <bool write>
inline uint4 lex(device const uchar *s, uint n, uint lang, uint begin, uint end,
                 uint4 prefix, device uint4 *out) {
  bool c_family = lang <= 2, go = lang == 3, script = lang >= 4;
  uint i = begin, count = prefix.y, depth = prefix.z;
  // Local pairs are complete before returning. Unmatched closes form
  // a forward chain and surviving opens form a stack. Both borrow the
  // unused mate field until the group reconciles the shard boundaries.
  uint first = none, last = none, bottom = none, top = none;
  bool head = prefix.x != raw_state;
  if (prefix.x == comment_state) {
    while (i + 1 < end && !(s[i] == '*' && s[i + 1] == '/'))
      ++i;
    if (i + 1 >= end)
      return write ? uint4(none) : uint4(comment_state, 0, 0, 0);
    i += 2;
  } else if (prefix.x == raw_state) {
    bool closed = false;
    while (i < end) {
      uchar x = s[i++];
      if (x == '`') {
        closed = true;
        break;
      }
      if (!go && x == '\\' && i < end)
        ++i;
    }
    if (!closed)
      return write ? uint4(none) : uint4(raw_state, 0, 0, 0);
  }
  // The shard owning the opening quote or comment writes its full
  // range once. Speculative scans stop at their own shard boundary.
  uint bound = write ? n : end;
  while (i < end) {
    uint start = i;
    uchar c = s[i++];
    if (c == '\n') {
      head = true;
      continue;
    }
    if (horizontal(c))
      continue;
    if (c < 32 || c >= 127 || c == '\\')
      return uint4(failed, 0, 0, 1);
    uint kind = punct, mate = none;
    uint meta = (depth << 8) | (head ? first_on_line : 0u);
    if (c == '/' && i < n && s[i] == '/') {
      kind = line_comment;
      ++i;
      while (i < n && s[i] != '\n' && s[i] != '\r') {
        if (c_family && splice(s, i, n))
          return uint4(failed, 0, 0, 1);
        ++i;
      }
      if (i < n && s[i] == '\r' && i + 1 < n && s[i + 1] != '\n')
        return uint4(failed, 0, 0, 1);
    } else if (c == '/' && i < n && s[i] == '*') {
      kind = block_comment;
      ++i;
      while (i + 1 < bound && !(s[i] == '*' && s[i + 1] == '/')) {
        if (s[i] == '\n')
          head = true;
        if (c_family && splice(s, i, n))
          return uint4(failed, 0, 0, 1);
        ++i;
      }
      if (i + 1 >= bound) {
        if (!write)
          return uint4(comment_state, count + 1, depth, 0);
        return uint4(failed, 0, 0, 1);
      }
      i += 2;
    } else if (c == '#' && c_family) {
      if (!head)
        return uint4(failed, 0, 0, 1);
      kind = directive;
      // Preserve directives as one token, including an ordinary
      // trailing header-guard comment. A comment crossing a physical
      // line or a translation-phase splice requires preprocessing.
      uchar quote = 0;
      bool comment = false, rest = false;
      while (i < n && s[i] != '\n') {
        if (splice(s, i, n))
          return uint4(failed, 0, 0, 1);
        uchar x = s[i++];
        if (rest)
          continue;
        if (comment) {
          if (x == '*' && i < n && s[i] == '/') {
            ++i;
            comment = false;
          }
        } else if (quote) {
          if (x == '\\' && i < n)
            ++i;
          else if (x == quote)
            quote = 0;
        } else if (x == '"' || x == '\'') {
          quote = x;
        } else if (x == '/' && i < n) {
          if (s[i] == '*') {
            ++i;
            comment = true;
          } else if (s[i] == '/')
            rest = true;
        }
      }
      if (comment || quote)
        return uint4(failed, 0, 0, 1);
    } else if (c == '"' || c == '\'' || c == '`') {
      kind = quoted;
      bool raw = go && c == '`';
      if (c_family && c == '`')
        return uint4(failed, 0, 0, 1);
      bool done = false;
      while (i < bound) {
        uchar x = s[i++];
        if (x == c) {
          done = true;
          break;
        }
        if (c != '`' && (x == '\n' || x == '\r'))
          return uint4(failed, 0, 0, 1);
        if (script && c == '`' && x == '$' && i < n && s[i] == '{')
          return uint4(failed, 0, 0, 1);
        if (!raw && x == '\\') {
          if (i == n || s[i] == '\r' || s[i] == '\n')
            return uint4(failed, 0, 0, 1);
          ++i;
        }
      }
      if (!done) {
        if (!write && c == '`')
          return uint4(raw_state, count + 1, depth, 0);
        return uint4(failed, 0, 0, 1);
      }
    } else if (alpha(c) || (script && c == '$')) {
      kind = ident;
      while (i < n && (alpha(s[i]) || decimal(s[i]) || (script && s[i] == '$')))
        ++i;
      // Prefixes, raw literals and digit separators have language-
      // dependent quoting rules. Defer those files to the CPU.
      if (c_family && i < n && (s[i] == '"' || s[i] == '\''))
        return uint4(failed, 0, 0, 1);
    } else if (decimal(c) || (c == '.' && i < n && decimal(s[i]))) {
      kind = number;
      bool dot = c == '.';
      while (i < n) {
        uchar x = s[i];
        if (alpha(x) || decimal(x)) {
          ++i;
          continue;
        }
        if (x == '.' && !dot && !(i + 1 < n && s[i + 1] == '.')) {
          dot = true;
          ++i;
          continue;
        }
        if ((x == '+' || x == '-') &&
            (s[i - 1] == 'e' || s[i - 1] == 'E' || s[i - 1] == 'p' ||
             s[i - 1] == 'P') &&
            i + 1 < n && decimal(s[i + 1])) {
          ++i;
          continue;
        }
        break;
      }
      if (i < n && s[i] == '\'')
        return uint4(failed, 0, 0, 1);
    } else if (opening(c)) {
      if (write) {
        mate = top;
        if (top == none)
          bottom = count;
        top = count;
      }
      ++depth;
    } else if (closing(c)) {
      if (write) {
        if (top == none) {
          if (last == none)
            first = count;
          else
            out[last].w = count;
          last = count;
        } else {
          if (s[out[top].x] != partner(c))
            return uint4(failed, 0, 0, 1);
          mate = top;
          top = out[mate].w;
          out[mate].w = count;
          if (top == none)
            bottom = none;
        }
      }
      --depth;
    } else if (script && (c == '/' || c == '#')) {
      // Slash may introduce a regex containing arbitrary brackets.
      return uint4(failed, 0, 0, 1);
    }
    if (write)
      out[count] = uint4(start, i, meta | kind, mate);
    ++count;
    if (kind != line_comment && kind != block_comment)
      head = false;
  }
  if (!write)
    return uint4(code_state, count, depth, 0);
  return uint4(first, none, bottom, top);
}

kernel void graph_frontend(device const uchar *source [[buffer(0)]],
                           device const uint4 *files [[buffer(1)]],
                           device uint4 *tokens [[buffer(2)]],
                           device uint4 *results [[buffer(3)]],
                           uint file [[threadgroup_position_in_grid]],
                           uint lane [[thread_index_in_threadgroup]]) {
  uint4 f = files[file];
  uint n = f.y, lang = f.z;
  device const uchar *s = source + f.x;
  device uint4 *out = tokens + f.w;
  if (!lane)
    results[file] = uint4(1, 0, 0, 0);
  if (!lang || lang > 5 || n > 131072)
    return;

  // The first lane carries only compact state between groups of
  // 128 line-aligned shards. An empty shard is an identity transfer.
  // Each job has (incoming state, first token, depth, reserved).
  threadgroup uint4 transfer[128][3];
  threadgroup uint4 jobs[128];
  threadgroup uint4 carry;
  if (!lane)
    carry = uint4(code_state, 0, 0, none);
  constexpr uint width = 128;
  for (uint base = 0; base < n; base += 128 * width) {
    uint begin = min(n, base + lane * width), end = min(n, begin + width);
    while (begin && begin < end && s[begin - 1] != '\n')
      ++begin;
    if (begin < end) {
      while (end < n && s[end - 1] != '\n')
        ++end;
      transfer[lane][0] = lex<false>(s, n, lang, begin, end, uint4(0), out);
      transfer[lane][1] =
          lex<false>(s, n, lang, begin, end, uint4(1, 0, 0, 0), out);
      if (lang >= 3)
        transfer[lane][2] =
            lex<false>(s, n, lang, begin, end, uint4(2, 0, 0, 0), out);
    } else {
      for (uint state = 0; state < 3; ++state)
        transfer[lane][state] = uint4(state, 0, 0, 0);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    uint lanes = min(128u, (n - base + width - 1) / width);
    if (!lane) {
      uint4 value = carry;
      for (uint j = 0; j < lanes; ++j) {
        jobs[j] = value;
        uint4 step = transfer[j][value.x];
        value.x = step.x;
        if (value.x == failed)
          break;
        value.yz += step.yz;
      }
      carry = value;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (carry.x == failed)
      return;
    if (begin < end)
      jobs[lane] = lex<true>(s, n, lang, begin, end, jobs[lane], out);
    else
      jobs[lane] = uint4(none);
    threadgroup_barrier(mem_flags::mem_threadgroup | mem_flags::mem_device);
    if (!lane) {
      // Share only unmatched delimiters between shards. Each
      // opener has a single link to its parent, so matching is
      // linear even when deeply nested across many iterations.
      uint prev = carry.w;
      for (uint j = 0; j < lanes; ++j) {
        uint4 links = jobs[j];
        if (links.y != none) {
          carry.x = failed;
          break;
        }
        uint close = links.x;
        while (close != none) {
          if (prev == none || s[out[prev].x] != partner(s[out[close].x])) {
            carry.x = failed;
            break;
          }
          uint next = out[close].w, parent = out[prev].w;
          out[prev].w = close;
          out[close].w = prev;
          prev = parent;
          close = next;
        }
        if (carry.x == failed)
          break;
        if (links.z != none) {
          out[links.z].w = prev;
          prev = links.w;
        }
      }
      carry.w = prev;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup | mem_flags::mem_device);
    if (carry.x == failed)
      return;
  }
  if (!lane && carry.x == code_state && carry.w == none && !carry.z)
    results[file] = uint4(0, carry.y, 0, 0);
}

// Same 16-byte layout as uint4. A lane writes only its own kind. Peers
// inspect the immutable span and mate fields, never a neighbor's kind.
struct Token {
  uint start, end, kind, mate;
};

inline bool trivia(device const uchar *s, device const Token *t, uint i) {
  return t[i].end - t[i].start >= 2 && s[t[i].start] == '/';
}
inline uint previous(device const uchar *s, device const Token *t, uint i) {
  while (i && trivia(s, t, i - 1))
    --i;
  return i ? i - 1 : none;
}
inline uint following(device const uchar *s, device const Token *t, uint i,
                      uint n) {
  ++i;
  while (i < n && trivia(s, t, i))
    ++i;
  return i < n ? i : none;
}
inline bool equals(device const uchar *s, uint a, uint b,
                   constant const char *word) {
  uint j = 0;
  while (a + j < b && word[j]) {
    if (s[a + j] != uchar(word[j]))
      return false;
    ++j;
  }
  return a + j == b && !word[j];
}
inline bool is_word(device const uchar *s, device const Token *t, uint i,
                    constant const char *word) {
  return i != none && equals(s, t[i].start, t[i].end, word);
}
inline bool at_char(device const uchar *s, device const Token *t, uint i,
                    uchar c) {
  return i != none && t[i].end == t[i].start + 1 && s[t[i].start] == c;
}
inline uint preprocessor_tag(device const uchar *s, uint start, uint end) {
  uint a = start + 1;
  while (a < end && horizontal(s[a]))
    ++a;
  uint b = a;
  while (b < end && alpha(s[b]))
    ++b;
  if (equals(s, a, b, "define"))
    return 5;
  if (equals(s, a, b, "include") || equals(s, a, b, "import"))
    return 4;
  return 0;
}

// Syntactic candidates only. The language consumers retain the original
// declaration policy and can reject a file before publishing any records.
inline uint candidate(device const uchar *s, device const Token *t, uint i,
                      uint count, uint lang, uint meta) {
  uint kind = meta & 255;
  if (kind == directive)
    return preprocessor_tag(s, t[i].start, t[i].end);
  if (kind != ident && kind != quoted)
    return 0;
  uint prev = previous(s, t, i);
  uint depth = (meta & ~first_on_line) >> 8;
  if (kind == quoted) {
    if (is_word(s, t, prev, "import") ||
        (lang >= 4 && is_word(s, t, prev, "from")))
      return 4;
    return 0;
  }
  if (lang <= 2) {
    // C fast extraction checks tagged types inside bodies too. A
    // callable candidate may be an invocation or a prototype. The
    // consumer requires a declaration head and matching body.
    if (is_word(s, t, prev, "struct") || is_word(s, t, prev, "enum") ||
        is_word(s, t, prev, "class") || is_word(s, t, prev, "union"))
      return 2;
    if (is_word(s, t, i, "typedef"))
      return 6;
    uint next = following(s, t, i, count);
    if (at_char(s, t, next, '('))
      return 1;
    return 0;
  }
  if (lang == 3) {
    if (is_word(s, t, prev, "func"))
      return 1;
    if (is_word(s, t, prev, "type"))
      return 2;
    if (is_word(s, t, prev, "const") || is_word(s, t, prev, "var"))
      return 3;
    if (is_word(s, t, prev, "package"))
      return 4;
    if (at_char(s, t, prev, ')')) {
      // A method receiver can contain nested generic arguments.
      uint receiver = t[prev].mate;
      if (receiver != none && is_word(s, t, previous(s, t, receiver), "func") &&
          at_char(s, t, following(s, t, i, count), '('))
        return 1;
    }
    if (depth == 1 && ((meta & first_on_line) || at_char(s, t, prev, '(') ||
                       at_char(s, t, prev, '{') || at_char(s, t, prev, ';')))
      return 6;
    return 0;
  }
  if (is_word(s, t, prev, "function") ||
      (at_char(s, t, prev, '*') &&
       is_word(s, t, previous(s, t, prev), "function")))
    return 1;
  if (is_word(s, t, prev, "class") || is_word(s, t, prev, "interface") ||
      is_word(s, t, prev, "type") || is_word(s, t, prev, "enum"))
    return 2;
  if (is_word(s, t, prev, "var") || is_word(s, t, prev, "let") ||
      is_word(s, t, prev, "const"))
    return 3;
  return 0;
}

kernel void graph_declarations(device const uchar *source [[buffer(0)]],
                               device const uint4 *files [[buffer(1)]],
                               device Token *tokens [[buffer(2)]],
                               device uint4 *results [[buffer(3)]],
                               uint file [[threadgroup_position_in_grid]],
                               uint lane [[thread_index_in_threadgroup]]) {
  uint4 f = files[file];
  if (results[file].x != 0)
    return;
  uint count = results[file].y;
  device const uchar *s = source + f.x;
  device Token *t = tokens + f.w;
  uint tagged = 0;
  for (uint i = lane; i < count; i += 128) {
    uint meta = t[i].kind;
    uint tag = candidate(s, t, i, count, f.z, meta);
    t[i].kind = (meta & 255) | (tag << 8);
    tagged += tag != 0;
  }
  threadgroup uint totals[128];
  totals[lane] = tagged;
  threadgroup_barrier(mem_flags::mem_threadgroup);
  for (uint step = 64; step; step >>= 1) {
    if (lane < step)
      totals[lane] += totals[lane + step];
    threadgroup_barrier(mem_flags::mem_threadgroup);
  }
  if (!lane)
    results[file].z = totals[0];
}
