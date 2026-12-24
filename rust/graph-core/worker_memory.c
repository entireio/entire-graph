// Standalone snapshots have no Go host to size the parser pool.
// Report available bytes, or zero if the OS cannot supply an estimate.
#include <stdint.h>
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
#include <unistd.h>

uint64_t graph_available_bytes(void) {
    long pages = sysconf(_SC_AVPHYS_PAGES);
    long size = sysconf(_SC_PAGESIZE);
    return pages > 0 && size > 0 ? (uint64_t)pages * size : 0;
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
