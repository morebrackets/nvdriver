//! Multi-architecture Display (`OBJDISP` / `NVDISP`) class hierarchy and fuse
//! detection for NVIDIA 580.178.04 (Maxwell GM10x through Blackwell GB20x).
//!
//! Headless datacenter GPUs (e.g. Tesla V100-SXM2 `0000:b3:00.0`, A100, H100,
//! B200) report `display_present() == false` via `NV_FUSE_STATUS_OPT_DISPLAY`
//! (`0x21c04`) and `0x1373a0`, while display-enabled SKUs instantiate the
//! per-architecture `NV*70` display class and channel classes below.
use crate::gpu::chip_arch::ArchFamily;

#[path = "display_channels.rs"]
pub mod display_channels;
#[path = "nvdisp_pushbuf.rs"]
pub mod nvdisp_pushbuf;

/// BAR0 register offsets used by attach-time display fuse probing (`class_db::DisplayFuse`).
pub const REG_PDISP_FUSE_1373A0: u32 = 0x0013_73a0;
/// `NV_FUSE_STATUS_OPT_DISPLAY` on Maxwell–Turing (`_nv030374rm`, `0x21c04`).
pub const REG_FUSE_STATUS_OPT_DISPLAY: u32 = 0x0002_1c04;
/// `NV_FUSE_STATUS_OPT_DISPLAY` on Ampere/Ada/Hopper/Blackwell (`_nv030373rm`, `0x820c04`).
pub const REG_FUSE_STATUS_OPT_DISPLAY_GA100: u32 = 0x0082_0c04;

/// Per-architecture display engine class IDs and topology limits in 580.178.04.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayProfile {
    pub family: ArchFamily,
    /// Primary `OBJDISP` RM class (e.g. `0xc370` = `NVC370_DISPLAY` on Volta).
    pub disp_class: u32,
    /// `DispSfUser` RM class (`0x9471`/`0x9571` EVO, `0xc371`..`0xcb71` NvDisplay).
    pub sf_user_class: u32,
    /// `DispCapabilities` RM class (`0xc373`..`0xcb73` on NvDisplay, `0` on EVO).
    pub capabilities_class: u32,
    /// Core display channel class (`0xc37d` = `NVC37D_CORE_CHANNEL_DMA` on Volta).
    pub core_channel_class: u32,
    /// Window / base channel class (`0x927c` EVO Base, `0xc37e`..`0xcb7e` NvDisplay Window).
    pub window_channel_class: u32,
    /// WindowImm / OverlayImm channel class (`0x917b` EVO, `0xc37b`..`0xcb7b` NvDisplay).
    pub window_imm_channel_class: u32,
    /// Cursor immediate channel class (`0x917a` EVO, `0xc37a`..`0xcb7a` NvDisplay).
    pub cursor_channel_class: u32,
    /// EVO Overlay channel class (`0x917e` on Maxwell/Pascal, `0` on NvDisplay).
    pub overlay_channel_class: u32,
    /// Maximum hardware heads supported by this display architecture.
    pub max_heads: u8,
    /// Maximum Serial Output Resources (SORs).
    pub max_sors: u8,
    /// Maximum composition windows (`0` on pre-NVDisplay Maxwell/Pascal).
    pub max_windows: u8,
    /// True for NVDisplay 3.0+ (Volta through Blackwell).
    pub is_nvdisplay: bool,
}

