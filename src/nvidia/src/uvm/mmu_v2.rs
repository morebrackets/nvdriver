//! Exact GV100 / Pascal-Volta 5-level MMU V2 page-table entry encoders and hardware walker,
//! matching 580.178.04 `nvidia-uvm/uvm_pascal_mmu.c` and `hwref/pascal/gp100/dev_mmu.h` bit-for-bit.
//!
//! Layout (`uvm_pascal_mmu.c` lines 24-31):
//! - Depth 0: PDE3 (VA bits 48:47, 4 entries x 8 B)
//! - Depth 1: PDE2 (VA bits 46:38, 512 entries x 8 B)
//! - Depth 2: PDE1 (VA bits 37:29, 512 entries x 8 B)
//! - Depth 3: PDE0 (VA bits 28:21, 256 dual entries x 16 B: low 8 B = BIG 64K, high 8 B = SMALL 4K)
//! - Depth 4: PTE_4K (VA bits 20:12, 512 entries x 8 B)

use super::va_space::Protection;

pub const PAGE_4K: u64 = 0x1000;
pub const PAGE_2M: u64 = 0x20_0000;

/// `NV_MMU_VER2_PDE_APERTURE_*` (bits 2:1) and `DUAL_PDE_APERTURE_SMALL_*` (bits 66:65).
pub const PDE_APERTURE_INVALID: u64 = 0 << 1;
pub const PDE_APERTURE_VIDEO_MEMORY: u64 = 1 << 1;
pub const PDE_APERTURE_SYSTEM_COHERENT_MEMORY: u64 = 2 << 1;
pub const PDE_VOL_TRUE: u64 = 1 << 3;

/// `NV_MMU_VER2_PTE_*` bitfields.
pub const PTE_VALID_TRUE: u64 = 1 << 0;
pub const PTE_APERTURE_VIDEO_MEMORY: u64 = 0 << 1;
pub const PTE_APERTURE_PEER_MEMORY: u64 = 1 << 1;
pub const PTE_APERTURE_SYSTEM_COHERENT_MEMORY: u64 = 2 << 1;
pub const PTE_APERTURE_SYSTEM_NON_COHERENT_MEMORY: u64 = 3 << 1;
pub const PTE_VOL_TRUE: u64 = 1 << 3;
pub const PTE_PRIVILEGE_TRUE: u64 = 1 << 5;
pub const PTE_READ_ONLY_TRUE: u64 = 1 << 6;
pub const PTE_ATOMIC_DISABLE_TRUE: u64 = 1 << 7;

/// `NV_MMU_PTE_KIND_*` for Pascal / Volta (`hwref/volta/gv100/dev_mmu.h`).
pub const PTE_KIND_PITCH: u64 = 0x00;
pub const PTE_KIND_SMSKED_MESSAGE: u64 = 0xca;
pub const PTE_KIND_GENERIC_16BX2: u64 = 0xfe;

/// Extracts the 5 GV100 V2 page-table indices `(pde3, pde2, pde1, pde0, pte4k)` for `va`.
#[inline]
pub const fn va_indices_4k(va: u64) -> (u16, u16, u16, u16, u16) {
    (
        ((va >> 47) & 0x3) as u16,
        ((va >> 38) & 0x1ff) as u16,
        ((va >> 29) & 0x1ff) as u16,
        ((va >> 21) & 0xff) as u16,
        ((va >> 12) & 0x1ff) as u16,
    )
}

