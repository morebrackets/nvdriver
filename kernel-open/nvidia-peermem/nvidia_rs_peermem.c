// SPDX-License-Identifier: MIT
/*
 * Standalone GPUDirect RDMA peermem shim for QuixiAI/nvdriver (nvidia_rs_peermem.ko).
 *
 * Bridges InfiniBand / RoCE peer-memory clients to nvidia_rs.ko's exported BAR1
 * P2PDMA page-table interface (nv_rs_p2p_get_pages / nv_rs_p2p_put_pages).
 */
#include <linux/module.h>
#include <linux/pci.h>
#include "../nvidia/dmabuf_p2p.h"

static bool peer_mem_enable = true;
module_param(peer_mem_enable, bool, 0444);
MODULE_PARM_DESC(peer_mem_enable, "Enable GPUDirect RDMA BAR1 peer-memory bridge (default 1)");

int nv_rs_peermem_acquire_bar1(struct pci_dev *pdev,
                               u64 bar1_offset,
                               u64 length,
                               struct nv_rs_p2p_page_table **out_pt);
int nv_rs_peermem_release_bar1(struct nv_rs_p2p_page_table *pt);

int nv_rs_peermem_acquire_bar1(struct pci_dev *pdev,
                               u64 bar1_offset,
                               u64 length,
                               struct nv_rs_p2p_page_table **out_pt)
{
    if (!peer_mem_enable)
        return -EPERM;
    return nv_rs_p2p_get_pages(pdev, bar1_offset, length, out_pt);
}
EXPORT_SYMBOL(nv_rs_peermem_acquire_bar1);

int nv_rs_peermem_release_bar1(struct nv_rs_p2p_page_table *pt)
{
    return nv_rs_p2p_put_pages(pt);
}
EXPORT_SYMBOL(nv_rs_peermem_release_bar1);

static int __init nv_rs_peermem_init(void)
{
    pr_info("nvidia_rs_peermem: GPUDirect RDMA BAR1 peer-memory bridge ready (enabled=%u)\n",
            peer_mem_enable ? 1u : 0u);
    return 0;
}

static void __exit nv_rs_peermem_exit(void)
{
    pr_info("nvidia_rs_peermem: unloaded\n");
}

module_init(nv_rs_peermem_init);
module_exit(nv_rs_peermem_exit);
MODULE_LICENSE("Dual MIT/GPL");
MODULE_DESCRIPTION("nvdriver GPUDirect RDMA peermem compatibility module");
