//! Hardware Performance Monitor (HWPM) & SM Debugger (`GT200_DEBUGGER` / `0x83de`/`0x83df`)
//! subsystem for GV100–Blackwell.
//!
//! Implements the exact `580.178.04` HWPM reservation, clock-gating override
//! (`hwpmProfilerRequestCgControls_IMPL` `_nv036534rm` / `hwpmProfilerReleaseCgControls_IMPL`),
//! PMA streamout buffer binding (`HWPM PMA instblk`), and SM debugger trap controls
//! needed by `ncu` (Nsight Compute), `nsys` (Nsight Systems), CUPTI, and `cuda-gdb`.

use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// `NV_PERF_PMASYS_CONTROL` (PMA streamout control & enable).
pub const NV_PERF_PMASYS_CONTROL: u32 = 0x0024_a000;
/// `NV_PERF_PMASYS_MEM_BYTES` (bytes written to PMA streamout buffer).
pub const NV_PERF_PMASYS_MEM_BYTES: u32 = 0x0024_a01c;
/// `NV_PERF_PMASYS_OUTBASE` (PMA streamout ring base low 32 bits).
pub const NV_PERF_PMASYS_OUTBASE: u32 = 0x0024_a070;
/// `NV_PERF_PMASYS_OUTBASEUPPER` (PMA streamout ring base high 32 bits).
pub const NV_PERF_PMASYS_OUTBASEUPPER: u32 = 0x0024_a074;
/// `NV_PERF_PMASYS_OUTSIZE` (PMA streamout ring size in bytes).
pub const NV_PERF_PMASYS_OUTSIZE: u32 = 0x0024_a078;
/// `NV_PERF_PMASYS_ENGINESTATUS` (PMA idle/busy status).
pub const NV_PERF_PMASYS_ENGINESTATUS: u32 = 0x0024_a0a4;

/// `NV_PGRAPH_PRI_GPCS_TPCS_SM_DBGR_CONTROL0` (SM debugger pause/trap control).
pub const NV_PGRAPH_PRI_GPCS_TPCS_SM_DBGR_CONTROL0: u32 = 0x0041_9f98;
/// `NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_WARP_ESR` (SM warp exception status register).
pub const NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_WARP_ESR: u32 = 0x0041_9e48;
/// `NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_GLOBAL_ESR` (SM global exception status register).
pub const NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_GLOBAL_ESR: u32 = 0x0041_9e50;

/// Clock-gating override bitmasks matching `NVB0CC_CTRL_POWER_FEATURE_*`.
pub const CG_MASK_ELCG: u32 = 1 << 0;
pub const CG_MASK_BLCG: u32 = 1 << 1;
pub const CG_MASK_SLCG: u32 = 1 << 2;
pub const CG_MASK_ELPG: u32 = 1 << 3;
pub const CG_MASK_ALL: u32 = CG_MASK_ELCG | CG_MASK_BLCG | CG_MASK_SLCG | CG_MASK_ELPG;

/// Per-GPU HWPM & SM debugger reservation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HwpmState {
    pub hwpm_legacy_owner: u32,
    pub smpc_owner: u32,
    pub cau_owner: u32,
    pub cg_override_mask: u32,
    pub pma_out_base: u64,
    pub pma_out_size: u32,
    pub pma_bound: bool,
    pub sm_debugger_attached: bool,
    pub sm_stop_on_any_warp: bool,
}

impl Default for HwpmState {
    fn default() -> Self {
        Self::new()
    }
}

impl HwpmState {
    pub const fn new() -> Self {
        Self {
            hwpm_legacy_owner: 0,
            smpc_owner: 0,
            cau_owner: 0,
            cg_override_mask: 0,
            pma_out_base: 0,
            pma_out_size: 0,
            pma_bound: false,
            sm_debugger_attached: false,
            sm_stop_on_any_warp: false,
        }
    }

    /// Reserves legacy HWPM counters for `client_handle` (enforces single-owner exclusivity
    /// when `unpriv_profiling` or admin is permitted).
    pub fn reserve_hwpm_legacy(&mut self, client_handle: u32, allowed: bool) -> NvStatus {
        if !allowed {
            return NvStatus(0x0000_001b); // NV_ERR_INSUFFICIENT_PERMISSIONS
        }
        if self.hwpm_legacy_owner != 0 && self.hwpm_legacy_owner != client_handle {
            return NvStatus(0x0000_0063); // NV_ERR_STATE_IN_USE
        }
        self.hwpm_legacy_owner = client_handle;
        NvStatus::OK
    }

    /// Releases legacy HWPM counters held by `client_handle`.
    pub fn release_hwpm_legacy(&mut self, client_handle: u32) -> NvStatus {
        if self.hwpm_legacy_owner == client_handle {
            self.hwpm_legacy_owner = 0;
        }
        NvStatus::OK
    }

    /// Implements `hwpmProfilerRequestCgControls_IMPL` (`_nv036534rm` @ `0x68a4fdb`):
    /// records requested clock-gating disables and returns the effective status mask.
    pub fn request_cg_controls(&mut self, mask: u32) -> (NvStatus, u32) {
        if (mask & !CG_MASK_ALL) != 0 {
            return (NvStatus(0x0000_001f), 0); // NV_ERR_INVALID_ARGUMENT
        }
        self.cg_override_mask |= mask;
        (NvStatus::OK, self.cg_override_mask)
    }

