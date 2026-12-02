//! Framebuffer Compression Bit Cache (`CBC`) Backing Store Manager.
//!
//! Implements `RMCompbitBackingSize` (`0x5d71546`) and `RMEnableClearingCompBitBacking`
//! (`0x5d717e8`): manages the physical CBC backing store aperture in VRAM, allocates and
//! frees contiguous compbit tag ranges (`comptaglines`), and tracks CBC clear-on-alloc/free.

use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// GV100–Blackwell CBC backing store base & control registers (`NV_PLTCG_LTCS_LTSS_CBC_*`).
pub const NV_PLTCG_LTCS_LTSS_CBC_BASE: u32 = 0x0017_e268;
pub const NV_PLTCG_LTCS_LTSS_CBC_CTRL_1: u32 = 0x0017_e26c;
pub const CBC_CTRL_1_CLEAR_BIT: u32 = 1 << 0;
pub const CBC_CTRL_1_INVALIDATE_BIT: u32 = 1 << 1;

/// One allocated compbit tag range (`comptagline` slice).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompbitAlloc {
    pub tag_start: u32,
    pub tag_count: u32,
    pub owner_handle: u32,
}

/// Per-GPU CBC backing store & compbit tag allocator (zero heap, 32 active allocations).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CbcBackingStore {
    pub backing_phys_base: u64,
    pub backing_size_bytes: u32,
    pub clear_on_alloc: bool,
    pub total_tags: u32,
    pub next_tag: u32,
    pub clear_count: u32,
    pub allocs: [Option<CompbitAlloc>; 32],
}

impl Default for CbcBackingStore {
    fn default() -> Self {
        Self::gv100()
    }
}

impl CbcBackingStore {
    pub const fn gv100() -> Self {
        Self {
            backing_phys_base: 0,
            backing_size_bytes: 16 * 1024 * 1024, // 16 MiB default CBC backing store
            clear_on_alloc: true,
            total_tags: 65536,
            next_tag: 1, // tag 0 is reserved (uncompressed)
            clear_count: 0,
            allocs: [None; 32],
        }
    }

    /// Programs `NV_PLTCG_LTCS_LTSS_CBC_BASE` (in 2 KiB units) and clears CBC tags if enabled.
    pub fn bind_backing_store(
        &mut self,
        io: &mut impl RegisterIo,
        phys_base: u64,
        size_bytes: u32,
    ) -> Result<(), NvStatus> {
        if phys_base == 0 || (phys_base & 0x7ff) != 0 || size_bytes == 0 {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        }
        self.backing_phys_base = phys_base;
        self.backing_size_bytes = size_bytes;
        io.write32(NV_PLTCG_LTCS_LTSS_CBC_BASE, (phys_base >> 11) as u32)?;
        if self.clear_on_alloc {
            io.write32(NV_PLTCG_LTCS_LTSS_CBC_CTRL_1, CBC_CTRL_1_CLEAR_BIT)?;
            self.clear_count = self.clear_count.saturating_add(1);
        }
        Ok(())
    }

    /// Allocates `tag_count` contiguous compbit taglines for `owner_handle`.
    pub fn alloc_tags(&mut self, owner_handle: u32, tag_count: u32) -> Result<u32, NvStatus> {
        if owner_handle == 0
            || tag_count == 0
            || self.next_tag.saturating_add(tag_count) > self.total_tags
        {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        }
        for slot in self.allocs.iter_mut() {
            if slot.is_none() {
                let start = self.next_tag;
                self.next_tag = start.saturating_add(tag_count);
                *slot = Some(CompbitAlloc {
                    tag_start: start,
                    tag_count,
                    owner_handle,
                });
                return Ok(start);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Releases all compbit tags owned by `owner_handle`.
    pub fn free_tags(&mut self, owner_handle: u32) -> usize {
        let mut freed = 0usize;
        for slot in self.allocs.iter_mut() {
            if let Some(a) = *slot {
                if a.owner_handle == owner_handle {
                    *slot = None;
                    freed += 1;
                }
            }
        }
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCbcRegs {
        base: u32,
        ctrl1: u32,
    }

    impl RegisterIo for MockCbcRegs {
        fn read32(&mut self, _offset: u32) -> Result<u32, NvStatus> {
            Ok(0)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            match offset {
                NV_PLTCG_LTCS_LTSS_CBC_BASE => self.base = value,
                NV_PLTCG_LTCS_LTSS_CBC_CTRL_1 => self.ctrl1 = value,
                _ => {}
            }
            Ok(())
        }
    }

    #[test]
    fn cbc_binds_backing_store_clears_and_allocates_comptags() {
        let mut regs = MockCbcRegs { base: 0, ctrl1: 0 };
        let mut cbc = CbcBackingStore::gv100();
        cbc.bind_backing_store(&mut regs, 0x1_0000_0000, 16 * 1024 * 1024)
            .unwrap();
        assert_eq!(regs.base, (0x1_0000_0000u64 >> 11) as u32);
        assert_eq!(regs.ctrl1, CBC_CTRL_1_CLEAR_BIT);

        let t1 = cbc.alloc_tags(0xabc, 256).unwrap();
        assert_eq!(t1, 1);
        assert_eq!(cbc.free_tags(0xabc), 1);
    }
}
