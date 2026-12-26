// Standalone snapshots have no Go host to size the parser pool.
// Report available bytes, or zero if the OS cannot supply an estimate.
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// The Linux probe reads its files under a root directory, so the tests can
// run it from fixture files on every platform. It follows the Go host's
// internal/membudget linuxSample rule for rule, so the host and a standalone
// snapshot see the same headroom; internal/membudget/testdata holds the
// table both test suites check.

static int is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\v' || c == '\f' || c == '\r';
}

// A whole file's contents under root, or the empty string if it cannot be
// read; NULL only when memory runs out. The caller frees the result.
static char *read_under(const char *root, const char *name) {
    size_t size = strlen(root) + strlen(name) + 2, cap = 4096, len = 0, got;
    char *path = malloc(size), *buf = malloc(cap);
    FILE *file = NULL;
    if (!path || !buf)
        goto fail;
    snprintf(path, size, "%s/%s", root, name);
    file = fopen(path, "rb");
    while (file && (got = fread(buf + len, 1, cap - len - 1, file)) > 0) {
        len += got;
        if (len + 1 == cap) {
            char *grown = realloc(buf, cap * 2);
            if (!grown)
                goto fail;
            buf = grown;
            cap *= 2;
        }
    }
    if (file)
        fclose(file);
    free(path);
    buf[len] = 0;
    return buf;
fail:
    if (file)
        fclose(file);
    free(path);
    free(buf);
    return NULL;
}

// A decimal integer at least zero, surrounded by optional white space, as
// in membudget.nonNegative.
static int non_negative(const char *s, size_t n, int64_t *out) {
    while (n && is_space(*s))
        s++, n--;
    while (n && is_space(s[n - 1]))
        n--;
    int negative = n && *s == '-';
    if (n && (*s == '+' || *s == '-'))
        s++, n--;
    if (n == 0)
        return 0;
    int64_t value = 0;
    for (; n; s++, n--) {
        if (*s < '0' || *s > '9' || value > (INT64_MAX - (*s - '0')) / 10)
            return 0;
        value = value * 10 + (*s - '0');
    }
    if (negative && value != 0)
        return 0;
    *out = value;
    return 1;
}

// The value after the first line whose first field is key, as in
// membudget.counter.
static int counter(const char *text, const char *key, int64_t *out) {
    size_t len = strlen(key);
    for (const char *line = text; *line;) {
        const char *eol = strchr(line, '\n');
        if (!eol)
            eol = line + strlen(line);
        if ((size_t)(eol - line) >= len && memcmp(line, key, len) == 0
                && (line + len == eol || is_space(line[len]))) {
            const char *p = line + len, *q;
            while (p < eol && is_space(*p))
                p++;
            for (q = p; q < eol && !is_space(*q); q++)
                ;
            if (q > p)
                return non_negative(p, q - p, out);
        }
        line = *eol ? eol + 1 : eol;
    }
    return 0;
}

static int read_non_negative(const char *root, const char *name, int64_t *out) {
    char *text = read_under(root, name);
    int ok = text && non_negative(text, strlen(text), out);
    free(text);
    return ok;
}