/// Child slots of a page directory at `depth` (0 = PDE3 ... 3 = PDE0) of the 4K walk:
/// `1 << index_bits_pascal(depth)` with `bit_widths[] = {2, 9, 9, 8}` (580.178.04
/// `uvm_pascal_mmu.c:181-200`; 620.73.04 `index_bits_turing`, `uvm_turing_mmu.c:180-199`,
/// has the same widths). These are the index ranges [`va_indices_4k`] produces.
///
/// Depth 4, the 4K page table, has no children: stock's `allocate_directory` gives the PTE
/// depth no `entries[]` (580.178.04 `uvm_mmu.c:528-529`). At PDE0 stock keeps
/// `entries_per_index_pascal(3) == 2` children per slot, a 64K and a 4K table
/// (`uvm_pascal_mmu.c:49-55`); this counts slots, so it is 256 there.
pub const fn dir_child_slots(depth: u8) -> usize {
    match depth {
        0 => 1 << 2,
        1 | 2 => 1 << 9,
        3 => 1 << 8,
        _ => 0,
    }
}

/// The table recorded under `slot` of a directory's child-index array `children`, as stock's
/// walk reads `dir->entries[index]` (580.178.04 `try_get_ptes`, `uvm_mmu.c:1444` and
/// `:1472`). An entry of 0 is no child (table 0 is the root, never a child). A slot past the
/// array, or an index at or past `tables` (the tree's table count), is no child either.
pub fn dir_child(children: &[u32], slot: u16, tables: usize) -> Option<usize> {
    let child = *children.get(usize::from(slot))? as usize;
    (child != 0 && child < tables).then_some(child)
}

/// Records table `child` under `slot` of `children`, as stock's walk stores the new directory
/// in `*entry` (580.178.04 `try_get_ptes`, `uvm_mmu.c:1465`). Nothing is written, and the
/// result is false, for a slot past the array, for the root (0), or for an index that does not
/// fit a `u32` entry.
pub fn set_dir_child(children: &mut [u32], slot: u16, child: usize) -> bool {
    let Ok(index) = u32::try_from(child) else {
        return false;
    };
    match children.get_mut(usize::from(slot)) {
        Some(entry) if index != 0 => {
            *entry = index;
            true
        }
        _ => false,
    }
}

/// Exact `single_pde_pascal` for PDE3, PDE2, PDE1.
#[inline]
pub const fn make_single_pde(phys: u64, is_video: bool) -> u64 {
    let aperture = if is_video {
        PDE_APERTURE_VIDEO_MEMORY
    } else {
        PDE_APERTURE_SYSTEM_COHERENT_MEMORY
    };
    let addr_bits = if is_video {
        ((phys >> 12) & 0x01ff_ffff) << 8
    } else {
        // NV_MMU_VER2_PDE_ADDRESS_SYS 53:8 (46 bits, dev_mmu.h:558)
        ((phys >> 12) & 0x0000_3fff_ffff_ffff) << 8
    };
    // IS_PDE_TRUE = 0 (bit 0 = 0), VOL_TRUE = 1 << 3.
    addr_bits | aperture | PDE_VOL_TRUE
}

/// Exact `small_half_pde_pascal` (upper 64 bits of the 128-bit PDE0 dual entry, pointing to 4K PTEs).
#[inline]
pub const fn make_dual_pde_small(phys: u64, is_video: bool) -> u64 {
    make_single_pde(phys, is_video)
}

/// Exact `make_pte_pascal` (`uvm_pascal_mmu.c:244`) with explicit `NV_MMU_PTE_KIND_*`.
#[inline]
pub const fn make_pte_4k_kind(
    phys: u64,
    is_video: bool,
    prot: Protection,
    cached: bool,
    kind: u64,
) -> u64 {
    let aperture = if is_video {
        PTE_APERTURE_VIDEO_MEMORY
    } else {
        PTE_APERTURE_SYSTEM_COHERENT_MEMORY
    };
    let vol = if cached { 0 } else { PTE_VOL_TRUE };
    let ro = match prot {
        Protection::ReadOnly => PTE_READ_ONLY_TRUE,
        Protection::ReadWrite | Protection::ReadWriteAtomic => 0,
    };
    let atomic_disable = match prot {
        Protection::ReadWriteAtomic => 0,
        Protection::ReadOnly | Protection::ReadWrite => PTE_ATOMIC_DISABLE_TRUE,
    };
    let addr_bits = if is_video {
        ((phys >> 12) & 0x01ff_ffff) << 8
    } else {
        // NV_MMU_VER2_PTE_ADDRESS_SYS 53:8 (46 bits, dev_mmu.h:628)
        ((phys >> 12) & 0x0000_3fff_ffff_ffff) << 8
    };
    PTE_VALID_TRUE | aperture | vol | ro | atomic_disable | addr_bits | ((kind & 0xff) << 56)
}

