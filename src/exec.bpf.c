// SPDX-License-Identifier: GPL-2.0-only
#include <linux/bpf.h>
#include <bpf/bpf_helpers.h>

// CO-RE relocates only these fields against the running kernel's BTF.
#pragma clang attribute push(__attribute__((preserve_access_index)), apply_to = record)
struct qstr { const unsigned char *name; };
struct inode { unsigned long i_ino; };
struct super_block { unsigned int s_dev; };
struct dentry {
    struct dentry *d_parent;
    struct qstr d_name;
    struct inode *d_inode;
    struct super_block *d_sb;
};
struct path { struct dentry *dentry; };
struct file { struct path f_path; };
struct linux_binprm {
    struct file *file;
    const char *filename;
    const char *interp;
};
struct task_struct {
    int tgid;
    struct task_struct *real_parent;
    char comm[16];
};
#pragma clang attribute pop

struct event {
    __u64 boot_ns;
    __u32 uid, pid, ppid;
    char parent[16];
    __u32 length;
    char script[512];
    char path[1024];
};

struct {
    __uint(type, BPF_MAP_TYPE_RINGBUF);
    __uint(max_entries, 8 * 1024 * 1024);
} events SEC(".maps");

enum { STORE_INO, STORE_DEV, RING_FULL, PATH_ERROR };
struct {
    __uint(type, BPF_MAP_TYPE_ARRAY);
    __uint(max_entries, 4);
    __type(key, __u32);
    __type(value, __u64);
} state SEC(".maps");

static __always_inline __u64 *slot(__u32 key) {
    return bpf_map_lookup_elem(&state, &key);
}

static __always_inline void count(__u32 key) {
    __u64 *v = slot(key);
    if (v)
        __sync_fetch_and_add(v, 1);
}

SEC("tp_btf/sched_process_exec")
int record_exec(__u64 *ctx) {
    struct task_struct *task = (void *)ctx[0];
    struct linux_binprm *bprm = (void *)ctx[2];
    struct dentry *d = bprm->file->f_path.dentry;
    __u64 *ino = slot(STORE_INO), *dev = slot(STORE_DEV);
    if (!ino || !dev || d->d_sb->s_dev != *dev)
        return 0;

    struct event *e = bpf_ringbuf_reserve(&events, sizeof(*e), 0);
    if (!e) {
        count(RING_FULL);
        return 0;
    }

    // bpf_d_path is not available at this tracepoint. Capture the actual
    // opened file, leaf first, even for symlinks and very short-lived tasks.
    __u32 pos = 0;
    for (int i = 0; i < 20; i++) {
        if (d->d_inode->i_ino == *ino) {
            e->length = pos;
            e->boot_ns = bpf_ktime_get_boot_ns();
            e->uid = bpf_get_current_uid_gid();
            e->pid = task->tgid;
            e->ppid = task->real_parent->tgid;
            if (bpf_probe_read_kernel_str(e->parent, sizeof(e->parent), task->real_parent->comm) < 0)
                e->parent[0] = 0;
            e->script[0] = 0;
            if (bprm->filename != bprm->interp) {
                long n = bpf_probe_read_kernel_str(e->script, sizeof(e->script), bprm->filename);
                if (n <= 0 || n >= sizeof(e->script))
                    e->script[0] = 0;
            }
            bpf_ringbuf_submit(e, 0);
            return 0;
        }
        if (d == d->d_parent)
            goto discard;
        if (pos > sizeof(e->path) - 256)
            break;
        long n = bpf_probe_read_kernel_str(e->path + pos, 256, d->d_name.name);
        if (n <= 1 || n > 256)
            break;
        pos += n;
        d = d->d_parent;
    }
    count(PATH_ERROR);
discard:
    bpf_ringbuf_discard(e, 0);
    return 0;
}

char LICENSE[] SEC("license") = "GPL";