impl DisplayProfile {
    /// Returns the 580.178.04 display profile for `family`, verified against
    /// `nv-kernel.o_binary` `.rodata` per-chip `class_db` tables (`ENGINE_KERNEL_DISPLAY`).
    pub const fn for_family(family: ArchFamily) -> Self {
        match family {
            ArchFamily::Maxwell1 => Self {
                family,
                disp_class: 0x9470,
                sf_user_class: 0x9471,
                capabilities_class: 0,
                core_channel_class: 0x947d,
                window_channel_class: 0x927c,
                window_imm_channel_class: 0x917b,
                cursor_channel_class: 0x917a,
                overlay_channel_class: 0x917e,
                max_heads: 4,
                max_sors: 4,
                max_windows: 0,
                is_nvdisplay: false,
            },
            ArchFamily::Maxwell2 => Self {
                family,
                disp_class: 0x9570,
                sf_user_class: 0x9571,
                capabilities_class: 0,
                core_channel_class: 0x957d,
                window_channel_class: 0x927c,
                window_imm_channel_class: 0x917b,
                cursor_channel_class: 0x917a,
                overlay_channel_class: 0x917e,
                max_heads: 4,
                max_sors: 4,
                max_windows: 0,
                is_nvdisplay: false,
            },
            ArchFamily::Pascal => Self {
                family,
                disp_class: 0x9870,
                sf_user_class: 0x9571,
                capabilities_class: 0,
                core_channel_class: 0x987d,
                window_channel_class: 0x927c,
                window_imm_channel_class: 0x917b,
                cursor_channel_class: 0x917a,
                overlay_channel_class: 0x917e,
                max_heads: 4,
                max_sors: 4,
                max_windows: 0,
                is_nvdisplay: false,
            },
            ArchFamily::Volta => Self {
                family,
                disp_class: 0xc370,
                sf_user_class: 0xc371,
                capabilities_class: 0xc373,
                core_channel_class: 0xc37d,
                window_channel_class: 0xc37e,
                window_imm_channel_class: 0xc37b,
                cursor_channel_class: 0xc37a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            ArchFamily::Turing => Self {
                family,
                disp_class: 0xc570,
                sf_user_class: 0xc371,
                capabilities_class: 0xc573,
                core_channel_class: 0xc57d,
                window_channel_class: 0xc57e,
                window_imm_channel_class: 0xc57b,
                cursor_channel_class: 0xc57a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            ArchFamily::Ampere => Self {
                family,
                disp_class: 0xc670,
                sf_user_class: 0xc671,
                capabilities_class: 0xc673,
                core_channel_class: 0xc67d,
                window_channel_class: 0xc67e,
                window_imm_channel_class: 0xc67b,
                cursor_channel_class: 0xc67a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            // Verified against `.rodata` (`0x1fb40`, `0x1fd78`): Ada and Hopper
            // use `0xc770`/`0xc771`/`0xc773`/`0xc77d` with Ampere `0xc67e`/`0xc67b`/`0xc67a` (no `0xc870`).
            ArchFamily::Ada | ArchFamily::Hopper => Self {
                family,
                disp_class: 0xc770,
                sf_user_class: 0xc771,
                capabilities_class: 0xc773,
                core_channel_class: 0xc77d,
                window_channel_class: 0xc67e,
                window_imm_channel_class: 0xc67b,
                cursor_channel_class: 0xc67a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            ArchFamily::Blackwell1 => Self {
                family,
                disp_class: 0xc970,
                sf_user_class: 0xc971,
                capabilities_class: 0xc973,
                core_channel_class: 0xc97d,
                window_channel_class: 0xc97e,
                window_imm_channel_class: 0xc97b,
                cursor_channel_class: 0xc97a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            ArchFamily::Blackwell2 | ArchFamily::Rubin => Self {
                family,
                disp_class: 0xca70,
                sf_user_class: 0xca71,
                capabilities_class: 0xca73,
                core_channel_class: 0xca7d,
                window_channel_class: 0xca7e,
                window_imm_channel_class: 0xca7b,
                cursor_channel_class: 0xca7a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
        }
    }

    /// Returns the exact 580.178.04 display profile for `(family, boot42_impl)`, handling
    /// GP100 (`0x9770`/`0x977d`) and GB20B (`0xcb70`/`0xcb71`/`0xcb73`/`0xcb7d`/`0xcb7e`/`0xcb7b`/`0xcb7a`).
    pub const fn for_chip(family: ArchFamily, boot42_impl: u32) -> Self {
        match (family, boot42_impl) {
            (ArchFamily::Pascal, 0) => Self {
                family,
                disp_class: 0x9770,
                sf_user_class: 0x9571,
                capabilities_class: 0,
                core_channel_class: 0x977d,
                window_channel_class: 0x927c,
                window_imm_channel_class: 0x917b,
                cursor_channel_class: 0x917a,
                overlay_channel_class: 0x917e,
                max_heads: 4,
                max_sors: 4,
                max_windows: 0,
                is_nvdisplay: false,
            },
            (ArchFamily::Blackwell2, 0xb) => Self {
                family,
                disp_class: 0xcb70,
                sf_user_class: 0xcb71,
                capabilities_class: 0xcb73,
                core_channel_class: 0xcb7d,
                window_channel_class: 0xcb7e,
                window_imm_channel_class: 0xcb7b,
                cursor_channel_class: 0xcb7a,
                overlay_channel_class: 0,
                max_heads: 4,
                max_sors: 4,
                max_windows: 8,
                is_nvdisplay: true,
            },
            _ => Self::for_family(family),
        }
    }

    /// Returns the BAR0 offset of `NV_FUSE_STATUS_OPT_DISPLAY` for `family`:
    /// `0x21c04` on Maxwell–Turing (`_nv030374rm`) and `0x820c04` on Ampere+ (`_nv030373rm`).
    pub const fn opt_display_fuse_reg(family: ArchFamily) -> u32 {
        match family {
            ArchFamily::Maxwell1
            | ArchFamily::Maxwell2
            | ArchFamily::Pascal
            | ArchFamily::Volta
            | ArchFamily::Turing => REG_FUSE_STATUS_OPT_DISPLAY,
            ArchFamily::Ampere
            | ArchFamily::Ada
            | ArchFamily::Hopper
            | ArchFamily::Blackwell1
            | ArchFamily::Blackwell2
            | ArchFamily::Rubin => REG_FUSE_STATUS_OPT_DISPLAY_GA100,
        }
    }

    /// Evaluates whether the display engine is fused-enabled from `NV_FUSE_STATUS_OPT_DISPLAY`
    /// (`0x21c04` pre-Ampere `_nv030374rm` / `0x820c04` Ampere+ `_nv030373rm`: `~val & 1`).
    pub const fn is_fused_enabled(opt_display: u32) -> bool {
        (opt_display & 1) == 0
    }

    /// Evaluates `NV_PTOP` JTAG/display fuse readiness (`0x1373a0`, `_nv039060rm`: `((val >> 3) ^ 1) & 1`).
    pub const fn is_ptop_display_enabled(reg_1373a0: u32) -> bool {
        (((reg_1373a0 >> 3) ^ 1) & 1) != 0
    }

    /// Computes `NV0073_CTRL_CMD_SYSTEM_GET_NUM_HEADS` (`_nv025644rm`) head count:
    /// when `active_only` (`flags & 1 != 0`) is false, returns `total_heads`;
    /// otherwise counts heads in `0..total_heads` whose active bit is set in `active_head_mask`.
    pub const fn count_heads(total_heads: u32, active_head_mask: u32, active_only: bool) -> u32 {
        if !active_only {
            return total_heads;
        }
        let mut count = 0u32;
        let mut i = 0u32;
        while i < total_heads && i < 32 {
            if ((active_head_mask >> i) & 1) != 0 {
                count += 1;
            }
            i += 1;
        }
        count
    }

    /// Validates a display head index against `num_heads` matching `_nv025622rm`
    /// (`NV_ERR_INVALID_ARGUMENT = 0x1f` when `head >= num_heads`).
    pub const fn validate_head_index(head: u32, num_heads: u32) -> Result<u32, u32> {
        if head < num_heads {
            Ok(head)
        } else {
            Err(0x1f)
        }
    }

    /// Returns true if `rm_class` is a recognized display object class (`DispCommon`,
    /// `DispSw`, `OBJDISP`, `DispSfUser`, `DispCapabilities`, or any EVO/NvDisplay channel).
    pub const fn is_display_rm_class(rm_class: u32) -> bool {
        if matches!(
            rm_class,
            0x0073
                | 0xc372
                | 0x9470
                | 0x9471
                | 0x9570
                | 0x9571
                | 0x9770
                | 0x9870
                | 0xc370
                | 0xc371
                | 0xc373
                | 0xc570
                | 0xc573
                | 0xc670
                | 0xc671
                | 0xc673
                | 0xc770
                | 0xc771
                | 0xc773
                | 0xc970
                | 0xc971
                | 0xc973
                | 0xca70
                | 0xca71
                | 0xca73
                | 0xcb70
                | 0xcb71
                | 0xcb73
        ) {
            return true;
        }
        display_channels::DispChannelClass::from_rm_class(rm_class).is_ok()
    }
}

/// Multi-architecture Media Engine (`NVDEC` / `NVENC` / `NVJPG` / `OFA`) class IDs in 580.178.04,
/// verified against `nv-kernel.o_binary` `.rodata` engine tags:
/// - `ENGINE_NVDEC` = `0x8f99e100`
/// - `ENGINE_NVENC` = `0xe97b6c00`
/// - `ENGINE_NVJPG` = `0x2b3a5400`
/// - `ENGINE_OFA`   = `0xdd7bab00`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaEngineProfile {
    pub family: ArchFamily,
    pub nvdec_class: u32,
    pub nvenc_class: Option<u32>,
    pub nvjpg_class: Option<u32>,
    pub ofa_class: Option<u32>,
}

impl MediaEngineProfile {
    pub const fn for_chip(family: ArchFamily, boot42_impl: u32) -> Self {
        match (family, boot42_impl) {
            (ArchFamily::Maxwell1, _) => Self {
                family,
                nvdec_class: 0xb0b0,
                nvenc_class: Some(0xc0b7),
                nvjpg_class: None,
                ofa_class: None,
            },
            (ArchFamily::Maxwell2, _) => Self {
                family,
                nvdec_class: 0xb6b0,
                nvenc_class: Some(0xd0b7),
                nvjpg_class: None,
                ofa_class: None,
            },
            (ArchFamily::Pascal, 0) => Self {
                family,
                nvdec_class: 0xc1b0,
                nvenc_class: Some(0xc1b7),
                nvjpg_class: None,
                ofa_class: None,
            },
            (ArchFamily::Pascal, _) => Self {
                family,
                nvdec_class: 0xc2b0,
                nvenc_class: Some(0xc2b7),
                nvjpg_class: None,
                ofa_class: None,
            },
            (ArchFamily::Volta, _) => Self {
                family,
                nvdec_class: 0xc3b0,
                nvenc_class: Some(0xc3b7),
                nvjpg_class: None,
                ofa_class: None,
            },
            (ArchFamily::Turing, _) => Self {
                family,
                nvdec_class: 0xc4b0,
                nvenc_class: Some(0xc4b7),
                nvjpg_class: Some(0xc4d1),
                ofa_class: Some(0xc6fa),
            },
            (ArchFamily::Ampere, 0) => Self {
                family,
                nvdec_class: 0xc6b0,
                nvenc_class: None,
                nvjpg_class: Some(0xc4d1),
                ofa_class: Some(0xc6fa),
            },
            (ArchFamily::Ampere, _) => Self {
                family,
                nvdec_class: 0xc7b0,
                nvenc_class: Some(0xc7b7),
                nvjpg_class: None,
                ofa_class: Some(0xc7fa),
            },
            (ArchFamily::Ada, _) => Self {
                family,
                nvdec_class: 0xc9b0,
                nvenc_class: Some(0xc9b7),
                nvjpg_class: Some(0xc9d1),
                ofa_class: Some(0xc9fa),
            },
            (ArchFamily::Hopper, _) => Self {
                family,
                nvdec_class: 0xcdb0,
                nvenc_class: None,
                nvjpg_class: Some(0xcdd1),
                ofa_class: Some(0xcdfa),
            },
            (ArchFamily::Blackwell1, _) => Self {
                family,
                nvdec_class: 0xceb0,
                nvenc_class: Some(0xceb7),
                nvjpg_class: Some(0xced0),
                ofa_class: Some(0xcefa),
            },
            (ArchFamily::Blackwell2, boot42_impl) if boot42_impl < 0xb => Self {
                // Discrete Blackwell GB202..GB207 (RTX 50 series, `_nv030498rm`).
                family,
                nvdec_class: 0xcfb0,
                nvenc_class: Some(0xcfb7),
                nvjpg_class: Some(0xcfd1),
                ofa_class: Some(0xcffa),
            },
            (ArchFamily::Blackwell2 | ArchFamily::Rubin, _) => Self {
                // GB20B / GB20C (`_nv030499rm`) and Rubin.
                family,
                nvdec_class: 0xd1b0,
                nvenc_class: Some(0xd1b7),
                nvjpg_class: Some(0xced0),
                ofa_class: Some(0xd1fa),
            },
        }
    }
}

/// `NV_MAX_GPUS` from 580.178.04 `common/inc/nv-gpu-info.h`.
pub const NV_MAX_GPUS: usize = 32;

/// Expected NVIDIA 580.178.04 driver version string checked by `nvidia_get_rm_ops()`.
pub const NV_MODESET_VERSION_STRING: &str = "580.178.04";

/// Nested `pci_info` field of `nv_gpu_info_t` (`common/inc/nv-gpu-info.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvGpuPciInfo {
    pub domain: u32,
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
}

/// Exact 580.178.04 C-ABI layout of `nv_gpu_info_t` (`common/inc/nv-gpu-info.h`, 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvGpuInfo {
    pub gpu_id: u32,
    pub pci_info: NvGpuPciInfo,
    pub needs_numa_setup: u8,
    pub os_device_ptr: usize,
}

impl Default for NvGpuInfo {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl NvGpuInfo {
    pub const fn zeroed() -> Self {
        Self {
            gpu_id: 0,
            pci_info: NvGpuPciInfo {
                domain: 0,
                bus: 0,
                slot: 0,
                function: 0,
            },
            needs_numa_setup: 0,
            os_device_ptr: 0,
        }
    }
}

/// Exact 580.178.04 C-ABI layout of `nvidia_modeset_callbacks_t` (`nv-modeset-interface.h`, 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvModesetCallbacks {
    pub suspend: usize,
    pub resume: usize,
    pub remove: usize,
    pub probe: usize,
}

/// Nested `system_info` field of `nvidia_modeset_rm_ops_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvModesetSystemInfo {
    pub allow_write_combining: u8,
}

/// Exact 580.178.04 C-ABI layout of `nvidia_modeset_rm_ops_t` (`nv-modeset-interface.h`, 72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvModesetRmOps {
    pub version_string: usize,
    pub system_info: NvModesetSystemInfo,
    pub alloc_stack: usize,
    pub free_stack: usize,
    pub enumerate_gpus: usize,
    pub open_gpu: usize,
    pub close_gpu: usize,
    pub op: usize,
    pub set_callbacks: usize,
}

const _: () = {
    assert!(core::mem::size_of::<NvGpuInfo>() == 24);
    assert!(core::mem::offset_of!(NvGpuInfo, gpu_id) == 0);
    assert!(core::mem::offset_of!(NvGpuInfo, pci_info) == 4);
    assert!(core::mem::offset_of!(NvGpuInfo, needs_numa_setup) == 12);
    assert!(core::mem::offset_of!(NvGpuInfo, os_device_ptr) == 16);
    assert!(core::mem::size_of::<NvModesetCallbacks>() == 32);
    assert!(core::mem::size_of::<NvModesetRmOps>() == 72);
};

/// Zero-allocation `nvidia-modeset` RM-side GPU registry matching `nv-modeset-interface.c`.
#[derive(Clone, Copy, Debug)]
pub struct ModesetRegistry {
    gpus: [NvGpuInfo; NV_MAX_GPUS],
    open_refs: [u32; NV_MAX_GPUS],
    count: usize,
    callbacks: Option<NvModesetCallbacks>,
}

impl ModesetRegistry {
    pub const fn new() -> Self {
        Self {
            gpus: [NvGpuInfo::zeroed(); NV_MAX_GPUS],
            open_refs: [0; NV_MAX_GPUS],
            count: 0,
            callbacks: None,
        }
    }

