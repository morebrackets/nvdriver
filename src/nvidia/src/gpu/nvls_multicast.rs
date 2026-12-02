//! NVSwitch / NVLS Multicast FLA Offset Table & Collective Memory (`0x00fd`).
//!
//! Implements `NV_MEMORY_MULTICAST_FABRIC` (`0x00fd`), the Multicast FLA offset table
//! (`NV_ERR_MC_FLA_OFFSET_TABLE_FULL`), member GPU attachment (`cuMulticastBindMem`),
//! and Hopper/Blackwell NVLink SHARP (`NVLS`) collective reduction groups.

use nv_rs_abi::NvStatus;

/// RM class ID for `NV_MEMORY_MULTICAST_FABRIC`.
pub const CLASS_MEMORY_MULTICAST_FABRIC: u32 = 0x00fd;

/// `NV_ERR_MC_FLA_OFFSET_TABLE_FULL` (`0x8a` in 580.178.04 `nvstatuscodes.h`).
pub const ERR_MC_FLA_OFFSET_TABLE_FULL: NvStatus = NvStatus(0x8a);

/// One multicast FLA group entry (`cuMulticastCreate` / `cuMulticastBindMem`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MulticastFlaGroup {
    pub handle: u32,
    pub mc_fla_base: u64,
    pub size_bytes: u64,
    pub expected_gpus: u8,
    pub attached_gpu_mask: u32,
    pub bound_phys_addrs: [u64; 8],
}

/// NVSwitch / NVLS Multicast FLA Offset Table (16 concurrent multicast groups, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvlsMulticastTable {
    pub fla_window_base: u64,
    pub next_fla_offset: u64,
    pub fla_window_size: u64,
    pub groups: [Option<MulticastFlaGroup>; 16],
}

impl Default for NvlsMulticastTable {
    fn default() -> Self {
        Self::new(0x4000_0000_0000, 1u64 << 40) // 1 TiB multicast FLA aperture
    }
}

impl NvlsMulticastTable {
    pub const fn new(fla_window_base: u64, fla_window_size: u64) -> Self {
        Self {
            fla_window_base,
            next_fla_offset: 0,
            fla_window_size,
            groups: [None; 16],
        }
    }

    /// Allocates a new Multicast FLA group (`NV_MEMORY_MULTICAST_FABRIC` `0x00fd`).
    pub fn create_group(
        &mut self,
        handle: u32,
        size_bytes: u64,
        expected_gpus: u8,
    ) -> Result<u64, NvStatus> {
        if handle == 0
            || size_bytes == 0
            || (size_bytes & 0x1f_ffff) != 0
            || expected_gpus == 0
            || expected_gpus > 8
        {
            return Err(NvStatus(0x1f)); // 2 MiB alignment required for NVLS FLA
        }
        if self.next_fla_offset.saturating_add(size_bytes) > self.fla_window_size {
            return Err(ERR_MC_FLA_OFFSET_TABLE_FULL);
        }
        for slot in self.groups.iter_mut() {
            if slot.is_none() {
                let mc_base = self.fla_window_base.saturating_add(self.next_fla_offset);
                self.next_fla_offset = self.next_fla_offset.saturating_add(size_bytes);
                *slot = Some(MulticastFlaGroup {
                    handle,
                    mc_fla_base: mc_base,
                    size_bytes,
                    expected_gpus,
                    attached_gpu_mask: 0,
                    bound_phys_addrs: [0; 8],
                });
                return Ok(mc_base);
            }
        }
        Err(ERR_MC_FLA_OFFSET_TABLE_FULL)
    }

    /// Binds GPU `gpu_idx` (`0..8`) physical VRAM allocation `phys_addr` into multicast `handle`.
    /// Returns `true` once all `expected_gpus` have attached and the NVLS group is ready.
    pub fn attach_gpu(
        &mut self,
        handle: u32,
        gpu_idx: u8,
        phys_addr: u64,
    ) -> Result<bool, NvStatus> {
        if gpu_idx >= 8 || (phys_addr & 0x1f_ffff) != 0 {
            return Err(NvStatus(0x1f));
        }
        for slot in self.groups.iter_mut() {
            if let Some(grp) = slot.as_mut() {
                if grp.handle == handle {
                    grp.attached_gpu_mask |= 1u32 << gpu_idx;
                    grp.bound_phys_addrs[gpu_idx as usize] = phys_addr;
                    return Ok(grp.attached_gpu_mask.count_ones() >= u32::from(grp.expected_gpus));
                }
            }
        }
        Err(NvStatus(0x57)) // NV_ERR_OBJECT_NOT_FOUND
    }

    /// Destroys a multicast group and frees its FLA offset table slot.
    pub fn destroy_group(&mut self, handle: u32) -> NvStatus {
        for slot in self.groups.iter_mut() {
            if let Some(grp) = *slot {
                if grp.handle == handle {
                    *slot = None;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvls_multicast_fla_group_allocation_and_attach_work() {
        let mut tbl = NvlsMulticastTable::default();
        let mc_va = tbl.create_group(0x100, 64 * 1024 * 1024, 2).unwrap();
        assert_eq!(mc_va, 0x4000_0000_0000);
        assert!(!tbl.attach_gpu(0x100, 0, 0x1000_0000).unwrap());
        assert!(tbl.attach_gpu(0x100, 1, 0x2000_0000).unwrap());
        assert_eq!(tbl.destroy_group(0x100), NvStatus::OK);
    }
}
