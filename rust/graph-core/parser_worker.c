// Private, same-executable transfer of an immutable syntax tree. Only the
// disposable process creates a parser or enters an external scanner.
#include "api.h"
#include "tree.h"
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <sys/resource.h>
#endif
#ifdef __APPLE__
#include <mach/mach.h>
#endif

#define BASE (128u << 20)
#define MAX_LIVE (512u << 20)
#define FRAME (256u << 20)
static size_t limit = BASE;

// A valid, dense tree and its transfer arena can both be much larger
// than the source. Bound amplification as well as absolute live storage.
void graph_worker_begin(size_t bytes) {
    limit = bytes >= (MAX_LIVE - BASE) / 1024 ? MAX_LIVE : BASE + 1024 * bytes;
}
#define MEMORY_EXIT 81

// One single-threaded native parser per worker. Charge live allocations,
// including realloc growth, before making them. No allocator changes in
// the consumer, where trees may have overlapping lifetimes.
typedef union { size_t size; max_align_t align; } Header;
static size_t live;

static void *resize(void *p, size_t n) {
    Header *h = p ? (Header *)p - 1 : NULL;
    if (h) live -= h->size;
    if (live > limit || n > limit - live || sizeof(Header) > limit - live - n) _Exit(MEMORY_EXIT);
    n += sizeof(Header);
    h = realloc(h, n);
    if (!h) _Exit(MEMORY_EXIT);
    live += n;
    h->size = n;
    return h + 1;
}

static void *allocate(size_t n) { return resize(NULL, n); }
static void *zeros(size_t n, size_t width) {
    if (width && n > limit / width) _Exit(MEMORY_EXIT);
    return memset(allocate(n * width), 0, n * width);
}
static void release(void *p) {
    if (p) {
        Header *h = (Header *)p - 1;
        live -= h->size;
        free(h);
    }
}

void graph_worker_init(void) {
#ifdef _WIN32
    SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
    HANDLE job = CreateJobObjectW(NULL, NULL);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info = {0};
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    info.ProcessMemoryLimit = 768u << 20;
    if (!job || !SetInformationJobObject(job, JobObjectExtendedLimitInformation,
            &info, sizeof(info)) || !AssignProcessToJobObject(job, GetCurrentProcess()))
        _Exit(83);
#else
    struct rlimit zero = {0, 0};
    setrlimit(RLIMIT_CORE, &zero);
#ifdef __linux__
    struct rlimit cap;
    if (getrlimit(RLIMIT_AS, &cap)) _Exit(83);
    if (cap.rlim_cur > (768u << 20)) cap.rlim_cur = 768u << 20;
    if (setrlimit(RLIMIT_AS, &cap)) _Exit(83);
#endif
#endif
    ts_set_allocator(allocate, zeros, resize, release);
}

// macOS does not enforce an address space limit. Also watch allocations
// made directly by a scanner, outside the native runtime allocator.
void graph_worker_check(void) {
#ifdef __APPLE__
    mach_task_basic_info_data_t info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count)
        != KERN_SUCCESS) _Exit(83);
    if (info.resident_size > (640u << 20)) _Exit(MEMORY_EXIT);
#endif
}

// Root slot followed by breadth-first blocks [count, children..., data].
// Inline leaves stay inline. A zero slot consumes the next block. External
// scanner state is needed only for incremental reparsing, which is never
// performed on a received tree. No addresses cross the pipe.
typedef union { Subtree node; uint64_t count; } Slot;
_Static_assert(sizeof(Slot) == sizeof(Subtree), "subtree stride");
_Static_assert(sizeof(SubtreeHeapData) % sizeof(Slot) == 0, "data stride");
#define DATA (sizeof(SubtreeHeapData) / sizeof(Slot))
#define SLOTS (FRAME / sizeof(Slot))

