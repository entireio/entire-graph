// Standalone snapshots have no Go host to size the parser pool.
// Report available bytes, or zero if the OS cannot supply an estimate.
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// The Linux probe's parsers take file contents rather than paths, so the
// tests can run them from fixture text on every platform.

// MemAvailable from /proc/meminfo in bytes, or zero when the line is absent.
uint64_t graph_meminfo_available(const char *meminfo) {
    for (const char *line = meminfo; line && *line;) {
        if (strncmp(line, "MemAvailable:", 13) == 0) {
            char *end;
            unsigned long long kib = strtoull(line + 13, &end, 10);
            return end == line + 13 ? 0 : (uint64_t)kib * 1024;
        }
        line = strchr(line, '\n');
        if (line)
            line++;
    }
    return 0;
}

// Headroom under a cgroup memory limit: UINT64_MAX when there is no limit
// ("max"), otherwise the limit minus usage. A cgroup at its limit still
// reports one byte, which yields one worker rather than the unknown default.
uint64_t graph_cgroup_headroom(const char *limit, const char *usage) {
    char *end;
    unsigned long long max = strtoull(limit, &end, 10);
    if (end == limit)
        return UINT64_MAX;
    unsigned long long used = strtoull(usage, &end, 10);
    if (end == usage)
        used = 0;
    return used < max ? max - used : 1;
}

// Copies the memory controller's path from /proc/self/cgroup into out: the
// v2 entry ("0::/path") when v2 is nonzero, else the v1 entry whose
// controller list names "memory". Returns zero when absent or too long.
int graph_cgroup_path(const char *text, int v2, char *out, size_t size) {
    for (const char *line = text; line && *line;) {
        const char *eol = strchr(line, '\n');
        if (!eol)
            eol = line + strlen(line);
        const char *a = memchr(line, ':', eol - line);
        const char *b = a ? memchr(a + 1, ':', eol - a - 1) : NULL;
        int match = 0;
        if (b && v2) {
            match = a - line == 1 && line[0] == '0' && b == a + 1;
        } else if (b) {
            for (const char *c = a + 1; c < b;) {
                const char *comma = memchr(c, ',', b - c);
                if (!comma)
                    comma = b;
                if (comma - c == 6 && memcmp(c, "memory", 6) == 0)
                    match = 1;
                c = comma + 1;
            }
        }
        if (match) {
            size_t n = eol - b - 1;
            if (n == 0 || n >= size)
                return 0;
            memcpy(out, b + 1, n);
            out[n] = 0;
            return 1;
        }
        line = *eol ? eol + 1 : eol;
    }
    return 0;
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
#include <stdio.h>
#include <unistd.h>

static int read_text(const char *path, char *buf, size_t size) {
    FILE *file = fopen(path, "r");
    if (!file)
        return 0;
    size_t n = fread(buf, 1, size - 1, file);
    fclose(file);
    buf[n] = 0;
    return n > 0;
}

static uint64_t headroom_in(const char *dir, const char *limit_file, const char *usage_file) {
    char path[4200], limit[64], usage[64];
    snprintf(path, sizeof(path), "%s/%s", dir, limit_file);
    if (!read_text(path, limit, sizeof(limit)))
        return UINT64_MAX;
    snprintf(path, sizeof(path), "%s/%s", dir, usage_file);
    if (!read_text(path, usage, sizeof(usage)))
        usage[0] = 0;
    return graph_cgroup_headroom(limit, usage);
}

// Headroom under this process's cgroup memory limit, or UINT64_MAX. Try our
// own cgroup first; a container without a cgroup namespace does not mount
// that path, and its mount root is then the container's own cgroup.
static uint64_t cgroup_headroom(int v2) {
    const char *root = v2 ? "/sys/fs/cgroup" : "/sys/fs/cgroup/memory";
    const char *limit = v2 ? "memory.max" : "memory.limit_in_bytes";
    const char *usage = v2 ? "memory.current" : "memory.usage_in_bytes";
    char text[8192], self[4096], dir[4200];
    if (read_text("/proc/self/cgroup", text, sizeof(text))
            && graph_cgroup_path(text, v2, self, sizeof(self))) {
        snprintf(dir, sizeof(dir), "%s%s", root, self);
        uint64_t headroom = headroom_in(dir, limit, usage);
        if (headroom != UINT64_MAX)
            return headroom;
    }
    return headroom_in(root, limit, usage);
}

uint64_t graph_available_bytes(void) {
    // MemAvailable counts reclaimable page cache; free pages alone do not.
    char meminfo[16384];
    uint64_t bytes = read_text("/proc/meminfo", meminfo, sizeof(meminfo))
        ? graph_meminfo_available(meminfo) : 0;
    if (bytes == 0) {
        long pages = sysconf(_SC_AVPHYS_PAGES);
        long size = sysconf(_SC_PAGESIZE);
        bytes = pages > 0 && size > 0 ? (uint64_t)pages * size : 0;
    }
    uint64_t limit = cgroup_headroom(1), v1 = cgroup_headroom(0);
    if (v1 < limit)
        limit = v1;
    if (limit == UINT64_MAX)
        return bytes;
    return bytes == 0 || limit < bytes ? limit : bytes;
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
