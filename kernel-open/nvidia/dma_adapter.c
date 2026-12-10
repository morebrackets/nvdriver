// SPDX-License-Identifier: MIT
#ifdef NV_RS_DMA_HOST_FIXTURE
#include "dma_mock.h"
#else
#include <linux/atomic.h>
#include <linux/device.h>
#include <linux/dma-mapping.h>
#include <linux/errno.h>
#include <linux/kernel.h>
#include <linux/mm.h>
#include <linux/mutex.h>
#include <linux/overflow.h>
#include <linux/slab.h>
#include "pci_adapter.h"
#endif
#include "dma_adapter.h"
#define NV_RS_DMA_SLOTS 64
#define NV_RS_DMA_MAX_MASK_BITS 64
/*
 * Per-allocation ceiling. No GSP boot request needs one huge coherent buffer: the
 * `kgspCreateRadix3` page tables are a separate 69,632-byte allocation for the
 * 580.178.04 TU10x container and the 30,469,792-byte `.fwimage` is requested in
 * 2 MiB runs whose addresses fill the level-2 PTEs, so the largest single request
 * on that path is one 2 MiB run. The cap is kept as a general upper sanity bound
 * for every caller of this adapter; the real limits remain the device DMA mask and
 * host fragmentation, which can still fail a request with -ENOMEM.
 */
#define NV_RS_DMA_MAX_BYTES (64UL * 1024 * 1024)
struct nv_rs_dma_slot {
    u64 token, bytes, alignment;
    size_t allocated;
    void *cpu;
    dma_addr_t dma;
    bool mapped;
};
struct nv_rs_dma_context {
    struct device *device;
    struct nv_rs_pci *pci;
    bool pci_abandoned;
    bool device_ref_held;
    size_t retained_bytes;
    struct mutex lock;
    u64 mask;
    struct nv_rs_dma_slot slots[NV_RS_DMA_SLOTS];
};
static DEFINE_MUTEX(nv_rs_dma_quarantine_lock);
static unsigned int nv_rs_dma_retained_contexts;
static u64 nv_rs_dma_retained_bytes_total;
static struct nv_rs_dma_context *nv_rs_dma_abandoned[NV_RS_DMA_MAX_RETAINED_CONTEXTS];
static struct device *nv_rs_dma_swept_devs[NV_RS_DMA_MAX_RETAINED_CONTEXTS];
static bool nv_rs_dma_device_was_swept_locked(struct device *dev)
{
    unsigned int i;
    for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
        if (nv_rs_dma_swept_devs[i] == dev)
            return true;
    }
    return false;
}
static void nv_rs_dma_mark_device_swept_locked(struct device *dev)
{
    unsigned int i, free_idx = NV_RS_DMA_MAX_RETAINED_CONTEXTS;
    for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
        if (nv_rs_dma_swept_devs[i] == dev)
            return;
        if (!nv_rs_dma_swept_devs[i] && free_idx == NV_RS_DMA_MAX_RETAINED_CONTEXTS)
            free_idx = i;
    }
    if (free_idx < NV_RS_DMA_MAX_RETAINED_CONTEXTS)
        nv_rs_dma_swept_devs[free_idx] = dev;
}
static void nv_rs_dma_clear_device_swept(struct device *dev)
{
    unsigned int i;
    mutex_lock(&nv_rs_dma_quarantine_lock);
    for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
        if (nv_rs_dma_swept_devs[i] == dev)
            nv_rs_dma_swept_devs[i] = NULL;
    }
    mutex_unlock(&nv_rs_dma_quarantine_lock);
}
static bool nv_rs_dma_device_can_unmap(struct device *dev)
{
    if (!dev) return false;
#ifdef NV_RS_DMA_HOST_FIXTURE
    return !dev->detached;
#else
    /* Coherent DMA unmap requires the device to still be registered on its bus
     * with an intact IOMMU group/domain (true during PCI .remove(), false after
     * device_del() tears down bus/IOMMU state). */
    return device_is_registered(dev) && dev->bus != NULL;
#endif
}
static atomic64_t nv_rs_dma_next_token = ATOMIC64_INIT(1);
static u64 allocate_token(void)
{
    s64 old = atomic64_read(&nv_rs_dma_next_token);
    for (;;) {
        s64 previous;
        if (old <= 0 || old == S64_MAX) return 0;
        previous = atomic64_cmpxchg(&nv_rs_dma_next_token, old, old + 1);
        if (previous == old) return (u64)old;
        old = previous;
    }
}
/*
 * A context is owned either through a PCI lease (ctx->pci != NULL: DMA user
 * count plus PCI reference) or, for platform GPUs such as Tegra194 GV11B,
 * through a plain struct device reference (ctx->pci == NULL).
 */