// Queue only the non-inline nodes. Holding a complete copy of a dense
// tree alongside the parser's tree could exhaust the allocation budget
// during transfer even when both trees fit their respective limits.
size_t graph_queue_tree(const TSTree *tree, Slot **buffer, size_t *capacity, Slot *root) {
    size_t count = 0, end = 1;
    if (!*capacity) {
        *capacity = 1024;
        *buffer = allocate(*capacity * sizeof(Slot));
    }
    Slot *a = *buffer;
    Subtree t = tree->root;
    if (t.data.is_inline) root->node = t;
    else {
        root->count = 0;
        a[count++].node = t;
    }
    for (size_t i = 0; i < count; i++) {
        t = a[i].node;
        size_t n = t.ptr->child_count;
        if (n > SLOTS || end + 1 + n + DATA > SLOTS) _Exit(MEMORY_EXIT);
        end += 1 + n + DATA;
        const Subtree *children = ts_subtree_children(t);
        for (size_t j = 0; j < n; j++) {
            if (children[j].data.is_inline) continue;
            if (count == *capacity) {
                *capacity *= 2;
                a = *buffer = resize(a, *capacity * sizeof(Slot));
            }
            a[count++].node = children[j];
        }
    }
    return end;
}

// Write breadth-first blocks into a fixed-size window. The first slot
// of every block is its child count. A wide block can span windows.
void graph_pack_chunk(const Slot *queue, size_t *index, size_t *offset,
                      Slot *out, size_t len) {
    size_t used = 0;
    while (used < len) {
        Subtree t = queue[*index].node;
        size_t n = t.ptr->child_count;
        const Subtree *children = ts_subtree_children(t);
        if (*offset == 0) {
            out[used++].count = n;
            *offset = 1;
        }
        while (used < len && *offset <= n) {
            Subtree child = children[*offset - 1];
            if (child.data.is_inline) out[used].node = child;
            else out[used].count = 0;
            used++;
            (*offset)++;
        }
        if (used == len) break;
        SubtreeHeapData data = *t.ptr;
        if (!n && data.has_external_tokens)
            memset(&data.external_scanner_state, 0, sizeof(data.external_scanner_state));
        size_t at = *offset - 1 - n;
        size_t take = DATA - at;
        if (take > len - used) take = len - used;
        memcpy(out + used, (const char *)&data + at * sizeof(Slot), take * sizeof(Slot));
        used += take;
        *offset += take;
        if (at + take == DATA) {
            (*index)++;
            *offset = 0;
        }
    }
}

// Check every block boundary before installing process-local pointers.
// The caller owns one aligned allocation for the entire immutable tree.
TSTree *graph_unpack_tree(const TSLanguage *language, Slot *a, size_t len) {
    if (!len || len > SLOTS) return NULL;
    size_t end = 1;
    for (size_t i = 0; i < end;) {
        size_t count = i ? a[i++].count : 1;
        for (size_t j = 0; j < count; j++, i++) {
            if (a[i].node.data.is_inline) continue;
            if (a[i].count || end >= len || a[end].count > SLOTS) return NULL;
            size_t n = a[end++].count;
            if (end + n + DATA > len) return NULL;
            const SubtreeHeapData *data = (const void *)(a + end + n);
            if (data->child_count != n) return NULL;
            a[i].node.ptr = data;
            end += n + DATA;
        }
        if (i != 1) i += DATA;
    }
    if (end != len) return NULL;
    TSTree *tree = malloc(sizeof(*tree));
    if (tree) *tree = (TSTree){.root = a[0].node, .language = language};
    return tree;
}

void graph_free_tree(TSTree *tree) { free(tree); }

// The watchdog must not acquire locks held by the parser thread.
void graph_worker_timeout(void) { _Exit(82); }
void graph_release_buffer(void *buffer) { release(buffer); }
// The pinned runtime embeds TSLexer as the first member of Lexer. Avoid
// get_column(), which replays the whole line for each query.
#include "lexer.h"
uint32_t graph_lexer_byte(const void *lexer) {
    return ((const Lexer *)lexer)->current_position.bytes;
}
uint32_t graph_lexer_column(const void *lexer) {
    return ((const Lexer *)lexer)->current_position.extent.column;
}
