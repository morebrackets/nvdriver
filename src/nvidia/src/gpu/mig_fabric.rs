//! MIG (`0xc637` / `0xc638`) & NVSwitch / Fabric / IMEX Multi-Node Manager.
//!
//! Implements Ampere/Hopper/Blackwell Multi-Instance GPU (MIG) GPU Instance (`GI`, `0xc637`)
//! and Compute Instance (`CI`, `0xc638`) 8-slice placement & swizzId allocation, plus
//! NVSwitch / Fabric Manager / IMEX memory export & import handle tracking.

use nv_rs_abi::NvStatus;

/// Standard NVIDIA MIG GPU Instance slice profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MigProfile {
    /// 1 slice (1/7 compute, 1/8 memory)
    OneG = 1,
    /// 2 slices (2/7 compute, 2/8 memory)
    TwoG = 2,
    /// 3 slices (3/7 compute, 4/8 memory)
    ThreeG = 3,
    /// 4 slices (4/7 compute, 4/8 memory)
    FourG = 4,
    /// Full GPU (7/7 compute, 8/8 memory)
    SevenG = 7,
}

impl MigProfile {
    pub const fn slice_count(self) -> u8 {
        match self {
            Self::OneG => 1,
            Self::TwoG => 2,
            Self::ThreeG => 4,
            Self::FourG => 4,
            Self::SevenG => 8,
        }
    }
}

/// Active MIG GPU Instance (`0xc637` `AMPERE_SMC_PARTITION_REF`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigGpuInstance {
    pub swizz_id: u8,
    pub profile: MigProfile,
    pub slice_mask: u8,
    pub active_ci_mask: u8,
}

/// Per-GPU MIG partition table (max 7 simultaneous GPU Instances).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigManager {
    pub mig_enabled: bool,
    pub used_slice_mask: u8,
    pub instances: [Option<MigGpuInstance>; 8],
}

impl Default for MigManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MigManager {
    pub const fn new() -> Self {
        Self {
            mig_enabled: false,
            used_slice_mask: 0,
            instances: [None; 8],
        }
    }

    /// Creates a MIG GPU Instance (`swizzId` + aligned 8-slice placement).
    pub fn create_gpu_instance(&mut self, profile: MigProfile) -> Result<u8, NvStatus> {
        if !self.mig_enabled {
            return Err(NvStatus(0x56)); // NV_ERR_NOT_SUPPORTED
        }
        let width = profile.slice_count();
        let mask_template: u8 = if width >= 8 { 0xff } else { (1u8 << width) - 1 };

        // Find first aligned free slice window (1, 2, 4, or 8 slices).
        let mut start = 0u8;
        let mut chosen_mask = 0u8;
        while start < 8 {
            let candidate = mask_template.wrapping_shl(start as u32);
            if (self.used_slice_mask & candidate) == 0 {
                chosen_mask = candidate;
                break;
            }
            start = start.saturating_add(width);
        }
        if chosen_mask == 0 {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        }

        for (slot, entry) in self.instances.iter_mut().enumerate() {
            if entry.is_none() {
                let swizz_id = (slot as u8) + 1;
                *entry = Some(MigGpuInstance {
                    swizz_id,
                    profile,
                    slice_mask: chosen_mask,
                    active_ci_mask: 0,
                });
                self.used_slice_mask |= chosen_mask;
                return Ok(swizz_id);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Destroys a MIG GPU Instance and frees its slices.
    pub fn destroy_gpu_instance(&mut self, swizz_id: u8) -> NvStatus {
        for entry in self.instances.iter_mut() {
            if let Some(gi) = *entry {
                if gi.swizz_id == swizz_id {
                    if gi.active_ci_mask != 0 {
                        return NvStatus(0x63); // NV_ERR_STATE_IN_USE
                    }
                    self.used_slice_mask &= !gi.slice_mask;
                    *entry = None;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57) // NV_ERR_OBJECT_NOT_FOUND
    }

    /// Creates a Compute Instance (`0xc638`) inside `swizz_id`.
    pub fn create_compute_instance(&mut self, swizz_id: u8, ci_id: u8) -> NvStatus {
        if ci_id >= 8 {
            return NvStatus(0x1f);
        }
        for entry in self.instances.iter_mut() {
            if let Some(gi) = entry.as_mut() {
                if gi.swizz_id == swizz_id {
                    let bit = 1u8 << ci_id;
                    if (gi.active_ci_mask & bit) != 0 {
                        return NvStatus(0x63);
                    }
                    gi.active_ci_mask |= bit;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }
}

/// NVSwitch / Fabric Manager / IMEX exported memory descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImexExport {
    pub handle: u64,
    pub node_id: u16,
    pub clique_id: u32,
    pub fabric_addr: u64,
    pub size_bytes: u64,
}

/// Fabric Manager / IMEX multi-node handle table (`NV000F_CTRL_CMD_FABRIC_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FabricImexState {
    pub node_id: u16,
    pub clique_id: u32,
    pub fm_session_active: bool,
    pub exports: [Option<ImexExport>; 16],
}

impl Default for FabricImexState {
    fn default() -> Self {
        Self::new()
    }
}

impl FabricImexState {
    pub const fn new() -> Self {
        Self {
            node_id: 0,
            clique_id: 0,
            fm_session_active: false,
            exports: [None; 16],
        }
    }

    pub fn export_fabric_memory(
        &mut self,
        handle: u64,
        fabric_addr: u64,
        size_bytes: u64,
    ) -> NvStatus {
        if handle == 0 || size_bytes == 0 {
            return NvStatus(0x1f);
        }
        for slot in self.exports.iter_mut() {
            if slot.is_none() {
                *slot = Some(ImexExport {
                    handle,
                    node_id: self.node_id,
                    clique_id: self.clique_id,
                    fabric_addr,
                    size_bytes,
                });
                return NvStatus::OK;
            }
        }
        NvStatus(0x1a)
    }

    pub fn lookup_imex_handle(&self, handle: u64) -> Option<ImexExport> {
        for slot in self.exports.iter().flatten() {
            if slot.handle == handle {
                return Some(*slot);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mig_slice_allocation_and_imex_export_work() {
        let mut mig = MigManager::new();
        assert_eq!(
            mig.create_gpu_instance(MigProfile::OneG),
            Err(NvStatus(0x56))
        );
        mig.mig_enabled = true;

        let gi1 = mig.create_gpu_instance(MigProfile::FourG).unwrap();
        let gi2 = mig.create_gpu_instance(MigProfile::FourG).unwrap();
        assert_eq!(mig.used_slice_mask, 0xff);
        assert_eq!(
            mig.create_gpu_instance(MigProfile::OneG),
            Err(NvStatus(0x1a))
        );

        assert_eq!(mig.create_compute_instance(gi1, 0), NvStatus::OK);
        assert_eq!(mig.destroy_gpu_instance(gi1), NvStatus(0x63)); // CI still active
        assert_eq!(mig.destroy_gpu_instance(gi2), NvStatus::OK);
        assert_eq!(mig.used_slice_mask, 0x0f);

        let mut imex = FabricImexState::new();
        imex.node_id = 3;
        imex.clique_id = 0x100;
        imex.fm_session_active = true;
        assert_eq!(
            imex.export_fabric_memory(0xdead_beef, 0x2000_0000_0000, 1 << 30),
            NvStatus::OK
        );
        let found = imex.lookup_imex_handle(0xdead_beef).unwrap();
        assert_eq!(found.node_id, 3);
        assert_eq!(found.size_bytes, 1 << 30);
    }
}
