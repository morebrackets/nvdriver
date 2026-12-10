import os
from pathlib import Path
import re
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]


def function(file, name):
    source = (ROOT / "kernel-open/nvidia" / file).read_text()
    return re.search(rf"(?m)^(?:static )?void {name}\([^;\n]*\)\n\{{[\s\S]*?\n\}}", source).group()


FIXTURE = r"""
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>

struct device { bool tree_backing, cpu_dma, rmapi_dma; };
struct nv_rs_pci { struct device dev; };
struct work_struct { int unused; };
struct delayed_work { struct work_struct work; };
struct nv_rs_gpu_owner { void *pci; void *gpu; struct delayed_work retry; bool retiring_dma; };

#define container_of(ptr, type, member) ((type *)((char *)(ptr) - offsetof(type, member)))
#define to_delayed_work(ptr) container_of(ptr, struct delayed_work, work)
#define READ_ONCE(x) (x)
#define WRITE_ONCE(x, v) ((x) = (v))
#define DECLARE_DELAYED_WORK(name, fn) struct delayed_work name
#define DEFINE_SPINLOCK(name) bool name
#define spin_lock_irqsave(lock, flags) do { (flags) = 0; assert(!*(lock)); *(lock) = true; } while (0)
#define spin_unlock_irqrestore(lock, flags) do { (void)(flags); assert(*(lock)); *(lock) = false; } while (0)
#define msecs_to_jiffies(ms) (ms)
#define atomic_read(x) (*(x))
#define wait_event(q, condition) assert(condition)

static bool drained, timer_pending, nv_rs_uvm_lock;
static struct nv_rs_pci pci;
static unsigned retries, released, callback_delay, pending_owners;
static void *cleanup_queue = (void *)1;
static struct nv_rs_gpu_owner owner;

static void destroy_workqueue(void *queue) { assert(queue && !timer_pending); }
static unsigned nv_rs_pci_gpu_id(void *lease) { assert(lease == &pci); return 7; }
static void mutex_lock(bool *lock) { assert(!*lock); *lock = true; }
static void mutex_unlock(bool *lock) { assert(*lock); *lock = false; }
static struct device *nv_rs_pci_device(struct nv_rs_pci *lease) { return &lease->dev; }
static void nv_rs_rmapi_allocs_unmap_dev(struct device *dev)
{
    assert(drained && dev->rmapi_dma);
    dev->rmapi_dma = false;
}
static void nv_rs_uvm_retire_gpu_page_trees(struct device *dev)
{
    assert(nv_rs_uvm_lock && drained && dev->tree_backing && dev->cpu_dma);
    dev->tree_backing = false;
}
static void nv_rs_uvm_unmap_gpu_dev(struct device *dev)
{
    assert(nv_rs_uvm_lock && drained && !dev->tree_backing && dev->cpu_dma);
    dev->cpu_dma = false;
}
void nv_rs_uvm_retire_pci_dma(struct device *dev);
void nv_rs_rmapi_retire_pci_dma(struct nv_rs_pci *lease);

static bool nv_rs_gpu_pm_retry_dma_leases(unsigned gpu)
{
    assert(gpu == 7);
    if (!drained)
        return false;
    nv_rs_rmapi_retire_pci_dma(&pci);
    return true;
}

static void schedule_retry(void *item) { assert(item == &owner); retries++; timer_pending = true; }
static void nv_rs_gpu_release_driver(void *gpu) { assert(gpu && pending_owners == 1); pending_owners--; released++; }
static void nv_rs_gpu_retry_cleanup(void *gpu) { assert(gpu && !"unexpected cleanup"); }

static void schedule_delayed_work(struct delayed_work *work, unsigned delay)
{
    assert(work);
    timer_pending = true;
    callback_delay = delay;
}

static void cancel_delayed_work_sync(struct delayed_work *work) { assert(work); timer_pending = false; }
"""

CHECKS = r"""
static void run_timer(void)
{
    assert(timer_pending);
    timer_pending = false;
    retry_worker(&owner.retry.work);
}

int main(void)
{
    pci.dev = (struct device){ true, true, true };
    owner = (struct nv_rs_gpu_owner){ .pci = &pci, .gpu = &owner, .retiring_dma = true };
    pending_owners = 1;
    retry_worker(&owner.retry.work);
    assert(retries == 1 && released == 0 && timer_pending);
    run_timer();
    assert(retries == 2 && released == 0 && timer_pending && owner.retiring_dma);
    assert(pci.dev.tree_backing && pci.dev.cpu_dma && pci.dev.rmapi_dma);
    drained = true;
    run_timer();
    nv_rs_gpu_owner_queue_destroy();
    assert(!cleanup_queue && !timer_pending && pending_owners == 0 && released == 1);
    assert(!pci.dev.tree_backing && !pci.dev.cpu_dma && !pci.dev.rmapi_dma);

    nv_rs_uvm_queue_backing_reclaim(false);
    assert(timer_pending && callback_delay == 0);
    timer_pending = false;
    nv_rs_uvm_queue_backing_reclaim(true);
    assert(timer_pending && callback_delay > 0);
    nv_rs_rmapi_stop_backing_reclaim();
    assert(!timer_pending);
    nv_rs_uvm_queue_backing_reclaim(true);
    nv_rs_uvm_queue_backing_reclaim(false);
    assert(!timer_pending);
}
"""


if __name__ == "__main__":
    rmapi = (ROOT / "kernel-open/nvidia/rmapi_node.c").read_text()
    reclaim = re.search(r"static DECLARE_DELAYED_WORK\(nv_rs_uvm_backing_reclaim_work,.*?\n#endif", rmapi, re.S)
    out = ROOT / "target/pci-bridge"
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory(dir=out) as work:
        src = Path(tmp) / "rmapi-workqueues.c"
        binary = Path(work) / "rmapi-workqueues"
        src.write_text("\n".join((
            FIXTURE,
            function("uvm_node.c", "nv_rs_uvm_retire_pci_dma"),
            function("rmapi_node.c", "nv_rs_rmapi_retire_pci_dma"),
            function("gpu_owner.c", "retry_worker"),
            function("gpu_owner.c", "nv_rs_gpu_owner_queue_destroy"),
            reclaim.group().removesuffix("\n#endif"),
            function("rmapi_node.c", "nv_rs_rmapi_stop_backing_reclaim"),
            CHECKS,
        )))
        subprocess.run(
            [os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror", src, "-o", binary],
            check=True,
        )
        subprocess.run([binary], check=True, timeout=5)
        print("DMA recovery, unconfirmed final drain, and reclaim shutdown passed")
