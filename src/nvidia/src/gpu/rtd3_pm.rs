//! Runtime D3 (`RTD3`) & S3/S4 Suspend-Resume VRAM Preservation (`RMForceRtd3D3Hot`).
//!
//! Tracks active GPU power states (`D0`, `D3Hot`, `D3Cold`, `S3Suspended`), manages
//! VRAM self-refresh vs sysmem evacuation budgets, and records saved allocation extents
//! so active CUDA/display buffers survive system sleep and resume cleanly.

use nv_rs_abi::NvStatus;

/// PCIe & NVIDIA power state of a GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuPowerState {
    D0Active,
    D3Hot,
    D3Cold,
    S3Suspended,
}

/// Strategy used to preserve VRAM across sleep/RTD3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VramPreservationMode {
    None,
    SelfRefresh,
    EvacuateToSysmem,
}

/// One saved VRAM extent queued for S3/RTD3 evacuation and restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedVramExtent {
    pub vram_offset: u64,
    pub sysmem_token: u64,
    pub size_bytes: u64,
}

/// Per-GPU RTD3 & S3/S4 power management controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rtd3PmController {
    pub state: GpuPowerState,
    pub force_d3hot: bool,
    pub vram_threshold_bytes: u64,
    pub preservation_mode: VramPreservationMode,
    pub saved_extents: [Option<SavedVramExtent>; 32],
    pub suspend_count: u32,
}

impl Default for Rtd3PmController {
    fn default() -> Self {
        Self::new()
    }
}

impl Rtd3PmController {
    pub const fn new() -> Self {
        Self {
            state: GpuPowerState::D0Active,
            force_d3hot: false,
            vram_threshold_bytes: 200 * 1024 * 1024, // 200 MiB stock RTD3 threshold
            preservation_mode: VramPreservationMode::None,
            saved_extents: [None; 32],
            suspend_count: 0,
        }
    }

    /// Chooses whether RTD3 can enter D3Cold/D3Hot given `used_vram_bytes` and `active_clients`.
    pub fn evaluate_rtd3_entry(
        &mut self,
        used_vram_bytes: u64,
        active_clients: u32,
    ) -> Result<GpuPowerState, NvStatus> {
        if self.state != GpuPowerState::D0Active || active_clients > 0 {
            return Err(NvStatus(0x63)); // NV_ERR_STATE_IN_USE
        }
        if used_vram_bytes > self.vram_threshold_bytes {
            self.preservation_mode = VramPreservationMode::SelfRefresh;
            self.state = GpuPowerState::D3Hot;
        } else {
            self.preservation_mode = VramPreservationMode::EvacuateToSysmem;
            self.state = if self.force_d3hot {
                GpuPowerState::D3Hot
            } else {
                GpuPowerState::D3Cold
            };
        }
        self.suspend_count = self.suspend_count.saturating_add(1);
        Ok(self.state)
    }

    /// Registers a VRAM extent to be evacuated to sysmem before S3/D3Cold.
    pub fn record_saved_extent(
        &mut self,
        vram_offset: u64,
        sysmem_token: u64,
        size_bytes: u64,
    ) -> NvStatus {
        if size_bytes == 0 || sysmem_token == 0 {
            return NvStatus(0x1f);
        }
        for slot in self.saved_extents.iter_mut() {
            if slot.is_none() {
                *slot = Some(SavedVramExtent {
                    vram_offset,
                    sysmem_token,
                    size_bytes,
                });
                return NvStatus::OK;
            }
        }
        NvStatus(0x1a)
    }

    /// Transitions GPU into S3 system suspend.
    pub fn enter_s3(&mut self) -> NvStatus {
        if self.state == GpuPowerState::S3Suspended {
            return NvStatus(0x40);
        }
        self.preservation_mode = VramPreservationMode::EvacuateToSysmem;
        self.state = GpuPowerState::S3Suspended;
        self.suspend_count = self.suspend_count.saturating_add(1);
        NvStatus::OK
    }

    /// Restores GPU to `D0Active` and returns how many saved VRAM extents must be restored.
    pub fn resume_to_d0(&mut self) -> usize {
        self.state = GpuPowerState::D0Active;
        self.preservation_mode = VramPreservationMode::None;
        let mut count = 0usize;
        for slot in self.saved_extents.iter_mut() {
            if slot.is_some() {
                *slot = None;
                count += 1;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtd3_and_s3_vram_preservation_transitions_work() {
        let mut pm = Rtd3PmController::new();
        assert_eq!(pm.evaluate_rtd3_entry(0, 1), Err(NvStatus(0x63)));
        assert_eq!(
            pm.evaluate_rtd3_entry(16 * 1024 * 1024, 0).unwrap(),
            GpuPowerState::D3Cold
        );
        assert_eq!(pm.resume_to_d0(), 0);

        pm.force_d3hot = true;
        assert_eq!(
            pm.evaluate_rtd3_entry(16 * 1024 * 1024, 0).unwrap(),
            GpuPowerState::D3Hot
        );
        assert_eq!(pm.resume_to_d0(), 0);

        assert_eq!(
            pm.record_saved_extent(0x1000_0000, 0xabcd, 4096),
            NvStatus::OK
        );
        assert_eq!(pm.enter_s3(), NvStatus::OK);
        assert_eq!(pm.resume_to_d0(), 1);
        assert_eq!(pm.state, GpuPowerState::D0Active);
    }
}
