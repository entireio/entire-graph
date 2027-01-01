//go:build darwin && cgo && !ios

package membudget

/*
#include <libproc.h>
#include <mach/mach.h>
#include <sys/sysctl.h>
#include <unistd.h>

static int64_t residentBytes(int pid) {
    struct proc_taskinfo task;
    if (proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &task, sizeof(task)) != sizeof(task))
        return 0;
    return task.pti_resident_size;
}

static int readVM(vm_statistics64_data_t *vm, uint64_t *capacity, int *pressure) {
    size_t size = sizeof(*capacity);
    if (sysctlbyname("hw.memsize", capacity, &size, NULL, 0) != 0)
        return 0;
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    mach_port_t host = mach_host_self();
    kern_return_t result = host_statistics64(host, HOST_VM_INFO64, (host_info64_t)vm, &count);
    mach_port_deallocate(mach_task_self(), host);
    if (result != KERN_SUCCESS)
        return 0;

    // This sysctl may be denied in a sandbox. The VM counters remain usable.
    size = sizeof(*pressure);
    if (sysctlbyname("kern.memorystatus_vm_pressure_level", pressure, &size, NULL, 0) != 0)
        *pressure = 0;
    return getpagesize();
}
*/
import "C"
import "unsafe"

func sampleSystem() systemSample {
	var vm C.vm_statistics64_data_t
	var capacity C.uint64_t
	var pressure C.int
	page := int64(C.readVM(&vm, &capacity, &pressure))
	if page <= 0 || capacity == 0 {
		return systemSample{}
	}
	s := systemSample{
		capacity:  int64(capacity),
		pressured: pressure > 1, // normal = 1, warning = 2, critical = 4
		swapOut:   int64(vm.swapouts) * page,
	}
	pages := darwinHeadroom(int64(vm.free_count), int64(vm.speculative_count),
		int64(vm.inactive_count), int64(vm.external_page_count), s.pressured)
	s.available = min(s.capacity, pages*page)
	return s
}

func darwinHeadroom(free, speculative, inactive, external int64, pressured bool) int64 {
	// Mach includes speculative pages in free_count. Keep them out of
	// both estimates. The overlap of inactive and file-backed pages is
	// unknown, so credit only a fraction of its upper bound when healthy.
	free = max(0, free-speculative)
	if pressured {
		return free
	}
	return free + max(0, min(inactive, external)-speculative)/4
}

func residentBytes(pid int) int64 { return int64(C.residentBytes(C.int(pid))) }

func childPIDs(pid int) []int {
	for size := 32; ; size *= 2 {
		ids := make([]C.pid_t, size)
		n := int(C.proc_listchildpids(C.pid_t(pid), unsafe.Pointer(&ids[0]), C.int(size*C.sizeof_pid_t)))
		if n <= 0 {
			return nil
		}
		if n >= size {
			continue
		}
		children := make([]int, 0, n)
		for _, id := range ids[:n] {
			if id > 0 {
				children = append(children, int(id))
			}
		}
		return children
	}
}