// Lowers available by the memory limit of the group and of every ancestor
// up to and including the mount root, as membudget.applyMemoryLimits does.
// memory.high counts as a limit on cgroup v2. Usage includes page cache.
// Returns zero only when memory runs out.
static int apply_limits(const char *root, const char *mount, const char *group,
        size_t size, int unified, int64_t *available) {
    // path.Clean: drop empty and "." elements, and let ".." remove one.
    // The cleaned path is at most one byte longer than the group.
    size_t len = 0, name_size = strlen(mount) + size + 32;
    char *clean = malloc(size + 2), *name = malloc(name_size);
    if (!clean || !name) {
        free(clean);
        free(name);
        return 0;
    }
    for (const char *c = group, *end = group + size; c < end;) {
        const char *slash = memchr(c, '/', end - c);
        if (!slash)
            slash = end;
        size_t n = slash - c;
        if (n == 2 && c[0] == '.' && c[1] == '.') {
            while (len > 0 && clean[--len] != '/')
                ;
        } else if (n > 0 && !(n == 1 && c[0] == '.')) {
            clean[len++] = '/';
            memcpy(clean + len, c, n);
            len += n;
        }
        c = slash + 1;
    }
    clean[len] = 0;
    const char *limit_file = unified ? "memory.max" : "memory.limit_in_bytes";
    const char *usage_file = unified ? "memory.current" : "memory.usage_in_bytes";
    for (;;) {
        int64_t limit = 0, high = 0, used = 0;
#define AT(file) (snprintf(name, name_size, "%s%s/%s", mount, clean, file), name)
        int limited = read_non_negative(root, AT(limit_file), &limit);
        if (unified && read_non_negative(root, AT("memory.high"), &high)
                && (!limited || high < limit)) {
            limit = high;
            limited = 1;
        }
        if (limited) {
            if (limit < *available)
                *available = limit;
            if (read_non_negative(root, AT(usage_file), &used)) {
                int64_t left = limit > used ? limit - used : 0;
                if (left < *available)
                    *available = left;
            }
        }
#undef AT
        if (len == 0)
            break;
        while (clean[--len] != '/')
            ;
        clean[len] = 0;
    }
    free(clean);
    free(name);
    return 1;
}

// Available bytes under root as membudget.linuxSample computes them:
// MemAvailable capped at MemTotal, lowered by the memory limits of each
// cgroup named in /proc/self/cgroup. Minus one when meminfo gives no
// estimate (or memory runs out). Zero means the budget is exhausted.
int64_t graph_linux_headroom(const char *root) {
    int64_t total, available;
    char *text = read_under(root, "proc/meminfo");
    int known = text && counter(text, "MemTotal:", &total)
        && counter(text, "MemAvailable:", &available) && total > 0 && total <= INT64_MAX / 1024;
    free(text);
    if (!known)
        return -1;
    available = (available < total ? available : total) * 1024;
    text = read_under(root, "proc/self/cgroup");
    if (!text)
        return -1;
    for (const char *line = text; *line;) {
        const char *eol = strchr(line, '\n');
        if (!eol)
            eol = line + strlen(line);
        const char *a = memchr(line, ':', eol - line);
        const char *b = a ? memchr(a + 1, ':', eol - a - 1) : NULL;
        if (b && b + 1 < eol && b[1] == '/') {
            const char *group = b + 1;
            size_t size = eol - group;
            if (a - line == 1 && line[0] == '0' && b == a + 1) {
                known = apply_limits(root, "sys/fs/cgroup", group, size, 1, &available);
            } else {
                for (const char *c = a + 1; c < b;) {
                    const char *comma = memchr(c, ',', b - c);
                    if (!comma)
                        comma = b;
                    if (comma - c == 6 && memcmp(c, "memory", 6) == 0) {
                        known = apply_limits(root, "sys/fs/cgroup/memory", group, size, 0,
                            &available);
                        break;
                    }
                    c = comma + 1;
                }
            }
        }
        line = *eol ? eol + 1 : eol;
        if (!known)
            break;
    }
    free(text);
    return known ? available : -1;
}

#if defined(__APPLE__)
#include <mach/mach.h>

uint64_t graph_available_bytes(void) {
    mach_port_t host = mach_host_self();
    vm_statistics64_data_t vm;
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    kern_return_t status = host_statistics64(host, HOST_VM_INFO64,
        (host_info64_t)&vm, &count);
    mach_port_deallocate(mach_task_self(), host);
    if (status != KERN_SUCCESS)
        return 0;
    return ((uint64_t)vm.free_count + vm.inactive_count) * vm_page_size;
}
#elif defined(__linux__)
uint64_t graph_available_bytes(void) {
    // An exhausted budget still reports one byte, which yields one worker
    // rather than the unknown default.
    int64_t bytes = graph_linux_headroom("");
    return bytes < 0 ? 0 : bytes == 0 ? 1 : (uint64_t)bytes;
}
#elif defined(_WIN32)
#include <windows.h>

uint64_t graph_available_bytes(void) {
    MEMORYSTATUSEX mem = {0};
    mem.dwLength = sizeof(mem);
    return GlobalMemoryStatusEx(&mem) ? mem.ullAvailPhys : 0;
}
#else
uint64_t graph_available_bytes(void) { return 0; }
#endif
