//! UVM Linux HMM (`uvm_hmm.c`) & SVA/ATS (`uvm_ats_sva.c`) pageable host memory tracker.
//!
//! Tracks `mmu_notifier` invalidation sequences, per-block pageable host residency
//! (`Host`, `DeviceMigrated`, `ReadDuplicated`), and SVA/ATS PASID bindings so GPU
//! faults on standard `malloc()`/`mmap()` memory resolve safely without stale PTEs.

use nv_rs_abi::NvStatus;

/// Residency state of a 2 MiB HMM VA block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HmmResidency {
    Host,
    DeviceMigrated { gpu_id: u8 },
    ReadDuplicated { gpu_mask: u32 },
}

/// One tracked HMM VA block (`2 MiB` aligned).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HmmVaBlock {
    pub va_base: u64,
    pub residency: HmmResidency,
    pub mmu_notifier_seq: u64,
    pub dirty: bool,
}

/// Per-`VaSpace` HMM & SVA/ATS state (fixed 32-block cache, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HmmContext {
    pub hmm_enabled: bool,
    pub ats_pasid: Option<u32>,
    pub global_notifier_seq: u64,
    pub blocks: [Option<HmmVaBlock>; 32],
}

impl Default for HmmContext {
    fn default() -> Self {
        Self::new()
    }
}

impl HmmContext {
    pub const fn new() -> Self {
        Self {
            hmm_enabled: true,
            ats_pasid: None,
            global_notifier_seq: 1,
            blocks: [None; 32],
        }
    }

    /// Binds an SVA/ATS Process Address Space ID (PASID) for hardware ATS translation.
    pub fn bind_ats_pasid(&mut self, pasid: u32) -> NvStatus {
        if pasid == 0 || pasid >= (1 << 20) {
            return NvStatus(0x1f); // NV_ERR_INVALID_ARGUMENT
        }
        self.ats_pasid = Some(pasid);
        NvStatus::OK
    }

    /// Resolves a GPU fault on pageable host address `va` (aligned to 2 MiB) into
    /// device residency for `gpu_id`, recording the current `mmu_notifier` sequence.
    pub fn fault_migrate_to_gpu(
        &mut self,
        va: u64,
        gpu_id: u8,
        read_only: bool,
    ) -> Result<u64, NvStatus> {
        if !self.hmm_enabled {
            return Err(NvStatus(0x56)); // NV_ERR_NOT_SUPPORTED
        }
        let va_base = va & !0x1f_ffff;
        let seq = self.global_notifier_seq;
        let target = if read_only {
            HmmResidency::ReadDuplicated {
                gpu_mask: 1u32 << (gpu_id & 31),
            }
        } else {
            HmmResidency::DeviceMigrated { gpu_id }
        };

        for slot in self.blocks.iter_mut() {
            if let Some(blk) = slot.as_mut() {
                if blk.va_base == va_base {
                    blk.residency = target;
                    blk.mmu_notifier_seq = seq;
                    blk.dirty = !read_only;
                    return Ok(seq);
                }
            }
        }
        for slot in self.blocks.iter_mut() {
            if slot.is_none() {
                *slot = Some(HmmVaBlock {
                    va_base,
                    residency: target,
                    mmu_notifier_seq: seq,
                    dirty: !read_only,
                });
                return Ok(seq);
            }
        }
        Err(NvStatus(0x1a)) // NV_ERR_INSUFFICIENT_RESOURCES
    }

    /// Handles Linux `mmu_notifier` `invalidate_range_start`: bumps sequence and evicts
    /// overlapping HMM blocks back to `Host` residency.
    pub fn invalidate_range(&mut self, start: u64, end: u64) -> usize {
        self.global_notifier_seq = self.global_notifier_seq.wrapping_add(1);
        let mut evicted = 0usize;
        for slot in self.blocks.iter_mut() {
            if let Some(blk) = slot.as_mut() {
                let blk_end = blk.va_base.saturating_add(0x20_0000);
                if start < blk_end && blk.va_base < end {
                    blk.residency = HmmResidency::Host;
                    blk.mmu_notifier_seq = self.global_notifier_seq;
                    blk.dirty = false;
                    evicted += 1;
                }
            }
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmm_fault_migration_and_mmu_notifier_invalidation_work() {
        let mut hmm = HmmContext::new();
        assert_eq!(hmm.bind_ats_pasid(42), NvStatus::OK);
        assert_eq!(hmm.ats_pasid, Some(42));

        let seq = hmm
            .fault_migrate_to_gpu(0x7f00_0020_1234, 0, false)
            .unwrap();
        assert_eq!(seq, 1);
        assert_eq!(
            hmm.blocks[0].unwrap().residency,
            HmmResidency::DeviceMigrated { gpu_id: 0 }
        );

        let evicted = hmm.invalidate_range(0x7f00_0020_0000, 0x7f00_0021_0000);
        assert_eq!(evicted, 1);
        assert_eq!(hmm.blocks[0].unwrap().residency, HmmResidency::Host);
        assert_eq!(hmm.global_notifier_seq, 2);
    }
}