/// Exact `make_pte_pascal` (`uvm_pascal_mmu.c:244`) with `NV_MMU_PTE_KIND_PITCH`.
#[inline]
pub const fn make_pte_4k(phys: u64, is_video: bool, prot: Protection, cached: bool) -> u64 {
    make_pte_4k_kind(phys, is_video, prot, cached, PTE_KIND_PITCH)
}

/// Exact `make_pte_pascal` (`dev_mmu.h:609`) for `NV_MMU_VER2_PTE_APERTURE_SYSTEM_NON_COHERENT_MEMORY`
/// (`aperture = 3`), used when mapping peer PCIe BAR1 MMIO windows where coherent snooping never
/// receives a completion on Ampere/Ada/Blackwell (#522).
#[inline]
pub const fn make_pte_sys_non_coherent_4k_kind(
    phys: u64,
    prot: Protection,
    cached: bool,
    kind: u64,
) -> u64 {
    let vol = if cached { 0 } else { PTE_VOL_TRUE };
    let ro = match prot {
        Protection::ReadOnly => PTE_READ_ONLY_TRUE,
        Protection::ReadWrite | Protection::ReadWriteAtomic => 0,
    };
    let atomic_disable = match prot {
        Protection::ReadWriteAtomic => 0,
        Protection::ReadOnly | Protection::ReadWrite => PTE_ATOMIC_DISABLE_TRUE,
    };
    // NV_MMU_VER2_PTE_ADDRESS_SYS 53:8 (46 bits, dev_mmu.h:628)
    let addr_bits = ((phys >> 12) & 0x0000_3fff_ffff_ffff) << 8;
    PTE_VALID_TRUE
        | PTE_APERTURE_SYSTEM_NON_COHERENT_MEMORY
        | vol
        | ro
        | atomic_disable
        | addr_bits
        | ((kind & 0xff) << 56)
}

/// Exact `make_pte_pascal` (`uvm_pascal_mmu.c:244-311`, `gv100/dev_mmu.h:604-642`) for
/// `NV_MMU_VER2_PTE_APERTURE_PEER_MEMORY` (`aperture = 1`) with 3-bit `peer_id` in bits `35:33`
/// (`NV_MMU_VER2_PTE_ADDRESS_VID_PEER`) and remote VRAM address in bits `32:8`.
#[inline]
pub const fn make_pte_peer_4k_kind(
    phys: u64,
    peer_id: u8,
    prot: Protection,
    cached: bool,
    kind: u64,
) -> u64 {
    let vol = if cached { 0 } else { PTE_VOL_TRUE };
    let ro = match prot {
        Protection::ReadOnly => PTE_READ_ONLY_TRUE,
        Protection::ReadWrite | Protection::ReadWriteAtomic => 0,
    };
    let atomic_disable = match prot {
        Protection::ReadWriteAtomic => 0,
        Protection::ReadOnly | Protection::ReadWrite => PTE_ATOMIC_DISABLE_TRUE,
    };
    let addr_bits = ((phys >> 12) & 0x01ff_ffff) << 8;
    let peer_bits = ((peer_id & 0x7) as u64) << 33;
    PTE_VALID_TRUE
        | PTE_APERTURE_PEER_MEMORY
        | vol
        | ro
        | atomic_disable
        | addr_bits
        | peer_bits
        | ((kind & 0xff) << 56)
}