static void context_release_owner(struct device *dev, struct nv_rs_pci *pci)
{
    if (pci) {
        nv_rs_pci_dma_release(pci);
        nv_rs_pci_put(pci);
    } else {
        put_device(dev);
    }
}
static bool context_removed(const struct nv_rs_dma_context *ctx)
{
    return ctx->pci_abandoned || (ctx->pci && nv_rs_pci_is_removed(ctx->pci));
}
/* Consumes the owner reference on failure. */
static int context_init(struct device *dev, struct nv_rs_pci *pci, unsigned int bits,
                        struct nv_rs_dma_context **result)
{
    struct nv_rs_dma_context *ctx;
    u64 mask;
    int error;
    if (!dev || bits == 0 || bits > NV_RS_DMA_MAX_MASK_BITS || !dev->dma_mask) {
        error = -EINVAL;
        goto fail;
    }
    if (pci && nv_rs_pci_is_removed(pci)) {
        error = -ENODEV;
        goto fail;
    }
    mask = DMA_BIT_MASK(bits);
    if (mask > *dev->dma_mask || mask > dev->coherent_dma_mask) {
        error = -ERANGE;
        goto fail;
    }
    ctx = kzalloc(sizeof(*ctx), GFP_KERNEL);
    if (!ctx) {
        error = -ENOMEM;
        goto fail;
    }
    ctx->device = dev;
    ctx->pci = pci;
    mutex_init(&ctx->lock);
    ctx->mask = mask;
    nv_rs_dma_clear_device_swept(dev);
    *result = ctx;
    return 0;
fail:
    context_release_owner(dev, pci);
    return error;
}
static void context_destroy(struct nv_rs_dma_context *ctx)
{
    struct device *dev = ctx->device;
    bool put_dev = ctx->pci_abandoned && ctx->device_ref_held;
#ifndef NV_RS_DMA_HOST_FIXTURE
    mutex_destroy(&ctx->lock);
#endif
    if (!ctx->pci_abandoned)
        context_release_owner(ctx->device, ctx->pci);
    kfree(ctx);
    if (put_dev)
        put_device(dev);
}
int nv_rs_dma_context_create(struct nv_rs_pci *pci, unsigned int bits,
                            struct nv_rs_dma_context **result)
{
    int error;
    BUILD_BUG_ON(sizeof(struct nv_rs_dma_backing) != 40);
    BUILD_BUG_ON(sizeof(struct nv_rs_dma_mapping) != 24);
    if (!result) return -EINVAL;
    *result = NULL;
    if (!pci || !nv_rs_pci_get(pci)) return -ENODEV;
    error = nv_rs_pci_dma_acquire(pci, bits);
    if (error) { nv_rs_pci_put(pci); return error; }
    return context_init(nv_rs_pci_device(pci), pci, bits, result);
}
int nv_rs_dma_context_create_dev(struct device *dev, unsigned int bits,
                                 struct nv_rs_dma_context **result)
{
    if (!result) return -EINVAL;
    *result = NULL;
    if (!dev) return -ENODEV;
    return context_init(get_device(dev), NULL, bits, result);
}
int nv_rs_dma_context_close(struct nv_rs_dma_context *ctx)
{
    unsigned int i;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i)
        if (ctx->slots[i].cpu) { mutex_unlock(&ctx->lock); return -EBUSY; }
    mutex_unlock(&ctx->lock);
    context_destroy(ctx);
    return 0;
}
int nv_rs_dma_context_force_close(struct nv_rs_dma_context *ctx, unsigned int *freed)
{
    unsigned int i, count = 0;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    if (ctx->pci_abandoned) {
        mutex_unlock(&ctx->lock);
        return -ENODEV;
    }
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        struct nv_rs_dma_slot *s = &ctx->slots[i];
        if (!s->cpu) continue;
        dma_free_coherent(ctx->device, s->allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s));
        ++count;
    }
    mutex_unlock(&ctx->lock);
    if (freed) *freed = count;
    context_destroy(ctx);
    return 0;
}
unsigned int nv_rs_dma_context_live(struct nv_rs_dma_context *ctx)
{
    unsigned int i, count = 0;
    if (!ctx) return 0;
    mutex_lock(&ctx->lock);
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i)
        if (ctx->slots[i].cpu) ++count;
    mutex_unlock(&ctx->lock);
    return count;
}
void nv_rs_dma_context_leaked(struct nv_rs_dma_context *ctx)
{
    bool abandoned;
    if (!ctx) return;
    mutex_lock(&ctx->lock);
    abandoned = ctx->pci_abandoned;
    mutex_unlock(&ctx->lock);
    if (abandoned) return;
    dev_warn(ctx->device,
             "nvidia_rs: a DMA context was dropped open with %u allocations; its memory and its device reference are kept\n",
             nv_rs_dma_context_live(ctx));
}
int nv_rs_dma_context_abandon_pci(struct nv_rs_dma_context *ctx)
{
    struct nv_rs_pci *pci;
    struct device *dev;
    unsigned int i, live = 0;
    size_t bytes = 0;
    u64 next_bytes = 0;
    int quiesce_err;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    dev = ctx->device;
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        if (ctx->slots[i].cpu) {
            ++live;
            bytes += ctx->slots[i].allocated;
        }
    }
    pci = ctx->pci;
    if (!pci) {
        mutex_unlock(&ctx->lock);
        return 0;
    }
    /* Verify PCIe DMA quiescence (bus master cleared + pending transactions
     * drained) before releasing the PCI lease. If quiescence cannot be
     * verified, fail closed and keep the PCI lease so BAR0 cannot pass to a
     * new owner while the device may still be mastering DMA. */
    quiesce_err = nv_rs_pci_quiesce_retained_dma(pci);
    if (quiesce_err) {
        mutex_unlock(&ctx->lock);
        dev_warn_ratelimited(dev,
                 "nvidia_rs: quarantined DMA context retaining %u allocations; PCIe DMA quiesce failed, keeping PCI lease\n",
                 live);
        return quiesce_err;
    }
    if (live > 0) {
        unsigned int slot_idx = NV_RS_DMA_MAX_RETAINED_CONTEXTS;
        mutex_lock(&nv_rs_dma_quarantine_lock);
        /* Fail closed if coherent unmapping is no longer available on this device. */
        if (!nv_rs_dma_device_can_unmap(dev)) {
            mutex_unlock(&nv_rs_dma_quarantine_lock);
            mutex_unlock(&ctx->lock);
            return -ENODEV;
        }
        /* If .remove() already swept this device while coherent unmapping is still
         * live, reclaim the quiesced allocations directly instead of publishing
         * after the sweep (which would strand a device ref and quota slot) or
         * returning -ENODEV forever to a retrying retirement worker (#1038). */
        if (nv_rs_pci_is_removed(pci) && nv_rs_dma_device_was_swept_locked(dev)) {
            mutex_unlock(&nv_rs_dma_quarantine_lock);
            for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
                struct nv_rs_dma_slot *s = &ctx->slots[i];
                if (!s->cpu) continue;
                dma_free_coherent(dev, s->allocated, s->cpu, s->dma);
                memset(s, 0, sizeof(*s));
            }
            ctx->pci = NULL;
            ctx->pci_abandoned = true;
            mutex_unlock(&ctx->lock);
            context_destroy(ctx);
            dev_warn(dev,
                     "nvidia_rs: reclaimed %u quiesced DMA allocations inline after post-remove sweep; releasing PCI lease\n",
                     live);
            nv_rs_pci_dma_release(pci);
            nv_rs_pci_put(pci);
            return 0;
        }
        for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
            if (!nv_rs_dma_abandoned[i]) {
                slot_idx = i;
                break;
            }
        }
        if (slot_idx >= NV_RS_DMA_MAX_RETAINED_CONTEXTS ||
            nv_rs_dma_retained_contexts >= NV_RS_DMA_MAX_RETAINED_CONTEXTS ||
            check_add_overflow(nv_rs_dma_retained_bytes_total, (u64)bytes, &next_bytes) ||
            next_bytes > NV_RS_DMA_MAX_RETAINED_BYTES) {
            mutex_unlock(&nv_rs_dma_quarantine_lock);
            mutex_unlock(&ctx->lock);
            dev_warn_ratelimited(dev,
                     "nvidia_rs: quarantined DMA retention cap reached (%u live allocations); keeping PCI lease\n",
                     live);
            return -ENOSPC;
        }
        /* Pin struct device BEFORE dropping the PCI lease so a later verified
         * reclamation during .remove() (while the IOMMU domain is still live)
         * can safely call dma_free_coherent (#1038). */
        get_device(dev);
        ctx->device_ref_held = true;
        ctx->retained_bytes = bytes;
        nv_rs_dma_abandoned[slot_idx] = ctx;
        nv_rs_dma_retained_contexts++;
        nv_rs_dma_retained_bytes_total = next_bytes;
        mutex_unlock(&nv_rs_dma_quarantine_lock);
    }
    ctx->pci = NULL;
    ctx->pci_abandoned = true;
    mutex_unlock(&ctx->lock);
    /* Do not dereference `ctx` after releasing `ctx->lock`: once published in
     * `nv_rs_dma_abandoned[]`, a concurrent `.remove()` sweep can reclaim and
     * free `ctx` immediately; `dev` stays pinned via `pci` until put below. */
    dev_warn(dev,
             "nvidia_rs: quarantined DMA context retaining %u allocations; DMA quiesced, releasing PCI lease\n",
             live);
    nv_rs_pci_dma_release(pci);
    nv_rs_pci_put(pci);
    return 0;
}
static int nv_rs_dma_reclaim_claimed(struct nv_rs_dma_context *ctx,
                                     unsigned int *freed)
{
    unsigned int i, count = 0;
    size_t retained;
    bool accounted;
    mutex_lock(&ctx->lock);
    if (!ctx->pci_abandoned) {
        mutex_unlock(&ctx->lock);
        return -EINVAL;
    }
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        struct nv_rs_dma_slot *s = &ctx->slots[i];
        if (!s->cpu) continue;
        dma_free_coherent(ctx->device, s->allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s));
        ++count;
    }
    accounted = ctx->device_ref_held;
    retained = ctx->retained_bytes;
    ctx->retained_bytes = 0;
    mutex_unlock(&ctx->lock);
    if (accounted) {
        mutex_lock(&nv_rs_dma_quarantine_lock);
        if (nv_rs_dma_retained_contexts > 0)
            nv_rs_dma_retained_contexts--;
        if (nv_rs_dma_retained_bytes_total >= retained)
            nv_rs_dma_retained_bytes_total -= retained;
        else
            nv_rs_dma_retained_bytes_total = 0;
        mutex_unlock(&nv_rs_dma_quarantine_lock);
    }
    if (freed) *freed = count;
    /* context_destroy frees ctx and drops the retained struct device reference
     * AFTER every dma_free_coherent call above has completed. */
    context_destroy(ctx);
    return 0;
}
int nv_rs_dma_context_reclaim_abandoned(struct nv_rs_dma_context *ctx,
                                        bool isolation_verified,
                                        unsigned int *freed)
{
    unsigned int i;
    bool abandoned, accounted;
    if (!ctx) return -EINVAL;
    if (!isolation_verified) return -EBUSY;
    mutex_lock(&ctx->lock);
    abandoned = ctx->pci_abandoned;
    accounted = ctx->device_ref_held;
    mutex_unlock(&ctx->lock);
    if (!abandoned) return -EINVAL;
    /* Refuse reclamation once the device has left its bus and its IOMMU domain
     * may already be torn down. */
    if (!nv_rs_dma_device_can_unmap(ctx->device)) return -ENODEV;
    if (accounted) {
        bool claimed = false;
        mutex_lock(&nv_rs_dma_quarantine_lock);
        for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
            if (nv_rs_dma_abandoned[i] == ctx) {
                nv_rs_dma_abandoned[i] = NULL;
                claimed = true;
                break;
            }
        }
        mutex_unlock(&nv_rs_dma_quarantine_lock);
        if (!claimed) return -EINVAL;
    }
    return nv_rs_dma_reclaim_claimed(ctx, freed);
}
int nv_rs_dma_reclaim_device_abandoned(struct device *dev,
                                       bool isolation_verified,
                                       unsigned int *reclaimed_contexts)
{
    struct nv_rs_dma_context *claimed[NV_RS_DMA_MAX_RETAINED_CONTEXTS];
    unsigned int i, count = 0;
    if (reclaimed_contexts) *reclaimed_contexts = 0;
    if (!dev) return -EINVAL;
    if (!isolation_verified) return -EBUSY;
    if (!nv_rs_dma_device_can_unmap(dev)) return -ENODEV;
    mutex_lock(&nv_rs_dma_quarantine_lock);
    nv_rs_dma_mark_device_swept_locked(dev);
    for (i = 0; i < NV_RS_DMA_MAX_RETAINED_CONTEXTS; ++i) {
        if (nv_rs_dma_abandoned[i] && nv_rs_dma_abandoned[i]->device == dev) {
            claimed[count++] = nv_rs_dma_abandoned[i];
            nv_rs_dma_abandoned[i] = NULL;
        }
    }
    mutex_unlock(&nv_rs_dma_quarantine_lock);
    for (i = 0; i < count; ++i) {
        unsigned int freed = 0;
        (void)nv_rs_dma_reclaim_claimed(claimed[i], &freed);
    }
    if (reclaimed_contexts) *reclaimed_contexts = count;
    return 0;
}
unsigned int nv_rs_dma_retained_context_count(void)
{
    unsigned int count;
    mutex_lock(&nv_rs_dma_quarantine_lock);
    count = nv_rs_dma_retained_contexts;
    mutex_unlock(&nv_rs_dma_quarantine_lock);
    return count;
}
u64 nv_rs_dma_retained_bytes(void)
{
    u64 bytes;
    mutex_lock(&nv_rs_dma_quarantine_lock);
    bytes = nv_rs_dma_retained_bytes_total;
    mutex_unlock(&nv_rs_dma_quarantine_lock);
    return bytes;
}
static struct nv_rs_dma_slot *lookup(struct nv_rs_dma_context *ctx,
                                     const struct nv_rs_dma_backing *backing)
{
    unsigned int i;
    if (!backing || backing->token == 0 || backing->reserved != 0 || backing->coherent != 1)
        return NULL;
    for (i = 0; i < NV_RS_DMA_SLOTS; ++i) {
        struct nv_rs_dma_slot *s = &ctx->slots[i];
        if (s->cpu && s->token == backing->token &&
            backing->cpu_token == s->token && s->bytes == backing->bytes &&
            s->alignment == backing->alignment)
            return s;
    }
    return NULL;
}
static bool mapping_matches(const struct nv_rs_dma_slot *s,
                             const struct nv_rs_dma_mapping *mapping)
{
    return mapping && mapping->token == s->token && mapping->address == s->dma &&
           mapping->bytes == s->bytes;
}
int nv_rs_dma_allocate(struct nv_rs_dma_context *ctx, u64 bytes, u64 alignment,
                       struct nv_rs_dma_backing *result)
{
    unsigned int i;
    size_t allocated;
    u64 last, token;
    struct nv_rs_dma_slot *s;
    if (!ctx || !result || bytes == 0 || bytes > NV_RS_DMA_MAX_BYTES ||
        alignment < PAGE_SIZE || alignment > NV_RS_DMA_MAX_BYTES ||
        !is_power_of_2(alignment)) return -EINVAL;
    allocated = max_t(size_t, (size_t)bytes, (size_t)alignment);
    mutex_lock(&ctx->lock);
    if (context_removed(ctx)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    token = allocate_token();
    if (!token) { mutex_unlock(&ctx->lock); return -ENOSPC; }
    for (i = 0; i < NV_RS_DMA_SLOTS && ctx->slots[i].cpu; ++i) {}
    if (i == NV_RS_DMA_SLOTS) { mutex_unlock(&ctx->lock); return -ENOSPC; }
    s = &ctx->slots[i];
    s->cpu = dma_alloc_coherent(ctx->device, allocated, &s->dma, GFP_KERNEL);
    if (!s->cpu) { mutex_unlock(&ctx->lock); return -ENOMEM; }
    if (context_removed(ctx)) {
        dma_free_coherent(ctx->device, allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return -ENODEV;
    }
    if (((u64)s->dma & (alignment - 1)) ||
        check_add_overflow((u64)s->dma, bytes - 1, &last) || last > ctx->mask) {
        dma_free_coherent(ctx->device, allocated, s->cpu, s->dma);
        memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return -ERANGE;
    }
    s->token = token;
    s->bytes = bytes; s->alignment = alignment; s->allocated = allocated; s->mapped = false;
    /* Memory may contain data from earlier allocations; initialize before any
     * caller can publish mappings or DMA descriptors referencing this backing. */
    memset(s->cpu, 0, allocated);
    *result = (struct nv_rs_dma_backing){ .token = s->token, .cpu_token = s->token,
              .bytes = bytes, .alignment = alignment, .coherent = 1 };
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_map(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                  struct nv_rs_dma_mapping *result)
{
    struct nv_rs_dma_slot *s;
    if (!ctx || !result) return -EINVAL;
    mutex_lock(&ctx->lock);
    if (context_removed(ctx)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || s->mapped) { mutex_unlock(&ctx->lock); return s ? -EBUSY : -EINVAL; }
    /* dma_alloc_coherent already established the actual mapping. */
    dma_wmb(); /* Publish initialized coherent backing before handing out DMA identity. */
    s->mapped = true;
    *result = (struct nv_rs_dma_mapping){.token = s->token, .address = s->dma, .bytes = s->bytes};
    mutex_unlock(&ctx->lock); return 0;
}
static int sync_range(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                      const struct nv_rs_dma_mapping *mapping, u64 offset, u64 bytes,
                      bool for_device)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || bytes == 0 || check_add_overflow(offset, bytes, &end)) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping) || end > s->bytes) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    /* Coherent memory needs no streaming DMA sync, but ordering remains explicit.
     * Neither barrier waits for GPU work; caller must retain in-flight pins. */
    if (for_device) dma_wmb(); else dma_rmb();
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_sync_device(struct nv_rs_dma_context *c, const struct nv_rs_dma_backing *b,
                          const struct nv_rs_dma_mapping *m, u64 o, u64 n)
{ return sync_range(c, b, m, o, n, true); }
int nv_rs_dma_sync_cpu(struct nv_rs_dma_context *c, const struct nv_rs_dma_backing *b,
                       const struct nv_rs_dma_mapping *m, u64 o, u64 n)
{ return sync_range(c, b, m, o, n, false); }
int nv_rs_dma_unmap(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                    const struct nv_rs_dma_mapping *mapping)
{
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    if (ctx->pci_abandoned) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping)) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    /* Logical unmap only: coherent mapping exists until release. No GPU or IOMMU
     * quiescence is implied. The owner must remove GPU PTEs and drain work first. */
    s->mapped = false;
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_release(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b)
{
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock);
    if (ctx->pci_abandoned) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || s->mapped) { mutex_unlock(&ctx->lock); return s ? -EBUSY : -EINVAL; }
    dma_free_coherent(ctx->device, s->allocated, s->cpu, s->dma);
    memset(s, 0, sizeof(*s)); mutex_unlock(&ctx->lock); return 0;
}

