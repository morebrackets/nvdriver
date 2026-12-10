/* SPDX-License-Identifier: MIT */
#ifndef NV_RS_DMA_ADAPTER_H
#define NV_RS_DMA_ADAPTER_H
#include <linux/types.h>
struct device;
struct nv_rs_pci;
struct nv_rs_dma_context;
struct nv_rs_dma_backing {
    u64 token, cpu_token, bytes, alignment;
    u32 coherent, reserved;
};
struct nv_rs_dma_mapping { u64 token, address, bytes; };
/* Caller must own/enabled device and negotiate its DMA masks before creation.
 * Context holds a PCI lease; close succeeds only after every allocation
 * has been explicitly unmapped and freed. Never call on a foreign-owned GPU.
 * The owner serializes close against every context operation; the internal
 * mutex serializes slot operations, not raw-pointer context lifetime.
 * PCI references do not pin module text; the enclosing GPU/driver owner must
 * keep code loaded until the context is closed. */
int nv_rs_dma_context_create(struct nv_rs_pci *, unsigned int dma_bits,
                            struct nv_rs_dma_context **);
/* Platform GPUs without a PCI lease (Tegra194 GV11B). The caller has already
 * negotiated dev's DMA masks; the context holds a get_device() reference that
 * close drops with put_device(). There is no removal state: allocation and
 * mapping never report -ENODEV, so the owner must close before unbinding. */
int nv_rs_dma_context_create_dev(struct device *dev, unsigned int dma_bits,
                                 struct nv_rs_dma_context **);
int nv_rs_dma_context_close(struct nv_rs_dma_context *);
/* Last resort when close returns -EBUSY: frees every allocation still held,
 * mapped or not, then closes. Only for an owner that has established that the
 * device can no longer reach system memory (bus mastering off, or removed);
 * otherwise the device writes into freed pages. Stores the number freed. */
int nv_rs_dma_context_force_close(struct nv_rs_dma_context *, unsigned int *freed);
/* Allocations the context still holds. */
unsigned int nv_rs_dma_context_live(struct nv_rs_dma_context *);
/* Reports a context whose owner let go of it without closing it. Nothing is
 * freed: the memory may still be in use by the device. */
void nv_rs_dma_context_leaked(struct nv_rs_dma_context *);
/* Explicit upper bounds on coherent DMA retained across detached quarantined contexts (#1038). */
#define NV_RS_DMA_MAX_RETAINED_CONTEXTS 8U
#define NV_RS_DMA_MAX_RETAINED_BYTES (512UL * 1024 * 1024)
/* Quarantines a PCI-owned DMA context whose allocations must remain pinned in
 * physical memory (e.g., after an unconfirmed falcon stop on GSP boot failure),
 * while releasing the PCI lease reference so unbind/rmmod can release BAR0 (#739).
 * Pins a `struct device` reference before dropping the PCI lease so a later
 * verified reclamation can safely call `dma_free_coherent` (#1038). Returns
 * -ENOSPC and keeps the PCI lease if the global retention budget is exhausted. */
int nv_rs_dma_context_abandon_pci(struct nv_rs_dma_context *);
/* Reclaims coherent allocations from an abandoned DMA context once permanent
 * device isolation or a confirmed Falcon stop has been verified (#1038). Fails
 * closed with -EBUSY if `isolation_verified` is false, or -ENODEV if the device
 * has already left its bus and no longer has a valid IOMMU domain. Frees every
 * coherent allocation before releasing the retained `struct device` reference. */
int nv_rs_dma_context_reclaim_abandoned(struct nv_rs_dma_context *,
                                        bool isolation_verified,
                                        unsigned int *freed);
/* Production recovery path invoked from PCI .remove() while `dev` is still
 * registered on its bus with an intact IOMMU group/domain: reclaims every
 * abandoned context owned by `dev` once bus-master isolation is verified,
 * freeing coherent backing and restoring the global retention quota (#1038). */
int nv_rs_dma_reclaim_device_abandoned(struct device *dev,
                                       bool isolation_verified,
                                       unsigned int *reclaimed_contexts);
unsigned int nv_rs_dma_retained_context_count(void);
u64 nv_rs_dma_retained_bytes(void);
int nv_rs_dma_allocate(struct nv_rs_dma_context *, u64 bytes, u64 alignment,
                       struct nv_rs_dma_backing *);
int nv_rs_dma_map(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                  struct nv_rs_dma_mapping *);
int nv_rs_dma_sync_device(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                          const struct nv_rs_dma_mapping *, u64 offset, u64 bytes);
int nv_rs_dma_sync_cpu(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                       const struct nv_rs_dma_mapping *, u64 offset, u64 bytes);
int nv_rs_dma_unmap(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                    const struct nv_rs_dma_mapping *);
int nv_rs_dma_release(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *);
/* CPU access to coherent backing. Buffers are validated kernel memory, never
 * user pointers. Caller proves GPU quiescence/ownership for the copied range. */
int nv_rs_dma_read(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                    u64 offset, void *destination, u64 bytes);
int nv_rs_dma_write(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                     u64 offset, const void *source, u64 bytes);
/* Device-shared coherent words: aligned native 32-bit access only, validated
 * against both live backing and mapping. Caller owns the device protocol:
 * acquire barrier AFTER observing valid, no producer reuse before GET, and
 * store barrier BEFORE publishing GET. These functions do not quiesce DMA.
 * They sleep on the context mutex and cannot run in hardirq context. */
int nv_rs_dma_read_word(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                        const struct nv_rs_dma_mapping *, u64 offset, u32 *value);
int nv_rs_dma_write_word(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                         const struct nv_rs_dma_mapping *, u64 offset, u32 value);
/* Returns the direct kernel virtual address and byte size of a mapped coherent
 * backing for lockless ring-buffer polling (e.g. GSP CMDQ/MSGQ). Caller must
 * clear its cached pointer before unmapping or releasing the backing. */
int nv_rs_dma_cpu_ptr(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *,
                      const struct nv_rs_dma_mapping *, void **cpu_out, u64 *bytes_out);
/* Full system-memory publication fence; not a GPU cache/TLB invalidation. */
int nv_rs_dma_flush_sysmem(struct nv_rs_dma_context *, const struct nv_rs_dma_backing *);
#endif