/// Exact `make_sked_reflected_pte_pascal` (`uvm_pascal_mmu.c:314`):
/// `VALID_TRUE | (NV_MMU_PTE_KIND_SMSKED_MESSAGE (0xca) << 56)`.
#[inline]
pub const fn make_sked_reflected_pte() -> u64 {
    PTE_VALID_TRUE | (PTE_KIND_SMSKED_MESSAGE << 56)
}

/// The 4 KiB PTE of page `page` (0..512) of the 2 MiB window that the 2 MiB PTE `pte_2m` maps: the same
/// aperture, volatile, read-only, atomic, privilege, peer and kind bits, the address advanced by `page` pages.
/// Stock builds 2 MiB and 4 KiB PTEs with the same `tree->hal->make_pte` (580.178.04 uvm_va_block.c:6576 in
/// `block_gpu_pte_write_2m`, :6208 in `block_gpu_pte_write_4k`), `make_pte_pascal` (uvm_pascal_mmu.c:244-311),
/// whose address field holds `phys >> 12` from bit 8 for every aperture (`ADDRESS_SYS` 53:8, `ADDRESS_VID` 32:8).
/// A 2 MiB-aligned address leaves bits 16:8 zero, so OR-ing the page index in equals `make_pte` of
/// `phys + page * 4 KiB`: the PTE a split writes for a page it leaves unchanged
/// (`block_gpu_pte_big_split_write_4k`, uvm_va_block.c:6238).
#[inline]
pub const fn split_2m_pte(pte_2m: u64, page: usize) -> u64 {
    pte_2m | ((page as u64 & 0x1ff) << 8)
}

/// Exact `make_sparse_pte_pascal`: `VALID_FALSE | VOL_TRUE`.
#[inline]
pub const fn make_sparse_pte() -> u64 {
    PTE_VOL_TRUE
}

/// Computes the effective PTE protection for a peer VRAM mapping (`uvm_volta_mmu.c:178-251`):
/// - NVLink 2.0 peers (`has_nvlink == true`): preserve `ReadWriteAtomic` (`ATOMIC_DISABLE=0`),
///   matching `NV0000_CTRL_SYSTEM_GET_P2P_CAPS_V2` (`ATOMICS` bit).
/// - PCIe P2P peers (`has_nvlink == false`): downgrade `ReadWriteAtomic` to `ReadWrite`
///   (`ATOMIC_DISABLE=1`).
#[inline]
pub const fn peer_protection(prot: Protection, has_nvlink: bool) -> Protection {
    if has_nvlink {
        prot
    } else {
        match prot {
            Protection::ReadWriteAtomic => Protection::ReadWrite,
            other => other,
        }
    }
}

