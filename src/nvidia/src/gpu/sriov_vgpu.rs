//! SR-IOV & vGPU Host/Guest Virtualization (`0xa080`–`0xa084`).
//!
//! Implements `RMSetSriovMode`, `RMSetSriovHeavyMode`, VF BAR1/VRAM slicing,
//! and `RmEnableVgpuSriovSysmemDirtyPageTracking` for live VM migration.

use nv_rs_abi::NvStatus;

/// SR-IOV virtualization operating mode (`RMSetSriovMode` / `RMSetSriovHeavyMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SriovMode {
    Disabled,
    Standard,
    Heavy,
}

/// One active SR-IOV Virtual Function (`0xa082` `NVA082_HOST_VGPU_DEVICE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VgpuVfInstance {
    pub gfid: u8,
    pub vram_offset: u64,
    pub vram_size: u64,
    pub dirty_tracking_enabled: bool,
    pub dirty_page_bitmap: u64,
}

/// Host SR-IOV / vGPU partition manager (supports up to 16 VFs, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SriovVgpuManager {
    pub mode: SriovMode,
    pub max_vfs: u8,
    pub total_vram_bytes: u64,
    pub next_vram_offset: u64,
    pub vfs: [Option<VgpuVfInstance>; 16],
}

impl Default for SriovVgpuManager {
    fn default() -> Self {
        Self::new(32 * 1024 * 1024 * 1024)
    }
}

impl SriovVgpuManager {
    pub const fn new(total_vram_bytes: u64) -> Self {
        Self {
            mode: SriovMode::Disabled,
            max_vfs: 16,
            total_vram_bytes,
            next_vram_offset: 0,
            vfs: [None; 16],
        }
    }

    /// Enables SR-IOV mode (`Standard` or `Heavy`).
    pub fn set_mode(&mut self, mode: SriovMode) -> NvStatus {
        self.mode = mode;
        NvStatus::OK
    }

    /// Provisions a VF (`gfid = 1..=16`) with a dedicated VRAM slice.
    pub fn create_vf(&mut self, vram_size: u64) -> Result<u8, NvStatus> {
        if self.mode == SriovMode::Disabled {
            return Err(NvStatus(0x56)); // NV_ERR_NOT_SUPPORTED
        }
        if vram_size == 0 || self.next_vram_offset.saturating_add(vram_size) > self.total_vram_bytes
        {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        }
        for (idx, slot) in self.vfs.iter_mut().enumerate() {
            if slot.is_none() {
                let gfid = (idx as u8) + 1;
                let off = self.next_vram_offset;
                self.next_vram_offset = off.saturating_add(vram_size);
                *slot = Some(VgpuVfInstance {
                    gfid,
                    vram_offset: off,
                    vram_size,
                    dirty_tracking_enabled: false,
                    dirty_page_bitmap: 0,
                });
                return Ok(gfid);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Enables or disables live-migration sysmem/VRAM dirty-page tracking for `gfid`.
    pub fn set_dirty_page_tracking(&mut self, gfid: u8, enable: bool) -> NvStatus {
        for slot in self.vfs.iter_mut() {
            if let Some(vf) = slot.as_mut() {
                if vf.gfid == gfid {
                    vf.dirty_tracking_enabled = enable;
                    if !enable {
                        vf.dirty_page_bitmap = 0;
                    }
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57) // NV_ERR_OBJECT_NOT_FOUND
    }

    /// Marks a guest page index dirty during live migration and returns the bitmap.
    pub fn mark_dirty_page(&mut self, gfid: u8, page_idx: u8) -> Result<u64, NvStatus> {
        for slot in self.vfs.iter_mut() {
            if let Some(vf) = slot.as_mut() {
                if vf.gfid == gfid {
                    if vf.dirty_tracking_enabled && page_idx < 64 {
                        vf.dirty_page_bitmap |= 1u64 << page_idx;
                    }
                    return Ok(vf.dirty_page_bitmap);
                }
            }
        }
        Err(NvStatus(0x57))
    }

    /// Destroys a VF instance.
    pub fn destroy_vf(&mut self, gfid: u8) -> NvStatus {
        for slot in self.vfs.iter_mut() {
            if let Some(vf) = *slot {
                if vf.gfid == gfid {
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
    fn sriov_vf_allocation_and_dirty_page_tracking_work() {
        let mut mgr = SriovVgpuManager::new(16 * 1024 * 1024 * 1024);
        assert_eq!(mgr.create_vf(4 * 1024 * 1024 * 1024), Err(NvStatus(0x56)));
        mgr.set_mode(SriovMode::Heavy);

        let vf1 = mgr.create_vf(4 * 1024 * 1024 * 1024).unwrap();
        assert_eq!(vf1, 1);
        assert_eq!(mgr.set_dirty_page_tracking(vf1, true), NvStatus::OK);
        assert_eq!(mgr.mark_dirty_page(vf1, 3).unwrap(), 1 << 3);
        assert_eq!(mgr.destroy_vf(vf1), NvStatus::OK);
    }
}