    pub fn register_gpu(&mut self, info: NvGpuInfo) -> bool {
        let mut i = 0;
        while i < self.count {
            if self.gpus[i].gpu_id == info.gpu_id {
                if info.os_device_ptr != 0 || self.gpus[i].os_device_ptr == 0 {
                    self.gpus[i] = info;
                }
                return true;
            }
            i += 1;
        }
        if self.count >= NV_MAX_GPUS {
            return false;
        }
        self.gpus[self.count] = info;
        self.open_refs[self.count] = 0;
        self.count += 1;
        true
    }

    pub fn unregister_gpu(&mut self, gpu_id: u32) -> bool {
        let mut i = 0;
        while i < self.count {
            if self.gpus[i].gpu_id == gpu_id {
                let last = self.count - 1;
                self.gpus[i] = self.gpus[last];
                self.open_refs[i] = self.open_refs[last];
                self.gpus[last] = NvGpuInfo::zeroed();
                self.open_refs[last] = 0;
                self.count = last;
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn enumerate_gpus(&self, out: &mut [NvGpuInfo]) -> u32 {
        let n = self.count.min(out.len());
        let mut i = 0;
        while i < n {
            out[i] = self.gpus[i];
            i += 1;
        }
        n as u32
    }

    pub fn open_gpu(&mut self, gpu_id: u32) -> Result<u32, i32> {
        let mut i = 0;
        while i < self.count {
            if self.gpus[i].gpu_id == gpu_id {
                self.open_refs[i] = self.open_refs[i].saturating_add(1);
                return Ok(self.open_refs[i]);
            }
            i += 1;
        }
        Err(-19) // -ENODEV
    }

    pub fn close_gpu(&mut self, gpu_id: u32) -> Result<u32, i32> {
        let mut i = 0;
        while i < self.count {
            if self.gpus[i].gpu_id == gpu_id {
                self.open_refs[i] = self.open_refs[i].saturating_sub(1);
                return Ok(self.open_refs[i]);
            }
            i += 1;
        }
        Err(-19) // -ENODEV
    }

    pub fn set_callbacks(&mut self, cb: Option<NvModesetCallbacks>) -> i32 {
        if (self.callbacks.is_some() && cb.is_some()) || (self.callbacks.is_none() && cb.is_none())
        {
            return -22; // -EINVAL (matches nv-modeset-interface.c)
        }
        self.callbacks = cb;
        0
    }

    pub const fn callbacks(&self) -> Option<NvModesetCallbacks> {
        self.callbacks
    }

    pub fn gpu_info(&self, gpu_id: u32) -> Option<NvGpuInfo> {
        let mut i = 0;
        while i < self.count {
            if self.gpus[i].gpu_id == gpu_id {
                return Some(self.gpus[i]);
            }
            i += 1;
        }
        None
    }

    pub fn validate_version(version: &str) -> bool {
        version == NV_MODESET_VERSION_STRING
    }
}

impl Default for ModesetRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_profiles_cover_maxwell_through_blackwell() {
        let m1 = DisplayProfile::for_family(ArchFamily::Maxwell1);
        assert_eq!(m1.disp_class, 0x9470);
        assert_eq!(m1.core_channel_class, 0x947d);
        assert_eq!(m1.window_channel_class, 0x927c);
        assert!(!m1.is_nvdisplay);

        let m2 = DisplayProfile::for_family(ArchFamily::Maxwell2);
        assert_eq!(m2.disp_class, 0x9570);
        assert_eq!(m2.window_channel_class, 0x927c);
        assert!(!m2.is_nvdisplay);

        assert_eq!(
            DisplayProfile::for_chip(ArchFamily::Pascal, 0).disp_class,
            0x9770
        );
        assert_eq!(
            DisplayProfile::for_chip(ArchFamily::Pascal, 2).disp_class,
            0x9870
        );

        let v = DisplayProfile::for_family(ArchFamily::Volta);
        assert_eq!(v.disp_class, 0xc370);
        assert_eq!(v.core_channel_class, 0xc37d);
        assert!(v.is_nvdisplay);

        let ada = DisplayProfile::for_family(ArchFamily::Ada);
        assert_eq!(ada.disp_class, 0xc770);
        assert_eq!(ada.window_channel_class, 0xc67e);
        assert_eq!(ada.cursor_channel_class, 0xc67a);

        let b1 = DisplayProfile::for_family(ArchFamily::Blackwell1);
        assert_eq!(b1.disp_class, 0xc970);
        assert_eq!(b1.window_channel_class, 0xc97e);

        let b2 = DisplayProfile::for_family(ArchFamily::Blackwell2);
        assert_eq!(b2.disp_class, 0xca70);
        assert_eq!(b2.window_channel_class, 0xca7e);
        assert!(b2.is_nvdisplay);
        assert_eq!(
            DisplayProfile::for_chip(ArchFamily::Blackwell2, 0xb).disp_class,
            0xcb70
        );

        assert!(DisplayProfile::is_fused_enabled(0));
        assert!(!DisplayProfile::is_fused_enabled(1));
        assert!(DisplayProfile::is_ptop_display_enabled(0));
        assert!(!DisplayProfile::is_ptop_display_enabled(0x8));

        assert_eq!(DisplayProfile::count_heads(4, 0b1010, false), 4);
        assert_eq!(DisplayProfile::count_heads(4, 0b1010, true), 2);
        assert_eq!(DisplayProfile::count_heads(4, 0b1111_1010, true), 2);
        assert_eq!(DisplayProfile::validate_head_index(3, 4), Ok(3));
        assert_eq!(DisplayProfile::validate_head_index(4, 4), Err(0x1f));

        let m1_media = MediaEngineProfile::for_chip(ArchFamily::Maxwell1, 7);
        assert_eq!(m1_media.nvdec_class, 0xb0b0);
        assert_eq!(m1_media.nvenc_class, Some(0xc0b7));
        let v_media = MediaEngineProfile::for_chip(ArchFamily::Volta, 0);
        assert_eq!(v_media.nvdec_class, 0xc3b0);
        assert_eq!(v_media.nvenc_class, Some(0xc3b7));
        let h_media = MediaEngineProfile::for_chip(ArchFamily::Hopper, 0);
        assert_eq!(h_media.nvdec_class, 0xcdb0);
        assert_eq!(h_media.nvenc_class, None);
        assert_eq!(h_media.nvjpg_class, Some(0xcdd1));
        assert_eq!(h_media.ofa_class, Some(0xcdfa));
        let b2_media = MediaEngineProfile::for_chip(ArchFamily::Blackwell2, 2);
        assert_eq!(b2_media.nvdec_class, 0xcfb0);
        assert_eq!(b2_media.nvenc_class, Some(0xcfb7));
        assert_eq!(b2_media.nvjpg_class, Some(0xcfd1));
        assert_eq!(b2_media.ofa_class, Some(0xcffa));
        let gb20b_media = MediaEngineProfile::for_chip(ArchFamily::Blackwell2, 0xb);
        assert_eq!(gb20b_media.nvdec_class, 0xd1b0);
        assert_eq!(gb20b_media.nvenc_class, Some(0xd1b7));
        assert_eq!(gb20b_media.ofa_class, Some(0xd1fa));
    }

    #[test]
    fn modeset_registry_enumerates_opens_and_validates_version() {
        assert!(ModesetRegistry::validate_version("580.178.04"));
        assert!(!ModesetRegistry::validate_version("570.00.00"));
        let mut reg = ModesetRegistry::new();
        let gpu = NvGpuInfo {
            gpu_id: 0x0000_b300,
            pci_info: NvGpuPciInfo {
                domain: 0,
                bus: 0xb3,
                slot: 0,
                function: 0,
            },
            needs_numa_setup: 0,
            os_device_ptr: 0x1000,
        };
        assert!(reg.register_gpu(gpu));
        let mut out = [NvGpuInfo::zeroed(); 4];
        assert_eq!(reg.enumerate_gpus(&mut out), 1);
        assert_eq!(out[0], gpu);
        assert_eq!(reg.open_gpu(0x0000_b300), Ok(1));
        assert_eq!(reg.open_gpu(0x0000_b300), Ok(2));
        assert_eq!(reg.close_gpu(0x0000_b300), Ok(1));
        assert_eq!(reg.open_gpu(0xdead_beef), Err(-19));
        assert_eq!(reg.set_callbacks(None), -22);
        assert_eq!(reg.set_callbacks(Some(NvModesetCallbacks::default())), 0);
        assert_eq!(reg.set_callbacks(Some(NvModesetCallbacks::default())), -22);
        assert_eq!(reg.set_callbacks(None), 0);
        assert!(reg.register_gpu(gpu));
        assert_eq!(reg.enumerate_gpus(&mut out), 1);
        assert!(reg.unregister_gpu(0x0000_b300));
        assert_eq!(reg.enumerate_gpus(&mut out), 0);
    }

    #[test]
    fn ada_display_profile_and_opt_display_fuse_register_match_stock_580() {
        let ada = DisplayProfile::for_family(ArchFamily::Ada);
        assert_eq!(ada.disp_class, 0xc770);
        assert_eq!(ada.sf_user_class, 0xc771);
        assert_eq!(ada.capabilities_class, 0xc773);
        assert_eq!(ada.core_channel_class, 0xc77d);
        assert_eq!(ada.window_channel_class, 0xc67e);
        assert_eq!(ada.window_imm_channel_class, 0xc67b);
        assert_eq!(ada.cursor_channel_class, 0xc67a);
        assert_eq!(ada.max_heads, 4);
        assert_eq!(ada.max_sors, 4);
        assert_eq!(ada.max_windows, 8);
        assert_eq!(
            DisplayProfile::opt_display_fuse_reg(ArchFamily::Turing),
            REG_FUSE_STATUS_OPT_DISPLAY
        );
        assert_eq!(
            DisplayProfile::opt_display_fuse_reg(ArchFamily::Ampere),
            REG_FUSE_STATUS_OPT_DISPLAY_GA100
        );
        assert_eq!(
            DisplayProfile::opt_display_fuse_reg(ArchFamily::Ada),
            REG_FUSE_STATUS_OPT_DISPLAY_GA100
        );
        assert_eq!(
            DisplayProfile::opt_display_fuse_reg(ArchFamily::Blackwell1),
            REG_FUSE_STATUS_OPT_DISPLAY_GA100
        );
    }
}
