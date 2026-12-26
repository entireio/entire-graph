// Shared by the Go host and standalone Rust snapshots: rust/graph-core/build.rs
// compiles this file too. Zero means the topology is unavailable. Each caller
// falls back to its own CPU limit.
#if defined(__APPLE__)
#include <sys/types.h>
#include <sys/sysctl.h>

unsigned graph_physical_cores(void) {
    unsigned cores = 0;
    size_t size = sizeof(cores);
    return sysctlbyname("hw.physicalcpu", &cores, &size, NULL, 0) == 0 ? cores : 0;
}
#elif defined(__linux__)
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <sched.h>
#include <stdio.h>

unsigned graph_physical_cores(void) {
    cpu_set_t allowed, cores;
    if (sched_getaffinity(0, sizeof(allowed), &allowed) != 0)
        return 0;
    CPU_ZERO(&cores);
    for (int cpu = 0; cpu < CPU_SETSIZE; cpu++) {
        if (!CPU_ISSET(cpu, &allowed))
            continue;
        // Siblings share the first CPU ID in their list, even across
        // sockets and when that first sibling is outside our affinity.
        char path[128];
        snprintf(path, sizeof(path),
                 "/sys/devices/system/cpu/cpu%d/topology/thread_siblings_list", cpu);
        FILE *file = fopen(path, "r");
        if (!file)
            return 0;
        unsigned first;
        int ok = fscanf(file, "%u", &first);
        fclose(file);
        if (ok != 1 || first >= CPU_SETSIZE)
            return 0;
        CPU_SET(first, &cores);
    }
    return CPU_COUNT(&cores);
}
#elif defined(_WIN32)
#include <windows.h>
#include <stdlib.h>

unsigned graph_physical_cores(void) {
    DWORD size = 0;
    GetLogicalProcessorInformationEx(RelationProcessorCore, NULL, &size);
    if (!size)
        return 0;
    unsigned char *buf = malloc(size);
    if (!buf)
        return 0;
    unsigned cores = 0;
    if (GetLogicalProcessorInformationEx(RelationProcessorCore,
            (PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)buf, &size)) {
        for (DWORD offset = 0; offset < size;) {
            PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX record =
                (PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)(buf + offset);
            cores++;
            offset += record->Size;
        }
    }
    free(buf);
    return cores;
}
#else
unsigned graph_physical_cores(void) { return 0; }
#endif
