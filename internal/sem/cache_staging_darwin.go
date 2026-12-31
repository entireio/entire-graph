//go:build darwin && cgo

package sem

/*
#include <dispatch/dispatch.h>
#include <errno.h>
#include <libproc.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>
#include <time.h>

// Old writers use private staging files without advisory locks. Check
// every job of the owner, once per batch. A global path query would
// also scan every mapped region for every file.
struct target {
    char *path;
    uint64_t ino;
    uint32_t dev;
    int busy;
};

struct batch {
    struct target *files;
    int count;
    uint64_t deadline;
    int pids[4096];
    atomic_int failed;
};

static void checkProcess(void *ctx, size_t i) {
    struct batch *b = ctx;
    if (atomic_load(&b->failed)) return;
    if (b->deadline && clock_gettime_nsec_np(CLOCK_MONOTONIC) >= b->deadline) goto fail;
    int pid = b->pids[i];
    b->pids[i] = 0;
    struct proc_fdinfo fds[8192];
    errno = 0;
    int size = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, sizeof fds);
    if (!size && (!errno || errno == ESRCH)) return;
    if (size <= 0 || size >= sizeof fds) goto fail;
    for (int j = 0; j < size / sizeof(*fds); j++) {
        if (fds[j].proc_fdtype != PROX_FDTYPE_VNODE) continue;
        struct vnode_fdinfo data;
        errno = 0;
        int bytes = proc_pidfdinfo(pid, fds[j].proc_fd, PROC_PIDFDVNODEINFO, &data, sizeof data);
        if (bytes != sizeof data) {
            if (errno == EBADF || errno == ESRCH || errno == ENOENT) continue;
            // Restricted descriptors require a path query for this job.
            if (errno != EPERM) goto fail;
            int group = getpgid(pid);
            if (group < 0 && errno == ESRCH) return;
            if (group < 0) goto fail;
            b->pids[i] = group;
            return;
        }
        for (int k = 0; k < b->count; k++) {
            struct target *f = &b->files[k];
            if (data.pvi.vi_stat.vst_dev == f->dev && data.pvi.vi_stat.vst_ino == f->ino)
                __atomic_store_n(&f->busy, 1, __ATOMIC_RELAXED);
        }
    }
    return;
fail:
    atomic_store(&b->failed, 1);
}

static void checkGroup(void *ctx, size_t i) {
    struct batch *b = ctx;
    struct target *f = &b->files[i % b->count];
    if (b->deadline && clock_gettime_nsec_np(CLOCK_MONOTONIC) >= b->deadline) {
        atomic_store(&b->failed, 1);
        return;
    }
    int holder;
    if (proc_listpidspath(PROC_PGRP_ONLY, b->pids[i / b->count], f->path,
            PROC_LISTPIDSPATH_EXCLUDE_EVTONLY, &holder, sizeof holder) != 0)
        __atomic_store_n(&f->busy, 1, __ATOMIC_RELAXED);
}

static int checkWriters(struct target *files, int count, uint64_t remaining) {
    struct batch b = {.files = files, .count = count};
    if (remaining) b.deadline = clock_gettime_nsec_np(CLOCK_MONOTONIC) + remaining;
    int n = proc_listpids(PROC_UID_ONLY, geteuid(), b.pids, sizeof b.pids);
    if (n <= 0 || n >= sizeof b.pids) return 0;
    dispatch_queue_t queue = dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0);
    dispatch_apply_f(n/sizeof(int), queue, &b, checkProcess);
    if (atomic_load(&b.failed)) return 0;

    // Several protected processes can belong to the same job. Probe
    // each distinct group only once per candidate.
    int groups = 0;
    for (int i = 0; i < n/sizeof(int); i++) {
        int group = b.pids[i];
        if (!group) continue;
        int j = 0;
        while (j < groups && b.pids[j] != group) j++;
        if (j == groups) b.pids[groups++] = group;
    }
    if (groups) dispatch_apply_f(groups * count, queue, &b, checkGroup);
    return !atomic_load(&b.failed);
}
*/
import "C"

import (
	"os"
	"path/filepath"
	"syscall"
	"time"
	"unsafe"
)

func probeLegacyStaging(files []stagingFile, b *reclaimBudget) {
	targets := make([]C.struct_target, len(files))
	for i, f := range files {
		st, ok := f.info.Sys().(*syscall.Stat_t)
		if !ok || int(st.Uid) != os.Geteuid() || f.info.Mode().Perm()&022 != 0 {
			return
		}
		targets[i].path = C.CString(filepath.Join(f.dir.Name(), f.name))
		defer C.free(unsafe.Pointer(targets[i].path))
		targets[i].ino = C.uint64_t(st.Ino)
		targets[i].dev = C.uint32_t(st.Dev)
	}
	var remaining C.uint64_t
	if b != nil {
		left := time.Until(b.until)
		if left <= 0 {
			return
		}
		remaining = C.uint64_t(left)
	}
	if C.checkWriters(&targets[0], C.int(len(files)), remaining) != 0 {
		for i, t := range targets {
			files[i].idle = t.busy == 0
		}
	}
}