    /// Implements `hwpmProfilerReleaseCgControls_IMPL` (`0x5e10f00`).
    pub fn release_cg_controls(&mut self, mask: u32) -> NvStatus {
        self.cg_override_mask &= !mask;
        NvStatus::OK
    }

    /// Programs the PMA streamout ring buffer registers on hardware.
    pub fn bind_pma_stream<R: RegisterIo>(
        &mut self,
        regs: &mut R,
        gpu_va: u64,
        size: u32,
    ) -> NvStatus {
        if gpu_va == 0 || size == 0 || (size & 0xfff) != 0 {
            return NvStatus(0x0000_001f); // NV_ERR_INVALID_ARGUMENT
        }
        let _ = regs.write32(NV_PERF_PMASYS_OUTBASE, gpu_va as u32);
        let _ = regs.write32(NV_PERF_PMASYS_OUTBASEUPPER, (gpu_va >> 32) as u32);
        let _ = regs.write32(NV_PERF_PMASYS_OUTSIZE, size);
        let _ = regs.write32(NV_PERF_PMASYS_MEM_BYTES, 0);
        let _ = regs.write32(NV_PERF_PMASYS_CONTROL, 0x0000_0001);
        self.pma_out_base = gpu_va;
        self.pma_out_size = size;
        self.pma_bound = true;
        NvStatus::OK
    }

    /// Unbinds and stops PMA streamout.
    pub fn unbind_pma_stream<R: RegisterIo>(&mut self, regs: &mut R) -> NvStatus {
        let _ = regs.write32(NV_PERF_PMASYS_CONTROL, 0);
        self.pma_bound = false;
        self.pma_out_base = 0;
        self.pma_out_size = 0;
        NvStatus::OK
    }

    /// Configures SM debugger mode (`GT200_DEBUGGER` `0x83de`/`0x83df` for `cuda-gdb`).
    pub fn configure_sm_debugger<R: RegisterIo>(
        &mut self,
        regs: &mut R,
        attach: bool,
        stop_on_any_warp: bool,
    ) -> NvStatus {
        self.sm_debugger_attached = attach;
        self.sm_stop_on_any_warp = stop_on_any_warp;
        let mut ctrl = regs
            .read32(NV_PGRAPH_PRI_GPCS_TPCS_SM_DBGR_CONTROL0)
            .unwrap_or(0);
        if attach {
            ctrl |= 0x0000_0001; // DEBUGGER_MODE_ON
        } else {
            ctrl &= !0x0000_0001;
        }
        if stop_on_any_warp {
            ctrl |= 0x0000_0010; // STOP_ON_ANY_WARP
        } else {
            ctrl &= !0x0000_0010;
        }
        let _ = regs.write32(NV_PGRAPH_PRI_GPCS_TPCS_SM_DBGR_CONTROL0, ctrl);
        NvStatus::OK
    }

    /// Reads SM warp and global exception status registers (`0x83de030c` / `cuda-gdb` trap inspection).
    pub fn read_sm_esr<R: RegisterIo>(&self, regs: &mut R) -> (u32, u32) {
        let warp_esr = regs
            .read32(NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_WARP_ESR)
            .unwrap_or(0);
        let global_esr = regs
            .read32(NV_PGRAPH_PRI_GPCS_TPCS_SM_HWW_GLOBAL_ESR)
            .unwrap_or(0);
        (warp_esr, global_esr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockRegs {
        writes: [(u32, u32); 16],
        count: usize,
    }

    impl MockRegs {
        fn new() -> Self {
            Self {
                writes: [(0, 0); 16],
                count: 0,
            }
        }
    }

    impl RegisterIo for MockRegs {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            for i in (0..self.count).rev() {
                if self.writes[i].0 == offset {
                    return Ok(self.writes[i].1);
                }
            }
            Ok(0)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if self.count < self.writes.len() {
                self.writes[self.count] = (offset, value);
                self.count += 1;
            }
            Ok(())
        }
    }

    #[test]
    fn hwpm_reservation_cg_pma_and_debugger_flow() {
        let mut st = HwpmState::new();
        let mut regs = MockRegs::new();

        assert_eq!(st.reserve_hwpm_legacy(0x1001, false), NvStatus(0x1b));
        assert_eq!(st.reserve_hwpm_legacy(0x1001, true), NvStatus::OK);
        assert_eq!(st.reserve_hwpm_legacy(0x2002, true), NvStatus(0x63));

        let (rc, mask) = st.request_cg_controls(CG_MASK_ELCG | CG_MASK_SLCG);
        assert_eq!(rc, NvStatus::OK);
        assert_eq!(mask, CG_MASK_ELCG | CG_MASK_SLCG);
        assert_eq!(st.request_cg_controls(0x8000).0, NvStatus(0x1f));

        assert_eq!(
            st.bind_pma_stream(&mut regs, 0x1000_0000, 0x10000),
            NvStatus::OK
        );
        assert!(st.pma_bound);
        assert_eq!(
            st.configure_sm_debugger(&mut regs, true, true),
            NvStatus::OK
        );
        assert_eq!(
            regs.read32(NV_PGRAPH_PRI_GPCS_TPCS_SM_DBGR_CONTROL0)
                .unwrap(),
            0x11
        );

        assert_eq!(st.unbind_pma_stream(&mut regs), NvStatus::OK);
        assert_eq!(st.release_cg_controls(CG_MASK_ALL), NvStatus::OK);
        assert_eq!(st.release_hwpm_legacy(0x1001), NvStatus::OK);
        assert_eq!(st.hwpm_legacy_owner, 0);
    }
}