int nv_rs_dma_read(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                    u64 offset, void *destination, u64 bytes)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || (!destination && bytes) || check_add_overflow(offset, bytes, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || end > s->bytes) { mutex_unlock(&ctx->lock); return -EINVAL; }
    if (bytes) {
        /* Coherent DMA allocations are already mapped non-cacheable/coherent on
         * non-coherent ARM64; only memory barriers are valid (never dma_sync_single_*). */
        dma_rmb();
        memcpy(destination, (char *)s->cpu + offset, (size_t)bytes);
    }
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_write(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                     u64 offset, const void *source, u64 bytes)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || (!source && bytes) || check_add_overflow(offset, bytes, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || end > s->bytes) { mutex_unlock(&ctx->lock); return -EINVAL; }
    if (bytes) {
        memcpy((char *)s->cpu + offset, source, (size_t)bytes);
        dma_wmb();
    }
    mutex_unlock(&ctx->lock); return 0;
}

/* No implicit DMA ordering here: the owner must order valid/payload/GET using
 * sync_cpu/sync_device at the protocol boundaries, not before header reads. */
static int shared_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                       const struct nv_rs_dma_mapping *mapping, u64 offset,
                       u32 *value, bool write)
{
    struct nv_rs_dma_slot *s;
    u64 end;
    if (!ctx || !value || (offset & 3) || check_add_overflow(offset, 4ULL, &end))
        return -EINVAL;
    mutex_lock(&ctx->lock);
    if (context_removed(ctx)) { mutex_unlock(&ctx->lock); return -ENODEV; }
    s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, mapping) || end > s->bytes) {
        mutex_unlock(&ctx->lock); return -EINVAL;
    }
    if (write) WRITE_ONCE(*(u32 *)((char *)s->cpu + offset), *value);
    else *value = READ_ONCE(*(u32 *)((char *)s->cpu + offset));
    mutex_unlock(&ctx->lock); return 0;
}
int nv_rs_dma_read_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                        const struct nv_rs_dma_mapping *m, u64 offset, u32 *value)
{ return shared_word(ctx, b, m, offset, value, false); }
int nv_rs_dma_write_word(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                         const struct nv_rs_dma_mapping *m, u64 offset, u32 value)
{ return shared_word(ctx, b, m, offset, &value, true); }