/// Maps `UvmGpuMappingAttributes` (`mapping_type`, `caching_type`) to `(Protection, cached)`
/// matching `uvm_mem_translate_gpu_attributes` / `uvm_map_external_allocation_on_gpu`.
#[inline]
pub const fn decode_external_attrs(
    mapping_type: u32,
    caching_type: u32,
    is_video: bool,
) -> (Protection, bool) {
    let prot = match mapping_type {
        3 => Protection::ReadOnly,
        2 => Protection::ReadWrite,
        // 0 = Default, 1 = ReadWriteAtomic
        _ => Protection::ReadWriteAtomic,
    };
    let cached = match caching_type {
        1 => false, // ForceUncached
        2 => true,  // ForceCached
        // 0 = Default: vidmem is cached in L2, sysmem is uncached (volatile)
        _ => is_video,
    };
    (prot, cached)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    #[test]
    fn exact_pascal_volta_pte_encodings() {
        // SKED reflected PTE on Pascal/Volta: VALID=1, KIND=0xca (56..63)
        assert_eq!(make_sked_reflected_pte(), 0xca00_0000_0000_0001);
        // Sparse PTE: VALID=0, VOL=1
        assert_eq!(make_sparse_pte(), 0x0000_0000_0000_0008);

        // Sysmem coherent, uncached (VOL=1), ReadWriteAtomic (RO=0, ATOMIC_DISABLE=0)
        // phys = 0x1_2345_6000 -> (phys >> 12) << 8 = 0x1234_5600
        let pte = make_pte_4k(0x1_2345_6000, false, Protection::ReadWriteAtomic, false);
        assert_eq!(pte, 0x0000_0000_1234_560d);

        // Sysmem coherent, cached (VOL=0), ReadWrite (RO=0, ATOMIC_DISABLE=1 -> 0x80)
        let pte = make_pte_4k(0x1_2345_6000, false, Protection::ReadWrite, true);
        assert_eq!(pte, 0x0000_0000_1234_5685);

        // Vidmem, cached (VOL=0), ReadOnly (RO=1 -> 0x40, ATOMIC_DISABLE=1 -> 0x80)
        let pte = make_pte_4k(0x0000_7fdf_0000, true, Protection::ReadOnly, true);
        assert_eq!(pte, 0x0000_0000_07fd_f0c1);

        // Vidmem, cached (VOL=0), ReadWriteAtomic (RO=0, ATOMIC_DISABLE=0)
        let pte = make_pte_4k(0x0000_7fdf_0000, true, Protection::ReadWriteAtomic, true);
        assert_eq!(pte, 0x0000_0000_07fd_f001);

        // Vidmem BlockLinear (NV_MMU_PTE_KIND_GENERIC_16BX2 = 0xfe in bits 63:56)
        let pte_bl = make_pte_4k_kind(
            0x0000_7fdf_0000,
            true,
            Protection::ReadWriteAtomic,
            true,
            PTE_KIND_GENERIC_16BX2,
        );
        assert_eq!(pte_bl, 0xfe00_0000_07fd_f001);

        // Vidmem > 4 GiB (4.5 GiB = 0x1_2000_0000), 2 MiB-aligned huge-page PTE
        // phys >> 12 = 0x12_0000 -> << 8 = 0x1200_0000, VALID=1, VID=0, VOL=0 -> 0x1200_0001
        let pte_4g = make_pte_4k(0x1_2000_0000, true, Protection::ReadWriteAtomic, true);
        assert_eq!(pte_4g, 0x0000_0000_1200_0001);

        // Single PDE in sysmem coherent: IS_PDE=0, AP=2<<1 (0x4), VOL=1<<3 (0x8) -> 0xc
        assert_eq!(make_single_pde(0x2_0000_1000, false), 0x0000_0000_2000_010c);
        // Single PDE in vidmem: IS_PDE=0, AP=1<<1 (0x2), VOL=1<<3 (0x8) -> 0xa
        assert_eq!(make_single_pde(0x0_7ffe_0000, true), 0x0000_0000_07ff_e00a);

        // Peer memory PTE (`NV_MMU_VER2_PTE_APERTURE_PEER_MEMORY` = 1<<1, VOL=1, ATOMIC_DISABLE=1)
        // phys = 0x1_2000_0000 -> (phys >> 12) << 8 = 0x1200_0000
        // peer_id = 3 -> 3 << 33 = 0x6_0000_0000
        // low byte = VALID(1) | PEER(2) | VOL(8) | ATOMIC_DISABLE(0x80) = 0x8b
        let pte_peer_pcie = make_pte_peer_4k_kind(
            0x1_2000_0000,
            3,
            peer_protection(Protection::ReadWriteAtomic, false),
            false,
            PTE_KIND_PITCH,
        );
        assert_eq!(pte_peer_pcie, 0x0000_0006_1200_008b);

        // NVLink 2.0 peer memory PTE: VALID(1) | PEER(2) | VOL(8) | ATOMIC_DISABLE(0) = 0x0b
        let pte_peer_nvlink = make_pte_peer_4k_kind(
            0x1_2000_0000,
            3,
            peer_protection(Protection::ReadWriteAtomic, true),
            false,
            PTE_KIND_PITCH,
        );
        assert_eq!(pte_peer_nvlink, 0x0000_0006_1200_000b);
        assert_eq!(
            peer_protection(Protection::ReadOnly, true),
            Protection::ReadOnly
        );
    }

    #[test]
    fn va_indices_split_49_bit_va() {
        // 0x7f8dfac00000 -> bit 46..38, 37..29, 28..21, 20..12
        let (i3, i2, i1, i0, ip) = va_indices_4k(0x0000_7f8d_fac0_0000);
        assert_eq!(i3, 0);
        assert_eq!(i2, 0x1fe);
        assert_eq!(i1, 0x6f);
        assert_eq!(i0, 0xd6);
        assert_eq!(ip, 0);
    }

    #[test]
    fn dir_child_slots_cover_every_va_index() {
        // `index_bits_pascal` widths {2, 9, 9, 8}; the 4K page table has no children.
        assert_eq!(
            [0u8, 1, 2, 3, 4].map(dir_child_slots),
            [4, 512, 512, 256, 0]
        );
        // The top 4K page of the 49-bit VA space indexes the last slot of every directory.
        let (i3, i2, i1, i0, _) = va_indices_4k((1 << 49) - PAGE_4K);
        assert_eq!(
            [i3, i2, i1, i0].map(usize::from),
            [0u8, 1, 2, 3].map(|depth| dir_child_slots(depth) - 1)
        );
    }

    #[test]
    fn dir_child_reads_and_records_one_slot() {
        let mut children = [0u32; 512];
        assert_eq!(dir_child(&children, 7, 6), None);
        assert!(set_dir_child(&mut children, 7, 5));
        assert_eq!(dir_child(&children, 7, 6), Some(5));
        // only that slot
        assert_eq!(dir_child(&children, 6, 6), None);
        assert_eq!(dir_child(&children, 8, 6), None);
        // an index the tree does not hold is no child
        assert_eq!(dir_child(&children, 7, 5), None);
        // a slot past the array is no child and is never written
        assert_eq!(dir_child(&children, 512, 6), None);
        assert!(!set_dir_child(&mut children, 512, 5));
        // the root and an index past u32 are refused and leave the entry as it was
        assert!(!set_dir_child(&mut children, 7, 0));
        if let Ok(past_u32) = usize::try_from(1u64 << 32) {
            assert!(!set_dir_child(&mut children, 7, past_u32));
        }
        assert_eq!(dir_child(&children, 7, 6), Some(5));
        assert_eq!(children.iter().filter(|&&c| c != 0).count(), 1);
    }

    /// Host model of `SysmemPageTree`'s walk (kernel/uvm_node.rs `find_or_alloc_child`,
    /// `find_child`): one child-index array per directory, the root at index 0, tables kept
    /// until the whole tree goes.
    struct TreeIndex {
        children: Vec<Vec<u32>>,
    }

    impl TreeIndex {
        fn new() -> Self {
            Self {
                children: vec![vec![0; dir_child_slots(0)]],
            }
        }

        fn find_or_alloc(&mut self, parent: usize, slot: u16, depth: u8) -> usize {
            if let Some(child) = dir_child(&self.children[parent], slot, self.children.len()) {
                return child;
            }
            let child = self.children.len();
            self.children.push(vec![0; dir_child_slots(depth)]);
            assert!(set_dir_child(&mut self.children[parent], slot, child));
            child
        }

        /// The PDE0 table and the 4K table for `va`, allocating as `write_pte_4k` does.
        fn map_4k(&mut self, va: u64) -> (usize, usize) {
            let (i3, i2, i1, i0, _) = va_indices_4k(va);
            let p2 = self.find_or_alloc(0, i3, 1);
            let p1 = self.find_or_alloc(p2, i2, 2);
            let p0 = self.find_or_alloc(p1, i1, 3);
            (p0, self.find_or_alloc(p0, i0, 4))
        }

        /// The PDE0 table for `va` and the 4K table under its slot, looking up only, as
        /// `unmap_range` does.
        fn find(&self, va: u64) -> Option<(usize, Option<usize>)> {
            let (i3, i2, i1, i0, _) = va_indices_4k(va);
            let tables = self.children.len();
            let p2 = dir_child(&self.children[0], i3, tables)?;
            let p1 = dir_child(&self.children[p2], i2, tables)?;
            let p0 = dir_child(&self.children[p1], i1, tables)?;
            Some((p0, dir_child(&self.children[p0], i0, tables)))
        }
    }

    #[test]
    fn tree_index_walk_finds_each_table_by_slot() {
        // One 4K page in each of 600 consecutive 2 MiB slots from PDE0 slot 0xd6 of PDE1 slot
        // 0x6f: the run spans four PDE0 tables (256 slots of 2 MiB each).
        let base = 0x0000_7f8d_fac0_0000;
        let count = 600;
        // root, one PDE2 table, one PDE1 table, four PDE0 tables, one 4K table per 2 MiB slot
        let tables = 1 + 1 + 1 + 4 + count;
        let mut tree = TreeIndex::new();
        let mut mapped = Vec::new();
        for k in 0..count {
            mapped.push(tree.map_4k(base + k as u64 * PAGE_2M));
        }
        assert_eq!(tree.children.len(), tables);
        let mut page_tables: Vec<usize> = mapped.iter().map(|&(_, pt)| pt).collect();
        page_tables.sort_unstable();
        page_tables.dedup();
        assert_eq!(page_tables.len(), count);
        let mut pde0_tables: Vec<usize> = mapped.iter().map(|&(p0, _)| p0).collect();
        pde0_tables.dedup();
        assert_eq!(pde0_tables.len(), 4);

        for (k, &(p0, pt)) in mapped.iter().enumerate() {
            let va = base + k as u64 * PAGE_2M;
            // a lookup finds the same tables
            assert_eq!(tree.find(va), Some((p0, Some(pt))));
            // every 4K page of that 2 MiB slot shares its table, and nothing is allocated
            assert_eq!(tree.map_4k(va + PAGE_2M - PAGE_4K), (p0, pt));
        }
        assert_eq!(tree.children.len(), tables);

        // The next 2 MiB slot has a PDE0 table but no 4K table under it: where
        // `write_pte_2m` writes a 2 MiB PTE and `unmap_range` clears one.
        assert_eq!(
            tree.find(base + count as u64 * PAGE_2M),
            Some((mapped[count - 1].0, None))
        );
        // a PDE1 slot never mapped has no PDE0 table
        assert_eq!(tree.find(base + 8 * (1 << 29)), None);

        // The same PDE1, PDE0 and PTE slot numbers under the next PDE2 slot get tables of their
        // own: a new PDE1, PDE0 and 4K table, none shared with the first run.
        let other = tree.map_4k(base + (1 << 38));
        assert_eq!(tree.children.len(), tables + 3);
        assert!(other.0 >= tables && other.1 >= tables);
        assert_eq!(tree.find(base), Some((mapped[0].0, Some(mapped[0].1))));
    }

    #[test]
    fn sysmem_address_mask_never_clobbers_pte_kind_bits() {
        // High bits above bit 57 of phys (PTE bits 53:8) must be masked off so they
        // never bleed into NV_MMU_VER2_PTE_KIND (bits 63:56).
        let high_phys = 0xffff_ffff_ffff_f000u64;
        let pte = make_pte_4k_kind(
            high_phys,
            false,
            Protection::ReadWriteAtomic,
            true,
            PTE_KIND_PITCH,
        );
        assert_eq!(pte >> 56, PTE_KIND_PITCH);
        assert_eq!((pte >> 8) & 0x0000_ffff_ffff_ffff, 0x0000_3fff_ffff_ffff);

        let pde = make_single_pde(high_phys, false);
        assert_eq!(pde >> 54, 0);
    }
}