int nv_rs_dma_cpu_ptr(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b,
                      const struct nv_rs_dma_mapping *m, void **cpu_out, u64 *bytes_out)
{
    struct nv_rs_dma_slot *s;
    if (!ctx || !cpu_out || !bytes_out)
        return -EINVAL;
    *cpu_out = NULL;
    *bytes_out = 0;
    mutex_lock(&ctx->lock);
    if (context_removed(ctx)) {
        mutex_unlock(&ctx->lock);
        return -ENODEV;
    }
    s = lookup(ctx, b);
    if (!s || !s->mapped || !mapping_matches(s, m)) {
        mutex_unlock(&ctx->lock);
        return -EINVAL;
    }
    *cpu_out = s->cpu;
    *bytes_out = s->bytes;
    mutex_unlock(&ctx->lock);
    return 0;
}

int nv_rs_dma_flush_sysmem(struct nv_rs_dma_context *ctx, const struct nv_rs_dma_backing *b)
{
    struct nv_rs_dma_slot *s;
    if (!ctx) return -EINVAL;
    mutex_lock(&ctx->lock); s = lookup(ctx, b);
    if (!s || !s->mapped) { mutex_unlock(&ctx->lock); return -EINVAL; }
    /* Exact580 SYSTEM_MEMORY kbusFlushSingle path: full CPU fence. Coherent DMA
     * allocations are already non-cacheable/coherent on ARM64. */
    mb();
    mutex_unlock(&ctx->lock); return 0;
}
