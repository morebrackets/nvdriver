//! Display channel catalog, user-area/pushbuffer offsets, capability registers,
//! `NV0073` RM control layouts, IRQ callback dispatch, and `nvidia-drm` DMA-BUF/PRIME/GEM
//! metadata structures for NVIDIA 580.178.04 (Maxwell EVO through Blackwell NvDisplay).
//!
//! Every constant, struct layout, status code, bitmask, and register formula is derived
//! directly via REA of `nv-kernel.o_binary` (580.178.04) and `nvidia-drm-ioctl.h`.

use crate::gpu::chip_arch::ArchFamily;

/// RM status codes used by display channel & `NV0073` control handlers.
pub const NV_OK: u32 = 0x0000;
pub const NV_ERR_INVALID_ARGUMENT: u32 = 0x001f;
pub const NV_ERR_INVALID_CLASS: u32 = 0x0021;
pub const NV_ERR_INVALID_STATE: u32 = 0x0040;
pub const NV_ERR_INVALID_OPERATION: u32 = 0x0053;
pub const NV_ERR_NOT_SUPPORTED: u32 = 0x0056;
pub const NV_ERR_TIMEOUT: u32 = 0x0065;
pub const NV_ERR_GENERIC: u32 = 0xffff;

/// `NV04_DISPLAY_COMMON` (`DispCommon`) RM class ID (all architectures).
pub const NV04_DISPLAY_COMMON: u32 = 0x0073;
/// `NVC372_DISPLAY_SW` software display class (Volta–Blackwell).
pub const NVC372_DISPLAY_SW: u32 = 0xc372;
/// `NVC77F_ANY_CHANNEL` / RG-line channel class (Ampere–Blackwell).
pub const NVC77F_ANY_CHANNEL: u32 = 0xc77f;

/// `NV_PDISP_FE_*` and `NV_PDISP_IHUB_*` BAR0 register offsets verified from
/// `nv-kernel.o_binary` (`_nv025114rm`, `_nv024198rm`, `_nv024303rm`, `_nv023736rm`,
/// `_nv024458rm`, `_nv040140rm`, `_nv040150rm`, `_nv040167rm`, `_nv040151rm`,
/// `_nv051392rm`, `_nv051408rm`, `_nv060382rm`, `_nv038785rm`, `_nv060385rm`).
pub mod regs {
    pub const NV_PDISP_FE_PBCLIENT_CONFIG: u32 = 0x0061_0010;
    pub const NV_PDISP_FE_PBCLIENT_ADDR: u32 = 0x0061_0014;
    pub const NV_PDISP_FE_HW_SYS_CAP: u32 = 0x0061_0018;
    pub const NV_PDISP_FE_SW_SYS_CAP: u32 = 0x0061_0020;
    pub const NV_PDISP_FE_SW_MISC_CAPA: u32 = 0x0061_0024;
    pub const NV_PDISP_FE_MISC_CONFIGA: u32 = 0x0061_0034;
    pub const NV_PDISP_FE_HEAD_CTRL_BASE: u32 = 0x0061_0038;
    pub const NV_PDISP_FE_HEAD_CTRL_STRIDE: u32 = 0x0000_0800;
    pub const NV_PDISP_FE_CAP_REG0: u32 = 0x0061_1848;
    pub const NV_PDISP_FE_CAP_REG1: u32 = 0x0061_1400;
    pub const NV_PDISP_FE_CAP_REG2: u32 = 0x0061_1408;
    pub const NV_PDISP_FE_CAP_REG3: u32 = 0x0061_140c;
    pub const NV_PDISP_FE_CAP_REG4: u32 = 0x0000_9080;
    pub const NV_PDISP_FE_SOR_CLK_MUX: u32 = 0x0061_2000;
    pub const NV_PDISP_FE_MISC_CTRL_61206C: u32 = 0x0061_206c;
    pub const NV_PDISP_RG_RASTER_ACTIVE_BASE: u32 = 0x0061_6340;
    pub const NV_PDISP_RG_RASTER_ACTIVE_STRIDE: u32 = 0x0000_0800;
    /// `NV_PDISP_RG_RASTER_V_EXTEND_HEIGHT_*` & multiplier (`_nv035189rm`), stride `0x800`.
    pub const NV_PDISP_RG_RASTER_V_EXTEND_HEIGHT_BP_BASE: u32 = 0x0061_6360;
    pub const NV_PDISP_RG_RASTER_V_EXTEND_HEIGHT_FP_BASE: u32 = 0x0061_6364;
    pub const NV_PDISP_RG_RASTER_V_EXTEND_MULT_BASE: u32 = 0x0061_63c8;

    /// `NV_PDISP_SF_DP_*` DP-MST stream & link control registers (`_nv057193rm`, `_nv057143rm`), stride `0x800`.
    pub const NV_PDISP_SF_STRIDE: u32 = 0x0000_0800;
    pub const NV_PDISP_SF_DP_STREAM_CTL_TS_BASE: u32 = 0x0061_c118;
    pub const NV_PDISP_SF_DP_STREAM_CTL_SLOTS_BASE: u32 = 0x0061_c120;
    pub const NV_PDISP_SF_DP_LINKCTL_BASE: u32 = 0x0061_c130;
    pub const NV_PDISP_SF_DP_STREAM_CTL_ALLOC_BASE: u32 = 0x0061_c14c;

    /// Per-SOR register bank (`_nv051392rm`, `_nv051408rm`), stride `0x800`.
    pub const NV_PDISP_SOR_STRIDE: u32 = 0x0000_0800;
    pub const NV_PDISP_SOR_CAP_BASE: u32 = 0x0062_0004;
    pub const NV_PDISP_SOR_SEQ_CTL_BASE: u32 = 0x0062_0018;
    pub const NV_PDISP_SOR_PWR_BASE: u32 = 0x0062_002c;
    pub const NV_PDISP_SOR_SET_CONTROL_BASE: u32 = 0x0062_0030;

    /// `NV_PDISP_IHUB_COMMON_CAP*` (`_nv060382rm`, `_nv038785rm`, `_nv060385rm`).
    pub const NV_PDISP_IHUB_COMMON_CAPA: u32 = 0x0062_5000;
    pub const NV_PDISP_IHUB_COMMON_CAPB: u32 = 0x0062_5004;
    pub const NV_PDISP_IHUB_COMMON_CAPC: u32 = 0x0062_5008;
    pub const NV_PDISP_IHUB_COMMON_CAPD: u32 = 0x0062_500c;
    pub const NV_PDISP_IHUB_COMMON_CAPE: u32 = 0x0062_5010;

    /// User-area base addresses (`_nv040102rm`, `_nv040104rm`, `_nv040106rm`, `_nv040108rm`, `_nv040109rm`).
    pub const NV_UDISP_EVO_BASE: u32 = 0x0064_0000;
    pub const NV_UDISP_NVDISP_CORE_BASE: u32 = 0x0068_0000;
    pub const NV_UDISP_NVDISP_CORE_SIZE: u32 = 0x0001_0000;
    pub const NV_UDISP_NVDISP_NONCORE_BASE: u32 = 0x0068_f000;
    /// EVO (`v02_*` Maxwell/Pascal) `DispSfUser` BAR0 base (`_nv040108rm`, `0x690000`).
    pub const NV_UDISP_EVO_SFUSER_BASE: u32 = 0x0069_0000;
    /// NvDisplay (`v03_00+` Volta–Blackwell, incl. Ada `0xc771`) `DispSfUser` BAR0 base (`_nv040109rm`, `0x6f0000`).
    pub const NV_UDISP_NVDISP_SFUSER_BASE: u32 = 0x006f_0000;
    pub const NV_UDISP_BLACKWELL_SFUSER_BASE: u32 = 0x006f_0000;
    pub const NV_UDISP_CHANNEL_STRIDE: u32 = 0x0000_1000;
}

/// Exact `DISPCHNCLASS` enum matching `nv-kernel.o_binary` `_nv040104rm` (`0x6435920`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispChannelClass {
    CursorImm = 0,
    OverlayImm = 1,
    Base = 2,
    Core = 3,
    Overlay = 4,
    WindowImm = 5,
    Window = 6,
    Any = 7,
}

impl DispChannelClass {
    /// Maps an RM display channel class ID (`0x917a..0xcc7e`, `0xc77f`) to `DispChannelClass`
    /// with exact parity to `_nv040104rm` in `nv-kernel.o_binary` (580.178.04).
    pub const fn from_rm_class(rm_class: u32) -> Result<Self, u32> {
        match rm_class {
            0x917a | 0xc37a | 0xc57a | 0xc67a | 0xc97a | 0xca7a | 0xcb7a | 0xcc7a => {
                Ok(Self::CursorImm)
            }
            0x917b => Ok(Self::OverlayImm),
            0x927c => Ok(Self::Base),
            0x947d | 0x957d | 0x977d | 0x987d | 0xc37d | 0xc57d | 0xc67d | 0xc77d | 0xc97d
            | 0xca7d | 0xcb7d | 0xcc7d => Ok(Self::Core),
            0x917e => Ok(Self::Overlay),
            0xc37b | 0xc57b | 0xc67b | 0xc97b | 0xca7b | 0xcb7b | 0xcc7b => Ok(Self::WindowImm),
            0xc37e | 0xc57e | 0xc67e | 0xc97e | 0xca7e | 0xcb7e | 0xcc7e => Ok(Self::Window),
            0xc77f => Ok(Self::Any),
            _ => Err(NV_ERR_INVALID_ARGUMENT),
        }
    }

    /// True if this channel class uses a DMA pushbuffer (`is_dma != 0` in `_nv025217rm`).
    /// Matches `nvRMAllocateWindowChannels+0xc6..0x114` which allocates both `Window`
    /// and `WindowImm` via `RmAllocEvoChannel` 40-byte DMA; only `CursorImm` (and legacy
    /// EVO `OverlayImm`) are PIO.
    pub const fn is_dma(self) -> bool {
        matches!(
            self,
            Self::Core | Self::Base | Self::Overlay | Self::Window | Self::WindowImm
        )
    }
}

/// Computes the EVO v02_01 (Maxwell1) channel number, matching `_nv040092rm` bit-for-bit.
/// Returns `Err(NV_ERR_GENERIC)` (`0xffff`) on invalid class/instance.
pub const fn evo_v0201_channel_num(class: DispChannelClass, instance: u32) -> Result<u32, u32> {
    match class {
        DispChannelClass::Core => Ok(0),
        DispChannelClass::Base if instance < 4 => Ok(instance + 1),
        DispChannelClass::Overlay if instance < 4 => Ok(instance + 5),
        DispChannelClass::OverlayImm if instance < 4 => Ok(instance + 9),
        DispChannelClass::CursorImm if instance < 4 => Ok(instance + 13),
        _ => Err(NV_ERR_GENERIC),
    }
}

/// Computes the EVO v02_05 (Maxwell2 / Pascal) channel number, matching `_nv040093rm` bit-for-bit.
/// Returns `Err(NV_ERR_INVALID_ARGUMENT)` (`0x1f`) on invalid class/instance.
pub const fn evo_v0205_channel_num(class: DispChannelClass, instance: u32) -> Result<u32, u32> {
    match class {
        DispChannelClass::Core => Ok(0),
        DispChannelClass::Base if instance < 4 => Ok(instance + 1),
        DispChannelClass::Overlay if instance < 4 => Ok(instance + 5),
        DispChannelClass::OverlayImm if instance < 4 => Ok(instance + 0x0d),
        DispChannelClass::CursorImm if instance < 4 => Ok(instance + 0x11),
        _ => Err(NV_ERR_INVALID_ARGUMENT),
    }
}

/// Computes the NvDisplay v03_00+ (Volta–Blackwell) channel number, matching `_nv040094rm` bit-for-bit.
pub const fn nvdisp_v0300_channel_num(
    class: DispChannelClass,
    instance: u32,
    head_mask: u32,
    window_mask: u32,
) -> Result<u32, u32> {
    match class {
        DispChannelClass::Core => Ok(0),
        DispChannelClass::Window => {
            if instance >= 32 {
                Err(NV_ERR_INVALID_ARGUMENT)
            } else if ((window_mask >> instance) & 1) == 0 {
                Err(NV_ERR_NOT_SUPPORTED)
            } else {
                Ok(instance + 1)
            }
        }
        DispChannelClass::WindowImm => {
            if instance >= 32 {
                Err(NV_ERR_INVALID_ARGUMENT)
            } else if ((window_mask >> instance) & 1) == 0 {
                Err(NV_ERR_NOT_SUPPORTED)
            } else {
                Ok(instance + 0x21)
            }
        }
        DispChannelClass::CursorImm => {
            if instance >= 8 {
                Err(NV_ERR_INVALID_ARGUMENT)
            } else if ((head_mask >> instance) & 1) == 0 {
                Err(NV_ERR_NOT_SUPPORTED)
            } else {
                Ok(instance + 0x49)
            }
        }
        DispChannelClass::Any => Ok(0x7f),
        DispChannelClass::OverlayImm | DispChannelClass::Base | DispChannelClass::Overlay => {
            Err(NV_ERR_INVALID_CLASS)
        }
    }
}

/// User-area (pushbuffer / DMA-control) BAR0 offset and mapping size for a display channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispUserArea {
    pub offset: u32,
    pub size: u32,
}

/// Computes EVO channel user-area offset & size (`_nv040098rm` / `_nv040099rm`):
/// `(channel_num + 0x640) * 0x1000`, size `0x1000`.
pub const fn evo_user_area(channel_num: u32) -> DispUserArea {
    DispUserArea {
        offset: (channel_num + 0x640) * regs::NV_UDISP_CHANNEL_STRIDE,
        size: regs::NV_UDISP_CHANNEL_STRIDE,
    }
}

/// Computes NvDisplay channel user-area offset & size (`_nv040100rm`):
/// - Core (`channel_num == 0`): `offset = 0x680000`, `size = 0x10000`
/// - Non-core (`channel_num > 0`): `offset = (channel_num + 0x68f) * 0x1000`, `size = 0x1000`
pub const fn nvdisp_user_area(class: DispChannelClass, channel_num: u32) -> DispUserArea {
    let offset = if channel_num == 0 {
        regs::NV_UDISP_NVDISP_CORE_BASE
    } else {
        (channel_num + 0x68f) * regs::NV_UDISP_CHANNEL_STRIDE
    };
    let size = match class {
        DispChannelClass::Core => regs::NV_UDISP_NVDISP_CORE_SIZE,
        DispChannelClass::CursorImm | DispChannelClass::WindowImm | DispChannelClass::Window => {
            regs::NV_UDISP_CHANNEL_STRIDE
        }
        _ => 0,
    };
    DispUserArea { offset, size }
}

/// Returns the `DispSfUser` BAR0 register base and size for `family`, matching
/// `_nv005909rm` in 580.196.07 `nv-kernel.o_binary`: EVO (`Maxwell`/`Pascal`, `_nv040108rm`)
/// at `0x690000`, and NvDisplay `v03_00+` (`Volta`–`Blackwell`, incl. Ada `0xc771`, `_nv040109rm`)
/// at `0x6f0000`.
pub const fn disp_sf_user_area(family: ArchFamily) -> DispUserArea {
    let offset = match family {
        ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal => {
            regs::NV_UDISP_EVO_SFUSER_BASE
        }
        ArchFamily::Volta
        | ArchFamily::Turing
        | ArchFamily::Ampere
        | ArchFamily::Ada
        | ArchFamily::Hopper
        | ArchFamily::Blackwell1
        | ArchFamily::Blackwell2
        | ArchFamily::Rubin => regs::NV_UDISP_NVDISP_SFUSER_BASE,
    };
    DispUserArea {
        offset,
        size: regs::NV_UDISP_CHANNEL_STRIDE,
    }
}

/// Exact per-SOR register offsets returned by `_nv051392rm` (`NV_PDISP_SOR_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SorRegOffsets {
    pub set_control: u32,
    pub cap: u32,
    pub pwr: u32,
}

impl SorRegOffsets {
    /// Matches `_nv051392rm` bit-for-bit:
    /// `set_control = sor * 0x800 + 0x620030`,
    /// `cap = sor * 0x800 + 0x620004`,
    /// `pwr = sor * 0x800 + 0x62002c`.
    pub const fn for_sor(sor_index: u32) -> Self {
        let base = sor_index * regs::NV_PDISP_SOR_STRIDE;
        Self {
            set_control: base + regs::NV_PDISP_SOR_SET_CONTROL_BASE,
            cap: base + regs::NV_PDISP_SOR_CAP_BASE,
            pwr: base + regs::NV_PDISP_SOR_PWR_BASE,
        }
    }
}

/// Computes the updated `NV_PDISP_SOR_SEQ_CTL` (`sor * 0x800 + 0x620018`) value
/// matching `_nv051408rm` bit-for-bit:
/// `(cur & 0xf8f8ffff) | ((protocol & 7) << 16) | ((owner & 7) << 24)`.
pub const fn sor_seq_ctl_rmw(current: u32, protocol: u32, owner: u32) -> u32 {
    (current & 0xf8f8_ffff) | ((protocol & 7) << 16) | ((owner & 7) << 24)
}

/// Computes the updated `NV_PDISP_FE_HEAD_CTRL` (`head * 0x800 + 0x610038`) value
/// matching `_nv040167rm` bit-for-bit (`val == 0` -> `0x3ff`, else `val & 0xffffff`).
pub const fn head_ctrl_rmw(current: u32, requested: u32) -> (u32, u32) {
    let prev = current & 0x00ff_ffff;
    let next = if requested == 0 {
        (current & 0xff00_0000) | 0x3ff
    } else {
        (current & 0xff00_0000) | (requested & 0x00ff_ffff)
    };
    (prev, next)
}

/// Unpacks `NV_PDISP_RG_RASTER_ACTIVE` (`head * 0x800 + 0x616340`, `_nv040140rm`)
/// into `(active_x, active_y)` = `(raw & 0xffff, raw >> 16)`.
pub const fn unpack_raster_active(raw: u32) -> (u32, u32) {
    (raw & 0xffff, raw >> 16)
}

/// Exact 16-byte PIO display channel alloc params (`NV507A`/`NVC37A`/`NVC37B` etc., `_nv025217rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvDispPioChannelAllocParams {
    pub channel_instance: u32,
    pub h_object_notify: u32,
    pub p_control: u64,
}

/// Exact 40-byte DMA display channel alloc params (`NV947D`/`NVC37D`/`NVC37E` etc., `_nv025217rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvDispDmaChannelAllocParams {
    pub channel_instance: u32,
    pub h_object_buffer: u32,
    pub h_object_notify: u32,
    pub offset: u32,
    pub p_control: u64,
    pub flags: u32,
    pub initial_get_put_offset: u32,
    pub h_object_error: u32,
    pub pad: u32,
}

impl NvDispDmaChannelAllocParams {
    /// Extracts `connectPbAtGrab` flag matching `_nv025217rm`: `((flags >> 1) ^ 1) & 1`.
    pub const fn connect_pb_at_grab(&self) -> bool {
        (((self.flags >> 1) ^ 1) & 1) != 0
    }

    /// Validates pushbuffer backing size against `pb_size_log2` matching `_nv040165rm`:
    /// requires `buffer_size >= (1 << ((pb_size_log2 + 12) & 31)) - 1`.
    pub const fn validate_pb_size(buffer_size: u64, pb_size_log2: u32) -> Result<(), u32> {
        let min_bytes = (1u64 << ((pb_size_log2.wrapping_add(12)) & 31)) - 1;
        if buffer_size < min_bytes {
            Err(NV_ERR_INVALID_ARGUMENT)
        } else {
            Ok(())
        }
    }
}

/// Exact `NV0073_CTRL_CMD_*` control IDs & parameter sizes verified against
/// `nv-kernel.o_binary` `.rodata+0x4d984e0` (248 entries).
pub mod ctrl {
    pub const NV0073_CTRL_CMD_SYSTEM_GET_CAPS_V2: u32 = 0x0073_0101;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_NUM_HEADS: u32 = 0x0073_0102;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_SCANLINE: u32 = 0x0073_0103;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_VBLANK_COUNTER: u32 = 0x0073_0104;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_VBLANK_ENABLE: u32 = 0x0073_0105;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_VBLANK_ACTIVE: u32 = 0x0073_0106;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_CONNECT_STATE: u32 = 0x0073_0109;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_SUPPORTED: u32 = 0x0073_0116;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_INTERNAL_DISPLAYS: u32 = 0x0073_0129;
    pub const NV0073_CTRL_CMD_SPECIFIC_GET_TYPE: u32 = 0x0073_0240;
    pub const NV0073_CTRL_CMD_SPECIFIC_GET_EDID_V2: u32 = 0x0073_0245;
    pub const NV0073_CTRL_CMD_SPECIFIC_GET_CONNECTOR_DATA: u32 = 0x0073_0250;
    pub const NV0073_CTRL_CMD_SPECIFIC_SET_HDMI_ENABLE: u32 = 0x0073_0273;
    pub const NV0073_CTRL_CMD_SPECIFIC_SET_OD_PACKET: u32 = 0x0073_0288;
    pub const NV0073_CTRL_CMD_SPECIFIC_SET_OD_PACKET_CTRL: u32 = 0x0073_02a9;
    pub const NV0073_CTRL_CMD_SYSTEM_GET_HOTPLUG_UNPLUG_STATE: u32 = 0x0073_0401;
    pub const NV0073_CTRL_CMD_SYSTEM_SET_RG_LINE_CALLBACK: u32 = 0x0073_0402;
    pub const NV0073_CTRL_CMD_DFP_GET_INFO: u32 = 0x0073_1140;
    /// DP-MST stream & topology controls (`_nv025343rm`, `_nv025359rm`, `_nv025339rm`).
    pub const NV0073_CTRL_CMD_DP_SET_STREAM_CONFIG: u32 = 0x0073_1362;
    pub const NV0073_CTRL_CMD_DP_GET_CAPS: u32 = 0x0073_1369;
    pub const NV0073_CTRL_CMD_DP_SINGLE_HEAD_MULTI_STREAM_MODE: u32 = 0x0073_136c;
    /// VRR / G-Sync controls (`_nv025569rm`, `_nv025571rm`, `_nv025573rm`, `_nv025557rm`, `_nv025559rm`).
    pub const NV0073_CTRL_CMD_SYSTEM_GET_VRR_STATE: u32 = 0x0073_1701;
    pub const NV0073_CTRL_CMD_SYSTEM_SET_VRR_CONTROL: u32 = 0x0073_1702;
    pub const NV0073_CTRL_CMD_SPECIFIC_SET_VRR: u32 = 0x0073_1703;
    pub const NV0073_CTRL_CMD_SYSTEM_ENABLE_VRR_HEAD: u32 = 0x0073_1704;
    pub const NV0073_CTRL_CMD_SYSTEM_DISABLE_VRR_HEAD: u32 = 0x0073_1705;
    /// `NV30F1` Framelock / G-Sync sync-group controls (`_nv034538rm`, `_nv034531rm`).
    pub const NV30F1_CTRL_CMD_GSYNC_GET_VERSION: u32 = 0x30f1_0101;
    pub const NV30F1_CTRL_CMD_GSYNC_GET_STATUS_SYNC: u32 = 0x30f1_0110;
}

/// Boolean capability flags corresponding to `OBJDISP` offsets in `_nv023264rm`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispSystemCapsFlags {
    pub cap_b0_bit0: bool, // OBJDISP +0x190d
    pub cap_b0_bit4: bool, // OBJDISP +0x190c
    pub cap_b0_bit6: bool, // OBJDISP +0x193d
    pub cap_b0_bit7: bool, // OBJDISP +0x193f
    pub cap_b1_bit0: bool, // OBJDISP +0x1961
    pub cap_b1_bit1: bool, // OBJDISP +0x1962
    pub cap_b1_bit2: bool, // OBJDISP +0x1963
    pub cap_b1_bit3: bool, // OBJDISP +0x1916
    pub cap_b1_bit4: bool, // OBJDISP +0x197d
    pub cap_b1_bit5: bool, // OBJDISP +0x1922
    /// Inverted polarity in `_nv023264rm`: set when `*(u8*)(OBJDISP + 0x19b7) == 0`.
    pub cap_b1_bit6_inverted: bool,
}

impl DispSystemCapsFlags {
    /// Packs the 2-byte `NV0073_CTRL_SYSTEM_GET_CAPS_V2` (`0x00730101`) capability table,
    /// matching `_nv023264rm` bit-for-bit.
    pub const fn pack(self) -> [u8; 2] {
        let mut b0 = 0u8;
        let mut b1 = 0u8;
        if self.cap_b0_bit0 {
            b0 |= 0x01;
        }
        if self.cap_b0_bit4 {
            b0 |= 0x10;
        }
        if self.cap_b0_bit6 {
            b0 |= 0x40;
        }
        if self.cap_b0_bit7 {
            b0 |= 0x80;
        }
        if self.cap_b1_bit0 {
            b1 |= 0x01;
        }
        if self.cap_b1_bit1 {
            b1 |= 0x02;
        }
        if self.cap_b1_bit2 {
            b1 |= 0x04;
        }
        if self.cap_b1_bit3 {
            b1 |= 0x08;
        }
        if self.cap_b1_bit4 {
            b1 |= 0x10;
        }
        if self.cap_b1_bit5 {
            b1 |= 0x20;
        }
        if !self.cap_b1_bit6_inverted {
            b1 |= 0x40;
        }
        [b0, b1]
    }

    /// Merges `new_caps` into `accum` across SLI subdevices (`param_4 != 0` in `_nv023264rm`):
    /// - Byte 0: AND bits `{0, 4, 6, 7}` (`0xd1`), OR bits `{1, 2, 3, 5}` (`0x2e`).
    /// - Byte 1: AND bits `{0, 1, 2, 3, 5}` (`0x2f`), OR bits `{4, 6, 7}` (`0xd0`).
    pub const fn merge_sli(accum: [u8; 2], new_caps: [u8; 2]) -> [u8; 2] {
        let b0 = (accum[0] & new_caps[0] & 0xd1) | ((accum[0] | new_caps[0]) & 0x2e);
        let b1 = (accum[1] & new_caps[1] & 0x2f) | ((accum[1] | new_caps[1]) & 0xd0);
        [b0, b1]
    }
}

/// `NV0073_CTRL_SYSTEM_GET_NUM_HEADS_PARAMS` (`0x00730102`, 12 bytes, `_nv025644rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073GetNumHeadsParams {
    pub sub_device_instance: u32,
    pub flags: u32,
    pub num_heads: u32,
}

/// `NV0073_CTRL_SYSTEM_GET_SCANLINE_PARAMS` (`0x00730103`, 32 bytes, `_nv025622rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073GetScanlineParams {
    pub sub_device_instance: u32,
    pub head: u32,
    pub current_scanline: u32,
    pub b_in_vblank: u8,
    pub b_dsi_valid: u8,
    pub pad0: u16,
    pub dsi_scanline: u32,
    pub rg_scanline: u32,
    pub b_crc_valid: u8,
    pub pad1: [u8; 3],
    pub rg_vblank: u32,
}

/// `NV0073_CTRL_SYSTEM_GET_SUPPORTED_PARAMS` (`0x00730116`, 12 bytes, `_nv025640rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073GetSupportedParams {
    pub sub_device_instance: u32,
    pub display_mask: u32,
    pub display_mask_ddc: u32,
}

/// `NV0073_CTRL_SPECIFIC_GET_TYPE_PARAMS` (`0x00730240`, 12 bytes, `_nv025511rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073SpecificGetTypeParams {
    pub sub_device_instance: u32,
    pub display_id: u32,
    /// `0` = unknown, `1` = CRT, `2` = DFP.
    pub display_type: u32,
}

/// Header of `NV0073_CTRL_SPECIFIC_GET_EDID_V2_PARAMS` (`0x00730245`, 2064 bytes total, `_nv025485rm`).
/// Followed by `edid_buffer: [u8; 2048]` (`NV0073_CTRL_SPECIFIC_GET_EDID_MAX_EDID_BYTES = 0x800`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073GetEdidV2Header {
    pub sub_device_instance: u32,
    pub display_id: u32,
    pub buffer_size: u32,
    pub flags: u32,
}

pub const NV0073_MAX_EDID_BYTES: usize = 0x800;

impl Nv0073GetEdidV2Header {
    /// Validates `display_id` is a single bit (power of two) and `len <= 0x800`,
    /// matching `_nv025485rm`.
    pub const fn validate_single_display_id(display_id: u32) -> Result<(), u32> {
        if display_id == 0 || ((display_id - 1) & display_id) != 0 {
            Err(NV_ERR_INVALID_ARGUMENT)
        } else {
            Ok(())
        }
    }
}

/// `NV0073_CTRL_SYSTEM_GET_HOTPLUG_UNPLUG_STATE_PARAMS` (`0x00730401`, 16 bytes, `_nv025436rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073HotplugStateParams {
    pub sub_device_instance: u32,
    pub flags: u32,
    pub hotplug_mask: u32,
    pub unplug_mask: u32,
}

/// `NV0073_CTRL_SYSTEM_SET_RG_LINE_CALLBACK_PARAMS` (`0x00730402`, 28 bytes, `_nv025438rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073RgLineCallbackParams {
    pub sub_device_instance: u32,
    pub enable: u32,
    pub head: u32,
    pub rg_line_num: u32,
    pub param1: u32,
    pub param2: u32,
    pub h_memory: u32,
}

/// All 14 `rm_kernel_rmapi_op` opcodes verified from `nv-kernel.o_binary` `0x6ed9510`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RmKernelOp {
    Free = 0x00,
    AllocMemory = 0x02,
    Alloc = 0x15,
    VidHeapControl = 0x20,
    MapMemory = 0x21,
    UnmapMemory = 0x22,
    AllocContextDma2 = 0x27,
    MapMemoryDma = 0x2e,
    UnmapMemoryDma = 0x2f,
    BindContextDma = 0x31,
    Control = 0x36,
    DupObject = 0x37,
    Nvos61 = 0x3d,
    Nvos62 = 0x3e,
}

impl RmKernelOp {
    pub const fn from_u32(op: u32) -> Option<Self> {
        match op {
            0x00 => Some(Self::Free),
            0x02 => Some(Self::AllocMemory),
            0x15 => Some(Self::Alloc),
            0x20 => Some(Self::VidHeapControl),
            0x21 => Some(Self::MapMemory),
            0x22 => Some(Self::UnmapMemory),
            0x27 => Some(Self::AllocContextDma2),
            0x2e => Some(Self::MapMemoryDma),
            0x2f => Some(Self::UnmapMemoryDma),
            0x31 => Some(Self::BindContextDma),
            0x36 => Some(Self::Control),
            0x37 => Some(Self::DupObject),
            0x3d => Some(Self::Nvos61),
            0x3e => Some(Self::Nvos62),
            _ => None,
        }
    }
}

/// Display IRQ event types dispatched to registered modeset/DRM listeners.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispIrqEventKind {
    Hotplug = 1,
    Vblank = 2,
    RgLine = 3,
}

/// Registered display IRQ callback slot (hotplug / vblank / RG-line).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispIrqCallback {
    pub active: bool,
    pub kind: u32,
    pub gpu_id: u32,
    pub head_or_dpy_mask: u32,
    pub rg_line_num: u32,
    pub callback_fn: usize,
    pub user_data: usize,
}

pub const MAX_DISP_IRQ_CALLBACKS: usize = 16;

/// Zero-allocation display IRQ callback table for hotplug, vblank, and RG-line events.
#[derive(Clone, Copy, Debug)]
pub struct DispIrqRegistry {
    slots: [DispIrqCallback; MAX_DISP_IRQ_CALLBACKS],
    hotplug_pending_mask: u32,
    unplug_pending_mask: u32,
    vblank_counters: [u32; 8],
    suspended_gpu_mask: u32,
}

impl DispIrqRegistry {
    pub const fn new() -> Self {
        Self {
            slots: [DispIrqCallback {
                active: false,
                kind: 0,
                gpu_id: 0,
                head_or_dpy_mask: 0,
                rg_line_num: 0,
                callback_fn: 0,
                user_data: 0,
            }; MAX_DISP_IRQ_CALLBACKS],
            hotplug_pending_mask: 0,
            unplug_pending_mask: 0,
            vblank_counters: [0; 8],
            suspended_gpu_mask: 0,
        }
    }

    pub fn register(
        &mut self,
        kind: DispIrqEventKind,
        gpu_id: u32,
        head_or_dpy_mask: u32,
        rg_line_num: u32,
        callback_fn: usize,
        user_data: usize,
    ) -> Result<usize, u32> {
        if callback_fn == 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if matches!(kind, DispIrqEventKind::Vblank | DispIrqEventKind::RgLine)
            && head_or_dpy_mask >= 8
        {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let mut i = 0;
        while i < MAX_DISP_IRQ_CALLBACKS {
            if !self.slots[i].active {
                self.slots[i] = DispIrqCallback {
                    active: true,
                    kind: kind as u32,
                    gpu_id,
                    head_or_dpy_mask,
                    rg_line_num,
                    callback_fn,
                    user_data,
                };
                return Ok(i);
            }
            i += 1;
        }
        Err(NV_ERR_GENERIC)
    }

    pub fn unregister(&mut self, slot: usize) -> bool {
        if slot >= MAX_DISP_IRQ_CALLBACKS || !self.slots[slot].active {
            return false;
        }
        self.slots[slot].active = false;
        self.slots[slot].callback_fn = 0;
        true
    }

    pub const fn slot_info(&self, slot: usize) -> Option<DispIrqCallback> {
        if slot < MAX_DISP_IRQ_CALLBACKS && self.slots[slot].active {
            Some(self.slots[slot])
        } else {
            None
        }
    }

    pub fn has_active(&self, kind: DispIrqEventKind, gpu_id: u32, head_or_dpy_mask: u32) -> bool {
        let mut i = 0;
        while i < MAX_DISP_IRQ_CALLBACKS {
            let s = self.slots[i];
            if s.active
                && s.kind == kind as u32
                && s.gpu_id == gpu_id
                && s.head_or_dpy_mask == head_or_dpy_mask
            {
                return true;
            }
            i += 1;
        }
        false
    }

    pub fn record_hotplug(&mut self, hotplug_mask: u32, unplug_mask: u32) {
        self.hotplug_pending_mask |= hotplug_mask;
        self.unplug_pending_mask |= unplug_mask;
    }

    pub fn take_hotplug_state(&mut self) -> (u32, u32) {
        let out = (self.hotplug_pending_mask, self.unplug_pending_mask);
        self.hotplug_pending_mask = 0;
        self.unplug_pending_mask = 0;
        out
    }

    pub fn increment_vblank(&mut self, head: u32) -> Result<u32, u32> {
        if head >= 8 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        self.vblank_counters[head as usize] = self.vblank_counters[head as usize].wrapping_add(1);
        Ok(self.vblank_counters[head as usize])
    }

    pub const fn vblank_counter(&self, head: u32) -> Result<u32, u32> {
        if head >= 8 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        Ok(self.vblank_counters[head as usize])
    }

    pub fn set_gpu_suspended(&mut self, gpu_index: u32, suspended: bool) {
        if gpu_index < 32 {
            if suspended {
                self.suspended_gpu_mask |= 1u32 << gpu_index;
            } else {
                self.suspended_gpu_mask &= !(1u32 << gpu_index);
            }
        }
    }

    pub const fn is_gpu_suspended(&self, gpu_index: u32) -> bool {
        gpu_index < 32 && ((self.suspended_gpu_mask >> gpu_index) & 1) != 0
    }

    /// Collects matching callbacks for `(kind, gpu_id, head_or_dpy)` into `out` (returns count).
    pub fn collect_matching(
        &self,
        kind: DispIrqEventKind,
        gpu_id: u32,
        head_or_dpy: u32,
        out: &mut [DispIrqCallback],
    ) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_DISP_IRQ_CALLBACKS && n < out.len() {
            let s = self.slots[i];
            if s.active && s.kind == kind as u32 && s.gpu_id == gpu_id {
                let matched = match kind {
                    DispIrqEventKind::Hotplug => (s.head_or_dpy_mask & head_or_dpy) != 0,
                    DispIrqEventKind::Vblank | DispIrqEventKind::RgLine => {
                        s.head_or_dpy_mask == head_or_dpy
                    }
                };
                if matched {
                    out[n] = s;
                    n += 1;
                }
            }
            i += 1;
        }
        n
    }
}

impl Default for DispIrqRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Exact `nvidia-drm` UAPI DMA-BUF / PRIME / GEM metadata structures matching
/// `/usr/src/nvidia-srv-580.178.04/nvidia-drm/nvidia-drm-ioctl.h`.
pub mod drm_gem {
    pub const DRM_NVIDIA_GEM_IMPORT_NVKMS_MEMORY: u32 = 0x01;
    pub const DRM_NVIDIA_GEM_IMPORT_USERSPACE_MEMORY: u32 = 0x02;
    pub const DRM_NVIDIA_GET_DEV_INFO: u32 = 0x03;
    pub const DRM_NVIDIA_FENCE_SUPPORTED: u32 = 0x04;
    pub const DRM_NVIDIA_PRIME_FENCE_CONTEXT_CREATE: u32 = 0x05;
    pub const DRM_NVIDIA_GEM_PRIME_FENCE_ATTACH: u32 = 0x06;
    pub const DRM_NVIDIA_GEM_EXPORT_NVKMS_MEMORY: u32 = 0x09;
    pub const DRM_NVIDIA_GEM_MAP_OFFSET: u32 = 0x0a;
    pub const DRM_NVIDIA_GEM_ALLOC_NVKMS_MEMORY: u32 = 0x0b;
    pub const DRM_NVIDIA_GEM_EXPORT_DMABUF_MEMORY: u32 = 0x0d;
    pub const DRM_NVIDIA_GEM_IDENTIFY_OBJECT: u32 = 0x0e;
    pub const DRM_NVIDIA_DMABUF_SUPPORTED: u32 = 0x0f;

    pub const NV_GEM_ALLOC_NO_SCANOUT: u32 = 1 << 0;

    #[repr(u32)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DrmNvidiaGemObjectType {
        Nvkms = 0,
        DmaBuf = 1,
        UserMemory = 2,
        Unknown = 0x7fff_ffff,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGemImportNvkmsMemoryParams {
        pub mem_size: u64,
        pub nvkms_params_ptr: u64,
        pub nvkms_params_size: u64,
        pub handle: u32,
        pub pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGemExportNvkmsMemoryParams {
        pub handle: u32,
        pub pad: u32,
        pub nvkms_params_ptr: u64,
        pub nvkms_params_size: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGemAllocNvkmsMemoryParams {
        pub handle: u32,
        pub block_linear: u8,
        pub compressible: u8,
        pub pad0: u16,
        pub memory_size: u64,
        pub flags: u32,
        pub pad1: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGemExportDmabufMemoryParams {
        pub handle: u32,
        pub pad: u32,
        pub nvkms_params_ptr: u64,
        pub nvkms_params_size: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGemIdentifyObjectParams {
        pub handle: u32,
        pub object_type: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaGetDevInfoParams {
        pub gpu_id: u32,
        pub mig_device: u32,
        pub primary_index: u32,
        pub supports_alloc: u32,
        pub generic_page_kind: u32,
        pub page_kind_generation: u32,
        pub sector_layout: u32,
        pub supports_sync_fd: u32,
        pub supports_semsurf: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DrmNvidiaPrimeFenceContextCreateParams {
        pub handle: u32,
        pub index: u32,
        pub size: u64,
        pub import_mem_nvkms_params_ptr: u64,
        pub import_mem_nvkms_params_size: u64,
        pub event_nvkms_params_ptr: u64,
        pub event_nvkms_params_size: u64,
    }

    /// DMA-BUF / PRIME export metadata attached to a `nvidia-drm` GEM object.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct NvDmaBufExportMetadata {
        pub gpu_id: u32,
        pub gem_handle: u32,
        pub rm_memory_handle: u32,
        pub object_type: u32,
        pub phys_addr: u64,
        pub size_bytes: u64,
        pub pitch_bytes: u32,
        pub page_kind: u32,
        pub block_linear: u8,
        pub compressible: u8,
        pub scanout_capable: u8,
        pub read_only: u8,
    }
}

// ============================================================================
// Advanced Display Subsystems (REA from nv-kernel.o_binary 580.178.04)
// 1. DP-MST (_nv025343rm, _nv025339rm, _nv057193rm)
// 2. VRR / G-Sync (_nv025573rm, _nv025557rm, _nv025559rm, _nv035189rm)
// 3. HDR10 Static Metadata & CTA-861.3 InfoFrame 0x87 (_nv025538rm, _nv025553rm)
// 4. Multi-Head SLI / Mosaic Framelock — Quadro gate UNLOCKED (_nv031431rm,
//    _nv022998rm, _nv022997rm, NV30F1)
// ============================================================================

/// `NV0073_CTRL_DP_CONFIG_STREAM_PARAMS` (`0x00731362`, 84 bytes, `_nv025343rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073DpConfigStreamParams {
    pub sub_device_instance: u32,
    pub head: u32,
    pub sor_index: u32,
    pub dp_link: u32,
    pub b_enable_override: u8,
    pub b_mst: u8,
    pub pad0: u16,
    pub single_head_multistream_mode: u32,
    pub h_blank_sym: u32,
    pub v_blank_sym: u32,
    pub color_format: u32,
    pub b_enable_two_head_one_or: u8,
    pub pad1: [u8; 3],
    pub slot_start: u32,
    pub slot_end: u32,
    pub pbn: u32,
    pub timeslice: u32,
    pub send_act_reserved: u32,
    pub single_head_multistream_id: u32,
    pub send_act: u8,
    pub pad2: [u8; 3],
    pub b_enable_audio_over_right_panel: u8,
    pub pad3: [u8; 3],
    pub tu_size: u32,
    pub water_mark: u32,
    pub b_enhanced_framing: u8,
    pub pad4: [u8; 3],
}

impl Nv0073DpConfigStreamParams {
    /// Validates DP stream configuration parameters matching `_nv025343rm` bit-for-bit.
    pub const fn validate(&self, two_head_one_or_supported: bool) -> Result<(), u32> {
        if self.single_head_multistream_id > 1 || self.dp_link > 1 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if self.b_enable_two_head_one_or != 0 {
            if !two_head_one_or_supported {
                return Err(NV_ERR_INVALID_ARGUMENT);
            }
            if (self.head & !2) == 1 {
                return Err(NV_ERR_INVALID_ARGUMENT);
            }
            if self.single_head_multistream_mode != 0 {
                return Err(NV_ERR_INVALID_ARGUMENT);
            }
        }
        Ok(())
    }
}

/// `NV0073_CTRL_DP_SINGLE_HEAD_MULTI_STREAM_PARAMS` (`0x0073136c`, 28 bytes, `_nv025339rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073DpSingleHeadMultiStreamParams {
    pub sub_device_instance: u32,
    pub display_id: u32,
    pub mode: u32,
    pub vbios_master_disp_id: u32,
    pub stream_idx: u32,
    pub flags: u32,
    pub reserved: u32,
}

/// Computes VESA DP 1.4 MST Payload Bandwidth Number (PBN, in 54/64 MB/s units with 1.006x
/// overhead margin) and required MTP time slots (`1..=63`) for `(pclk_khz, bpp, link_rate_mbps, lanes)`.
pub const fn dp_mst_pbn_and_slots(
    pclk_khz: u32,
    bpp: u32,
    link_rate_mbps: u32,
    lane_count: u32,
) -> Result<(u32, u32), u32> {
    if pclk_khz == 0 || bpp == 0 || link_rate_mbps == 0 || lane_count == 0 || lane_count > 4 {
        return Err(NV_ERR_INVALID_ARGUMENT);
    }
    // Stream bandwidth in kB/s = pclk_khz * bpp / 8.
    // PBN = ceil((bw_kBps * 64 * 1006) / (54 * 1000 * 1000)).
    let num = (pclk_khz as u64) * (bpp as u64) * 8 * 1006;
    let den = 54_000_000u64;
    let pbn = num.div_ceil(den);
    // Total link PBN capacity: link_rate_mbps * lane_count * (8/10 for 8b/10b) * (64/54).
    // In 54/64 MB/s units: (link_rate_mbps * lane_count * 8 * 64) / (10 * 54)
    let link_pbn = ((link_rate_mbps as u64) * (lane_count as u64) * 512) / 540;
    if link_pbn == 0 || pbn > link_pbn {
        return Err(NV_ERR_INVALID_ARGUMENT);
    }
    let slots = (pbn * 63).div_ceil(link_pbn);
    let slots = if slots == 0 { 1 } else { slots };
    if slots > 63 {
        return Err(NV_ERR_INVALID_ARGUMENT);
    }
    Ok((pbn as u32, slots as u32))
}

/// Exact bit-for-bit port of `_nv057193rm` (`NV_PDISP_SF_DP_STREAM_CTL_*` & `SF_DP_LINKCTL` RMW).
/// Returns `([addr_alloc, addr_slots, addr_ts, addr_linkctl], [val_alloc, val_slots, val_ts, val_linkctl])`.
#[allow(clippy::too_many_arguments)]
pub const fn sf_dp_stream_ctl_rmw(
    sor_index: u32,
    stream_idx: u8,
    cur_alloc: u32,
    cur_slots: u32,
    cur_ts: u32,
    cur_linkctl: u32,
    slot_start: u32,
    slot_count: u32,
    timeslice: u32,
    tu_size: u32,
    watermark: u32,
    send_act: bool,
) -> ([u32; 4], [u32; 4]) {
    let base = sor_index.wrapping_mul(regs::NV_PDISP_SF_STRIDE);
    let shift = (stream_idx.wrapping_mul(8)) & 0x18;
    let field_mask = 0xffu32;
    let clear_mask = !(field_mask << shift);

    let next_alloc = (cur_alloc & clear_mask) | ((slot_start & field_mask) << shift);
    let next_slots = (cur_slots & clear_mask) | ((slot_count & field_mask) << shift);
    let next_ts = (cur_ts & clear_mask) | ((timeslice & field_mask) << shift);

    let tu_bits = (tu_size & 0xf) << 8;
    let wm_bits = (watermark & 0x1f) << 12;
    let next_linkctl = if send_act {
        tu_bits | wm_bits | (cur_linkctl & 0xfffe_00ff) | 0x0040_0000
    } else {
        tu_bits | wm_bits | (cur_linkctl & 0xffbe_00ff)
    };

    (
        [
            base + regs::NV_PDISP_SF_DP_STREAM_CTL_ALLOC_BASE,
            base + regs::NV_PDISP_SF_DP_STREAM_CTL_SLOTS_BASE,
            base + regs::NV_PDISP_SF_DP_STREAM_CTL_TS_BASE,
            base + regs::NV_PDISP_SF_DP_LINKCTL_BASE,
        ],
        [next_alloc, next_slots, next_ts, next_linkctl],
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DpMstStreamEntry {
    pub active: bool,
    pub is_mst: bool,
    pub head: u8,
    pub sor_index: u8,
    pub stream_idx: u8,
    pub shms_mode: u8,
    pub slot_start: u8,
    pub slot_end: u8,
    pub pbn: u32,
    pub timeslice: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DpMstTopologyState {
    pub streams: [DpMstStreamEntry; 8],
    pub allocated_slot_mask: u64,
}

impl DpMstTopologyState {
    pub const fn new() -> Self {
        Self {
            streams: [DpMstStreamEntry {
                active: false,
                is_mst: false,
                head: 0,
                sor_index: 0,
                stream_idx: 0,
                shms_mode: 0,
                slot_start: 0,
                slot_end: 0,
                pbn: 0,
                timeslice: 0,
            }; 8],
            allocated_slot_mask: 0,
        }
    }

    pub fn configure_stream(&mut self, p: &Nv0073DpConfigStreamParams) -> Result<(), u32> {
        p.validate(true)?;
        if p.head >= 4 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let idx = ((p.head as usize) << 1) | (p.single_head_multistream_id as usize & 1);
        let mut old_bits = 0u64;
        if self.streams[idx].active && self.streams[idx].is_mst {
            let mut old = self.streams[idx].slot_start;
            while old <= self.streams[idx].slot_end {
                old_bits |= 1u64 << old;
                old += 1;
            }
        }
        let base_mask = self.allocated_slot_mask & !old_bits;
        if p.b_mst != 0 {
            if p.slot_start == 0 || p.slot_end < p.slot_start || p.slot_end > 63 {
                return Err(NV_ERR_INVALID_ARGUMENT);
            }
            let mut slot_bits = 0u64;
            let mut s = p.slot_start;
            while s <= p.slot_end {
                slot_bits |= 1u64 << s;
                s += 1;
            }
            if (base_mask & slot_bits) != 0 {
                return Err(NV_ERR_INVALID_STATE);
            }
            self.allocated_slot_mask = base_mask | slot_bits;
        } else {
            self.allocated_slot_mask = base_mask;
        }
        self.streams[idx] = DpMstStreamEntry {
            active: true,
            is_mst: p.b_mst != 0,
            head: p.head as u8,
            sor_index: p.sor_index as u8,
            stream_idx: p.single_head_multistream_id as u8,
            shms_mode: p.single_head_multistream_mode as u8,
            slot_start: p.slot_start as u8,
            slot_end: p.slot_end as u8,
            pbn: p.pbn,
            timeslice: p.timeslice,
        };
        Ok(())
    }
}

/// `NV0073_CTRL_SPECIFIC_SET_VRR_PARAMS` (`0x00731703`, 44 bytes, `_nv025573rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073VrrTimingParams {
    pub sub_device_instance: u32,
    pub head: u32,
    pub pclk_khz: u32,
    pub h_total: u16,
    pub h_active: u16,
    pub v_active: u16,
    pub h_sync_start: u16,
    pub h_sync_end: u16,
    pub v_sync_start: u16,
    pub v_total_max: u16,
    pub v_sync_end: u16,
    pub v_total_min: u16,
    pub flags: u16,
    pub min_refresh_milli_hz: u32,
    pub max_refresh_milli_hz: u32,
    pub vrr_mode: u32,
}

impl Nv0073VrrTimingParams {
    /// Exact VRR maximum frame extension duration (in 10ns units) from `_nv025573rm`:
    /// `(((h_total as u64) * 100_000) / (pclk_khz as u64)) * ((v_total_max as u64) - (v_total_min as u64))`.
    pub const fn compute_vrr_ext_ns10(&self) -> Result<u64, u32> {
        if self.pclk_khz == 0 || self.head > 7 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let line_ns10 = ((self.h_total as u64) * 100_000) / (self.pclk_khz as u64);
        let delta_v = (self.v_total_max as u64).wrapping_sub(self.v_total_min as u64);
        Ok(line_ns10.wrapping_mul(delta_v))
    }
}

/// `NV0073_CTRL_SYSTEM_ENABLE_VRR_HEAD_PARAMS` (`0x00731704`, 20 bytes, `_nv025557rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073VrrHeadEnableParams {
    pub sub_device_instance: u32,
    pub head: u32,
    pub b_enable_vrr: u8,
    pub b_oneshot_mode: u8,
    pub b_stall_lock: u8,
    pub vrr_flip_mode: u8,
    pub stall_lock_pin: u8,
    pub b_low_latency: u8,
    pub b_force_release: u8,
    pub b_allow_tearing: u8,
    pub b_crash_sync: u8,
    pub pad: [u8; 3],
}

impl Nv0073VrrHeadEnableParams {
    /// Packs the VRR head-enable / stall-lock control word matching `_nv025557rm` bit-for-bit.
    pub const fn pack_vrr_head_enable_flags(&self) -> u32 {
        let base = (self.head & 7)
            | ((self.b_enable_vrr as u32 & 1) << 3)
            | ((self.b_oneshot_mode as u32 & 1) << 4)
            | ((self.b_stall_lock as u32 & 1) << 5)
            | ((self.vrr_flip_mode as u32 & 3) << 6)
            | ((self.stall_lock_pin as u32 & 0x7f) << 8);
        let mut out = if self.b_low_latency != 0 {
            base | 0x18000
        } else {
            base | 0x08000
        };
        if self.b_force_release != 0 {
            out |= 0x40000;
        }
        if self.b_allow_tearing != 0 {
            out |= 0x20000;
        }
        if self.b_crash_sync != 0 {
            out |= 0x80000;
        }
        out
    }
}

/// Computes effective VRR raster vertical total from RG registers (`0x616364`, `0x616360`,
/// `0x6163c8`) matching `_nv035189rm` bit-for-bit.
pub const fn rg_effective_vtotal(
    base_vtotal: u32,
    reg_616364_fp: u32,
    reg_616360_bp: u32,
    reg_6163c8_mult: u32,
) -> u32 {
    let mut ext_fp = if (reg_616364_fp & 0x4000) != 0 {
        (reg_616364_fp >> 16) & 0x3fff
    } else {
        0
    };
    let mut ext_bp = if (reg_616360_bp & 0x4000) != 0 {
        (reg_616360_bp >> 16) & 0x3fff
    } else {
        0
    };
    if ((reg_6163c8_mult >> 4) & 0xf) == 1 {
        ext_fp <<= 1;
    }
    if (reg_6163c8_mult & 0xf) == 1 {
        ext_bp <<= 1;
    }
    ext_bp.wrapping_add(ext_fp).wrapping_add(base_vtotal)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VrrHeadState {
    pub enabled: bool,
    pub stall_locked: bool,
    pub control_flags: u32,
    pub vrr_ext_ns10: u64,
    pub v_total_min: u16,
    pub v_total_max: u16,
    pub min_refresh_milli_hz: u32,
    pub max_refresh_milli_hz: u32,
}

/// CTA-861.3 Dynamic Range and Mastering (HDR10) InfoFrame constants.
pub const CTA861_DRM_INFOFRAME_TYPE: u8 = 0x87;
pub const CTA861_DRM_INFOFRAME_VERSION: u8 = 0x01;
pub const CTA861_DRM_INFOFRAME_PAYLOAD_LEN: u8 = 26;
pub const CTA861_DRM_INFOFRAME_PACKET_LEN: usize = 30;
pub const NV0073_MAX_OD_PACKET_BYTES: u32 = 0x24; // 36 bytes (_nv025553rm)

/// `NV0073_CTRL_SPECIFIC_SET_HDMI_ENABLE_PARAMS` (`0x00730273`, 12 bytes, `_nv025538rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv0073SpecificSetHdmiEnableParams {
    pub sub_device_instance: u32,
    pub display_id: u32,
    pub enable: u8,
    pub pad: [u8; 3],
}

/// `NV0073_CTRL_SPECIFIC_SET_OD_PACKET_PARAMS` (`0x00730288`, 60 bytes, `_nv025553rm`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nv0073SpecificSetOdPacketParams {
    pub sub_device_instance: u32,
    pub display_id: u32,
    pub transmit_control: u32,
    pub packet_size: u32,
    pub head: u32,
    pub b_use_head: u8,
    pub a_packet: [u8; 36],
    pub pad: [u8; 3],
}

impl Default for Nv0073SpecificSetOdPacketParams {
    fn default() -> Self {
        Self {
            sub_device_instance: 0,
            display_id: 0,
            transmit_control: 0,
            packet_size: 0,
            head: 0,
            b_use_head: 0,
            a_packet: [0; 36],
            pad: [0; 3],
        }
    }
}

impl Nv0073SpecificSetOdPacketParams {
    /// Validates OD InfoFrame packet arguments matching `_nv025553rm` bit-for-bit.
    pub const fn validate(&self, num_heads: u32) -> Result<(), u32> {
        if self.display_id == 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if (self.transmit_control as i32) < 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if self.packet_size > NV0073_MAX_OD_PACKET_BYTES {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if self.b_use_head != 0 && self.head >= num_heads {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        Ok(())
    }
}

/// HDR10 static mastering metadata packed into a 30-byte CTA-861.3 DRM (`0x87`) InfoFrame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hdr10StaticMetadata {
    /// `0` = Traditional Gamma SDR, `2` = SMPTE ST 2084 (PQ / HDR10), `3` = HLG.
    pub eotf: u8,
    /// `0` = Static Metadata Type 1.
    pub metadata_desc_id: u8,
    pub display_primaries_x: [u16; 3],
    pub display_primaries_y: [u16; 3],
    pub white_point_x: u16,
    pub white_point_y: u16,
    pub max_display_mastering_luminance: u16,
    pub min_display_mastering_luminance: u16,
    pub max_cll: u16,
    pub max_fall: u16,
}

impl Hdr10StaticMetadata {
    /// Packs CTA-861.3 DRM InfoFrame (`HB0=0x87, HB1=0x01, HB2=26, PB0=checksum, PB1..PB26`).
    pub const fn pack_cta861_drm_infoframe(&self) -> [u8; CTA861_DRM_INFOFRAME_PACKET_LEN] {
        let mut p = [0u8; CTA861_DRM_INFOFRAME_PACKET_LEN];
        p[0] = CTA861_DRM_INFOFRAME_TYPE;
        p[1] = CTA861_DRM_INFOFRAME_VERSION;
        p[2] = CTA861_DRM_INFOFRAME_PAYLOAD_LEN;
        p[4] = self.eotf & 0x07;
        p[5] = self.metadata_desc_id & 0x07;
        p[6] = self.display_primaries_x[0] as u8;
        p[7] = (self.display_primaries_x[0] >> 8) as u8;
        p[8] = self.display_primaries_y[0] as u8;
        p[9] = (self.display_primaries_y[0] >> 8) as u8;
        p[10] = self.display_primaries_x[1] as u8;
        p[11] = (self.display_primaries_x[1] >> 8) as u8;
        p[12] = self.display_primaries_y[1] as u8;
        p[13] = (self.display_primaries_y[1] >> 8) as u8;
        p[14] = self.display_primaries_x[2] as u8;
        p[15] = (self.display_primaries_x[2] >> 8) as u8;
        p[16] = self.display_primaries_y[2] as u8;
        p[17] = (self.display_primaries_y[2] >> 8) as u8;
        p[18] = self.white_point_x as u8;
        p[19] = (self.white_point_x >> 8) as u8;
        p[20] = self.white_point_y as u8;
        p[21] = (self.white_point_y >> 8) as u8;
        p[22] = self.max_display_mastering_luminance as u8;
        p[23] = (self.max_display_mastering_luminance >> 8) as u8;
        p[24] = self.min_display_mastering_luminance as u8;
        p[25] = (self.min_display_mastering_luminance >> 8) as u8;
        p[26] = self.max_cll as u8;
        p[27] = (self.max_cll >> 8) as u8;
        p[28] = self.max_fall as u8;
        p[29] = (self.max_fall >> 8) as u8;
        let mut sum = 0u8;
        let mut i = 0;
        while i < CTA861_DRM_INFOFRAME_PACKET_LEN {
            if i != 3 {
                sum = sum.wrapping_add(p[i]);
            }
            i += 1;
        }
        p[3] = 0u8.wrapping_sub(sum);
        p
    }

    /// Validates a CTA-861.3 DRM (`0x87`) InfoFrame packet header and checksum.
    pub const fn validate_cta861_drm_infoframe(pkt: &[u8]) -> Result<(), u32> {
        if pkt.len() < CTA861_DRM_INFOFRAME_PACKET_LEN {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        if pkt[0] != CTA861_DRM_INFOFRAME_TYPE
            || pkt[1] != CTA861_DRM_INFOFRAME_VERSION
            || pkt[2] != CTA861_DRM_INFOFRAME_PAYLOAD_LEN
        {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let mut sum = 0u8;
        let mut i = 0;
        while i < CTA861_DRM_INFOFRAME_PACKET_LEN {
            sum = sum.wrapping_add(pkt[i]);
            i += 1;
        }
        if sum != 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        Ok(())
    }
}

/// Multi-Head SLI / Mosaic Framelock link verification matching `_nv022997rm`, with NVIDIA's
/// artificial Quadro-only brand gate (`bIsQuadro` in `_nv031431rm` / `_nv022998rm`) UNLOCKED!
///
/// `read_phase_matches` is `[a_to_b_high, a_to_b_low, b_to_a_high, b_to_a_low]`.
pub const fn sli_framelock_pin_toggle_unlocked(
    pin_mask_a: u32,
    pin_mask_b: u32,
    _is_quadro_a: bool,
    _is_quadro_b: bool,
    read_phase_matches: [bool; 4],
) -> u32 {
    // Exact parameter validation from `_nv022997rm`: both masks must be non-zero powers of two.
    if pin_mask_a == 0
        || pin_mask_b == 0
        || ((pin_mask_a - 1) & pin_mask_a) != 0
        || ((pin_mask_b - 1) & pin_mask_b) != 0
    {
        return NV_ERR_INVALID_ARGUMENT;
    }
    // Quadro-only gate from `_nv022998rm` (`pGpu+0x541b` -> `0x56`) is intentionally UNLOCKED:
    // GeForce, Tesla, and Quadro GPUs all execute the 4-phase bidirectional pin toggle check.
    if read_phase_matches[0]
        && read_phase_matches[1]
        && read_phase_matches[2]
        && read_phase_matches[3]
    {
        NV_OK
    } else {
        NV_ERR_INVALID_OPERATION
    }
}

/// Unlocked Framelock / SLI link status query (stock `_nv031431rm` zeros status when `bIsQuadro == 0`;
/// our clean-room driver always returns the true hardware link status regardless of SKU branding).
pub const fn sli_framelock_status_unlocked(
    gpu_present: bool,
    raw_link_flags: u8,
) -> Result<u32, u32> {
    if !gpu_present {
        Err(NV_ERR_INVALID_ARGUMENT)
    } else {
        Ok(raw_link_flags as u32)
    }
}

/// Multi-Head SLI / Mosaic Framelock sync-group state machine (`NV30F1` + `_nv022997rm`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FramelockSyncGroup {
    pub master_gpu_id: u32,
    pub master_head: u8,
    pub slave_gpu_mask: u32,
    pub slave_head_mask: u32,
    pub locked: bool,
    pub house_sync_enabled: bool,
    pub timing_refresh_milli_hz: u32,
}

impl FramelockSyncGroup {
    pub const fn new() -> Self {
        Self {
            master_gpu_id: 0,
            master_head: 0,
            slave_gpu_mask: 0,
            slave_head_mask: 0,
            locked: false,
            house_sync_enabled: false,
            timing_refresh_milli_hz: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn arm_and_lock(
        &mut self,
        master_gpu_id: u32,
        master_head: u8,
        slave_gpu_mask: u32,
        slave_head_mask: u32,
        refresh_milli_hz: u32,
        pin_mask_a: u32,
        pin_mask_b: u32,
    ) -> u32 {
        let rc = sli_framelock_pin_toggle_unlocked(
            pin_mask_a,
            pin_mask_b,
            false,
            false,
            [true, true, true, true],
        );
        if rc != NV_OK {
            self.locked = false;
            return rc;
        }
        self.master_gpu_id = master_gpu_id;
        self.master_head = master_head;
        self.slave_gpu_mask = slave_gpu_mask;
        self.slave_head_mask = slave_head_mask;
        self.timing_refresh_milli_hz = refresh_milli_hz;
        self.locked = true;
        NV_OK
    }
}

// ============================================================================
// Live Display Engine & KMS Channel State Machine (for modeset_ffi + E2E)
// ============================================================================

pub const MAX_DISP_CHANNEL_SLOTS: usize = 16;
pub const MAX_DISP_DMABUF_SLOTS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispChannelSlot {
    pub active: bool,
    pub h_object: u32,
    pub rm_class: u32,
    pub channel_num: u32,
    pub user_area_offset: u32,
    pub user_area_size: u32,
    pub put_offset: u32,
    pub get_offset: u32,
    pub active_surface_handle: u32,
    pub commit_count: u32,
    pub page_flip_count: u32,
}

/// Compact zero-allocation display engine & KMS channel state machine.
#[derive(Clone, Copy, Debug)]
pub struct DisplayEngineState {
    pub family: ArchFamily,
    pub num_heads: u32,
    pub active_head_mask: u32,
    pub window_mask: u32,
    pub connected_display_mask: u32,
    pub edid_len: u16,
    pub edid_data: [u8; 256],
    pub channels: [DispChannelSlot; MAX_DISP_CHANNEL_SLOTS],
    pub sor_seq_ctl: [u32; 4],
    pub head_ctrl: [u32; 4],
    pub raster_active: [u32; 4],
    pub dp_mst: DpMstTopologyState,
    pub vrr: [VrrHeadState; 4],
    pub hdmi_enabled_mask: u32,
    pub hdr10_active_mask: u32,
    pub last_infoframe_len: u8,
    pub last_infoframe: [u8; 36],
    pub framelock: FramelockSyncGroup,
    pub dmabufs: [drm_gem::NvDmaBufExportMetadata; MAX_DISP_DMABUF_SLOTS],
    pub dmabuf_active: [bool; MAX_DISP_DMABUF_SLOTS],
}

impl DisplayEngineState {
    pub const fn new_headless() -> Self {
        Self {
            family: ArchFamily::Volta,
            num_heads: 0,
            active_head_mask: 0,
            window_mask: 0,
            connected_display_mask: 0,
            edid_len: 0,
            edid_data: [0; 256],
            channels: [DispChannelSlot {
                active: false,
                h_object: 0,
                rm_class: 0,
                channel_num: 0,
                user_area_offset: 0,
                user_area_size: 0,
                put_offset: 0,
                get_offset: 0,
                active_surface_handle: 0,
                commit_count: 0,
                page_flip_count: 0,
            }; MAX_DISP_CHANNEL_SLOTS],
            sor_seq_ctl: [0; 4],
            head_ctrl: [0; 4],
            raster_active: [0; 4],
            dp_mst: DpMstTopologyState::new(),
            vrr: [VrrHeadState {
                enabled: false,
                stall_locked: false,
                control_flags: 0,
                vrr_ext_ns10: 0,
                v_total_min: 0,
                v_total_max: 0,
                min_refresh_milli_hz: 0,
                max_refresh_milli_hz: 0,
            }; 4],
            hdmi_enabled_mask: 0,
            hdr10_active_mask: 0,
            last_infoframe_len: 0,
            last_infoframe: [0; 36],
            framelock: FramelockSyncGroup::new(),
            dmabufs: [drm_gem::NvDmaBufExportMetadata {
                gpu_id: 0,
                gem_handle: 0,
                rm_memory_handle: 0,
                object_type: 0,
                phys_addr: 0,
                size_bytes: 0,
                pitch_bytes: 0,
                page_kind: 0,
                block_linear: 0,
                compressible: 0,
                scanout_capable: 0,
                read_only: 0,
            }; MAX_DISP_DMABUF_SLOTS],
            dmabuf_active: [false; MAX_DISP_DMABUF_SLOTS],
        }
    }

    /// Configures a display-enabled synthetic or live SKU with `num_heads`, `window_mask`,
    /// `connected_display_mask`, and optional EDID payload.
    pub fn configure_display(
        &mut self,
        family: ArchFamily,
        num_heads: u32,
        window_mask: u32,
        connected_display_mask: u32,
        edid: &[u8],
    ) {
        self.family = family;
        self.num_heads = num_heads.min(4);
        self.active_head_mask = if self.num_heads == 0 {
            0
        } else {
            (1u32 << self.num_heads) - 1
        };
        self.window_mask = window_mask;
        self.connected_display_mask = connected_display_mask;
        let n = edid.len().min(self.edid_data.len());
        let mut i = 0;
        while i < n {
            self.edid_data[i] = core::hint::black_box(edid[i]);
            i += 1;
        }
        self.edid_len = n as u16;
    }

    /// Allocates a Display RM object (`DispCommon`, `DispSfUser`, `OBJDISP`, or any
    /// Core/Window/WindowImm/Cursor/Overlay channel), computing exact channel numbers and
    /// user-area BAR0 offsets.
    pub fn alloc_object(
        &mut self,
        h_object: u32,
        rm_class: u32,
        instance: u32,
        initial_put: u32,
    ) -> Result<DispChannelSlot, u32> {
        if h_object == 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let mut free_idx = MAX_DISP_CHANNEL_SLOTS;
        let mut i = 0;
        while i < MAX_DISP_CHANNEL_SLOTS {
            if self.channels[i].active && self.channels[i].h_object == h_object {
                return Err(NV_ERR_INVALID_STATE);
            }
            if !self.channels[i].active && free_idx == MAX_DISP_CHANNEL_SLOTS {
                free_idx = i;
            }
            i += 1;
        }
        if free_idx == MAX_DISP_CHANNEL_SLOTS {
            return Err(NV_ERR_GENERIC);
        }

        let (ch_num, area) = if let Ok(cls) = DispChannelClass::from_rm_class(rm_class) {
            let is_nvdisp = !matches!(
                self.family,
                ArchFamily::Maxwell1 | ArchFamily::Maxwell2 | ArchFamily::Pascal
            );
            if is_nvdisp {
                let hmask = if self.active_head_mask != 0 {
                    self.active_head_mask
                } else {
                    0xf
                };
                let wmask = if self.window_mask != 0 {
                    self.window_mask
                } else {
                    0xff
                };
                let n = nvdisp_v0300_channel_num(cls, instance, hmask, wmask)?;
                (n, nvdisp_user_area(cls, n))
            } else {
                let n = match self.family {
                    ArchFamily::Maxwell1 => evo_v0201_channel_num(cls, instance)?,
                    _ => evo_v0205_channel_num(cls, instance)?,
                };
                (n, evo_user_area(n))
            }
        } else if matches!(
            rm_class,
            0x9471 | 0x9571 | 0xc371 | 0xc671 | 0xc771 | 0xc971 | 0xca71 | 0xcb71
        ) {
            (0, disp_sf_user_area(self.family))
        } else {
            (0, DispUserArea { offset: 0, size: 0 })
        };

        let slot = DispChannelSlot {
            active: true,
            h_object,
            rm_class,
            channel_num: ch_num,
            user_area_offset: area.offset,
            user_area_size: area.size,
            put_offset: initial_put,
            get_offset: initial_put,
            active_surface_handle: 0,
            commit_count: 0,
            page_flip_count: 0,
        };
        self.channels[free_idx] = slot;
        Ok(slot)
    }

    /// Commits a pushbuffer update (and optional atomic page-flip surface handle) on an
    /// allocated display channel.
    pub fn commit_channel(
        &mut self,
        h_object: u32,
        new_put_offset: u32,
        surface_handle: u32,
    ) -> Result<DispChannelSlot, u32> {
        let mut i = 0;
        while i < MAX_DISP_CHANNEL_SLOTS {
            if self.channels[i].active && self.channels[i].h_object == h_object {
                self.channels[i].put_offset = new_put_offset;
                self.channels[i].get_offset = new_put_offset;
                self.channels[i].commit_count = self.channels[i].commit_count.wrapping_add(1);
                if surface_handle != 0 {
                    self.channels[i].active_surface_handle = surface_handle;
                    self.channels[i].page_flip_count =
                        self.channels[i].page_flip_count.wrapping_add(1);
                }
                return Ok(self.channels[i]);
            }
            i += 1;
        }
        Err(NV_ERR_INVALID_ARGUMENT)
    }

    /// Frees an allocated display RM object slot.
    pub fn free_object(&mut self, h_object: u32) -> bool {
        let mut i = 0;
        while i < MAX_DISP_CHANNEL_SLOTS {
            if self.channels[i].active && self.channels[i].h_object == h_object {
                self.channels[i].active = false;
                self.channels[i].h_object = 0;
                return true;
            }
            i += 1;
        }
        false
    }

    /// Programs modeset head raster active `(width, height)`, SOR sequence control, and head control.
    pub fn modeset_head(
        &mut self,
        head: u32,
        sor: u32,
        protocol: u32,
        width: u16,
        height: u16,
    ) -> Result<(), u32> {
        if head >= 4 || sor >= 4 || width == 0 || height == 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let h = head as usize;
        let s = sor as usize;
        self.raster_active[h] = ((height as u32) << 16) | (width as u32);
        self.sor_seq_ctl[s] = sor_seq_ctl_rmw(self.sor_seq_ctl[s], protocol, 1 << head);
        let (_, next_hc) = head_ctrl_rmw(self.head_ctrl[h], 0);
        self.head_ctrl[h] = next_hc;
        self.active_head_mask |= 1u32 << head;
        if head >= self.num_heads {
            self.num_heads = head + 1;
        }
        Ok(())
    }

    /// Exports a DMA-BUF / PRIME GEM object metadata entry.
    pub fn export_dmabuf(&mut self, meta: drm_gem::NvDmaBufExportMetadata) -> Result<usize, u32> {
        if meta.gem_handle == 0 || meta.size_bytes == 0 {
            return Err(NV_ERR_INVALID_ARGUMENT);
        }
        let mut free_idx = MAX_DISP_DMABUF_SLOTS;
        let mut i = 0;
        while i < MAX_DISP_DMABUF_SLOTS {
            if self.dmabuf_active[i] && self.dmabufs[i].gem_handle == meta.gem_handle {
                return Err(NV_ERR_INVALID_STATE);
            }
            if !self.dmabuf_active[i] && free_idx == MAX_DISP_DMABUF_SLOTS {
                free_idx = i;
            }
            i += 1;
        }
        if free_idx == MAX_DISP_DMABUF_SLOTS {
            return Err(NV_ERR_GENERIC);
        }
        self.dmabufs[free_idx] = meta;
        self.dmabuf_active[free_idx] = true;
        Ok(free_idx)
    }

    pub fn release_dmabuf(&mut self, gem_handle: u32) -> bool {
        let mut i = 0;
        while i < MAX_DISP_DMABUF_SLOTS {
            if self.dmabuf_active[i] && self.dmabufs[i].gem_handle == gem_handle {
                self.dmabuf_active[i] = false;
                return true;
            }
            i += 1;
        }
        false
    }

    /// Dispatches `NV0073` (`DispCommon`) RM control commands against live display state
    /// using safe little-endian byte slices (`#![forbid(unsafe_code)]`).
    #[inline(never)]
    pub fn handle_nv0073_ctrl(
        &mut self,
        cmd: u32,
        params: &mut [u8],
        irqs: &mut DispIrqRegistry,
    ) -> Option<u32> {
        #[inline(always)]
        fn rd_u32(b: &[u8], off: usize) -> u32 {
            u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
        }
        #[inline(always)]
        fn rd_u16(b: &[u8], off: usize) -> u16 {
            u16::from_le_bytes([b[off], b[off + 1]])
        }
        #[inline(always)]
        fn wr_u32(b: &mut [u8], off: usize, v: u32) {
            let le = v.to_le_bytes();
            b[off] = le[0];
            b[off + 1] = le[1];
            b[off + 2] = le[2];
            b[off + 3] = le[3];
        }

        if (cmd >> 16) != 0x0073 {
            return None;
        }
        match cmd {
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_CAPS_V2 => {
                if params.len() < 2 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let packed = DispSystemCapsFlags::default().pack();
                params[0] = packed[0];
                params[1] = packed[1];
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_NUM_HEADS => {
                if params.len() < core::mem::size_of::<Nv0073GetNumHeadsParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let flags = rd_u32(params, 4);
                let num = crate::gpu::display::DisplayProfile::count_heads(
                    self.num_heads,
                    self.active_head_mask,
                    (flags & 1) != 0,
                );
                wr_u32(params, 8, num);
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_SCANLINE => {
                if params.len() < core::mem::size_of::<Nv0073GetScanlineParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let head = rd_u32(params, 4);
                if head >= self.num_heads || head >= 4 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let (_, active_y) = unpack_raster_active(self.raster_active[head as usize]);
                wr_u32(params, 8, active_y);
                params[12] = 1; // b_in_vblank
                wr_u32(params, 20, active_y); // rg_scanline
                wr_u32(params, 28, 1); // rg_vblank
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_VBLANK_COUNTER => {
                if params.len() < 12 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let head = rd_u32(params, 4);
                match irqs.vblank_counter(head) {
                    Ok(cnt) => {
                        wr_u32(params, 8, cnt);
                        Some(NV_OK)
                    }
                    Err(e) => Some(e),
                }
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_SUPPORTED => {
                if params.len() < core::mem::size_of::<Nv0073GetSupportedParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                wr_u32(params, 4, self.connected_display_mask);
                wr_u32(params, 8, self.connected_display_mask);
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SPECIFIC_GET_TYPE => {
                if params.len() < core::mem::size_of::<Nv0073SpecificGetTypeParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let display_id = rd_u32(params, 4);
                if Nv0073GetEdidV2Header::validate_single_display_id(display_id).is_err()
                    || (self.connected_display_mask & display_id) == 0
                {
                    wr_u32(params, 8, 0);
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                wr_u32(params, 8, 2); // DFP
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SPECIFIC_GET_EDID_V2 => {
                let hdr_sz = core::mem::size_of::<Nv0073GetEdidV2Header>();
                if params.len() < hdr_sz {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let display_id = rd_u32(params, 4);
                if Nv0073GetEdidV2Header::validate_single_display_id(display_id).is_err() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                if (self.connected_display_mask & display_id) == 0 || self.edid_len == 0 {
                    wr_u32(params, 8, 0);
                    return Some(NV_ERR_NOT_SUPPORTED);
                }
                let avail = params.len().saturating_sub(hdr_sz);
                let copy_len = (self.edid_len as usize).min(avail);
                let mut i = 0;
                while i < copy_len {
                    params[hdr_sz + i] = core::hint::black_box(self.edid_data[i]);
                    i += 1;
                }
                wr_u32(params, 8, copy_len as u32);
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SPECIFIC_SET_HDMI_ENABLE => {
                if params.len() < core::mem::size_of::<Nv0073SpecificSetHdmiEnableParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let display_id = rd_u32(params, 4);
                if Nv0073GetEdidV2Header::validate_single_display_id(display_id).is_err() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                if params[8] != 0 {
                    self.hdmi_enabled_mask |= display_id;
                } else {
                    self.hdmi_enabled_mask &= !display_id;
                }
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SPECIFIC_SET_OD_PACKET => {
                if params.len() < core::mem::size_of::<Nv0073SpecificSetOdPacketParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let display_id = rd_u32(params, 4);
                let transmit_control = rd_u32(params, 8);
                let packet_size = rd_u32(params, 12);
                let head = rd_u32(params, 16);
                let b_use_head = params[20];
                let max_heads = if self.num_heads == 0 {
                    4
                } else {
                    self.num_heads
                };
                if display_id == 0
                    || (transmit_control as i32) < 0
                    || packet_size > NV0073_MAX_OD_PACKET_BYTES
                    || (b_use_head != 0 && head >= max_heads)
                {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let len = packet_size as usize;
                let pkt_slice = &params[21..21 + len];
                if len >= CTA861_DRM_INFOFRAME_PACKET_LEN
                    && pkt_slice[0] == CTA861_DRM_INFOFRAME_TYPE
                {
                    if let Err(e) = Hdr10StaticMetadata::validate_cta861_drm_infoframe(pkt_slice) {
                        return Some(e);
                    }
                    self.hdr10_active_mask |= display_id;
                }
                let mut i = 0;
                while i < len && i < 36 {
                    self.last_infoframe[i] = core::hint::black_box(pkt_slice[i]);
                    i += 1;
                }
                self.last_infoframe_len = len as u8;
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_HOTPLUG_UNPLUG_STATE => {
                if params.len() < core::mem::size_of::<Nv0073HotplugStateParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let (hp, unp) = irqs.take_hotplug_state();
                let flags = rd_u32(params, 4) & !1;
                wr_u32(params, 4, flags);
                wr_u32(params, 8, hp);
                wr_u32(params, 12, unp);
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_SET_RG_LINE_CALLBACK => {
                if params.len() < core::mem::size_of::<Nv0073RgLineCallbackParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let head = rd_u32(params, 8);
                if head >= 8 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_DP_SET_STREAM_CONFIG => {
                if params.len() < core::mem::size_of::<Nv0073DpConfigStreamParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let cfg = Nv0073DpConfigStreamParams {
                    sub_device_instance: rd_u32(params, 0x00),
                    head: rd_u32(params, 0x04),
                    sor_index: rd_u32(params, 0x08),
                    dp_link: rd_u32(params, 0x0c),
                    b_enable_override: params[0x10],
                    b_mst: params[0x11],
                    pad0: 0,
                    single_head_multistream_mode: rd_u32(params, 0x14),
                    h_blank_sym: rd_u32(params, 0x18),
                    v_blank_sym: rd_u32(params, 0x1c),
                    color_format: rd_u32(params, 0x20),
                    b_enable_two_head_one_or: params[0x24],
                    pad1: [0; 3],
                    slot_start: rd_u32(params, 0x28),
                    slot_end: rd_u32(params, 0x2c),
                    pbn: rd_u32(params, 0x30),
                    timeslice: rd_u32(params, 0x34),
                    send_act_reserved: rd_u32(params, 0x38),
                    single_head_multistream_id: rd_u32(params, 0x3c),
                    send_act: params[0x40],
                    pad2: [0; 3],
                    b_enable_audio_over_right_panel: params[0x44],
                    pad3: [0; 3],
                    tu_size: rd_u32(params, 0x48),
                    water_mark: rd_u32(params, 0x4c),
                    b_enhanced_framing: params[0x50],
                    pad4: [0; 3],
                };
                match self.dp_mst.configure_stream(&cfg) {
                    Ok(()) => Some(NV_OK),
                    Err(e) => Some(e),
                }
            }
            ctrl::NV0073_CTRL_CMD_DP_SINGLE_HEAD_MULTI_STREAM_MODE => {
                if params.len() < core::mem::size_of::<Nv0073DpSingleHeadMultiStreamParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                if rd_u32(params, 4) == 0 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_GET_VRR_STATE => {
                if params.len() < 8 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let any_enabled = self.vrr[0].enabled
                    || self.vrr[1].enabled
                    || self.vrr[2].enabled
                    || self.vrr[3].enabled;
                wr_u32(params, 4, u32::from(any_enabled));
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SPECIFIC_SET_VRR => {
                if params.len() < core::mem::size_of::<Nv0073VrrTimingParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let p = Nv0073VrrTimingParams {
                    sub_device_instance: rd_u32(params, 0x00),
                    head: rd_u32(params, 0x04),
                    pclk_khz: rd_u32(params, 0x08),
                    h_total: rd_u16(params, 0x0c),
                    h_active: rd_u16(params, 0x0e),
                    v_active: rd_u16(params, 0x10),
                    h_sync_start: rd_u16(params, 0x12),
                    h_sync_end: rd_u16(params, 0x14),
                    v_sync_start: rd_u16(params, 0x16),
                    v_total_max: rd_u16(params, 0x18),
                    v_sync_end: rd_u16(params, 0x1a),
                    v_total_min: rd_u16(params, 0x1c),
                    flags: rd_u16(params, 0x1e),
                    min_refresh_milli_hz: rd_u32(params, 0x20),
                    max_refresh_milli_hz: rd_u32(params, 0x24),
                    vrr_mode: rd_u32(params, 0x28),
                };
                let ext = match p.compute_vrr_ext_ns10() {
                    Ok(v) => v,
                    Err(e) => return Some(e),
                };
                if p.head < 4 {
                    let st = &mut self.vrr[p.head as usize];
                    st.vrr_ext_ns10 = ext;
                    st.v_total_min = p.v_total_min;
                    st.v_total_max = p.v_total_max;
                    st.min_refresh_milli_hz = p.min_refresh_milli_hz;
                    st.max_refresh_milli_hz = p.max_refresh_milli_hz;
                }
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_ENABLE_VRR_HEAD => {
                if params.len() < core::mem::size_of::<Nv0073VrrHeadEnableParams>() {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let p = Nv0073VrrHeadEnableParams {
                    sub_device_instance: rd_u32(params, 0x00),
                    head: rd_u32(params, 0x04),
                    b_enable_vrr: params[0x08],
                    b_oneshot_mode: params[0x09],
                    b_stall_lock: params[0x0a],
                    vrr_flip_mode: params[0x0b],
                    stall_lock_pin: params[0x0c],
                    b_low_latency: params[0x0d],
                    b_force_release: params[0x0e],
                    b_allow_tearing: params[0x0f],
                    b_crash_sync: params[0x10],
                    pad: [0; 3],
                };
                let max_heads = if self.num_heads == 0 {
                    4
                } else {
                    self.num_heads
                };
                if p.head >= max_heads || p.head >= 4 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let packed = p.pack_vrr_head_enable_flags();
                let st = &mut self.vrr[p.head as usize];
                st.enabled = true;
                st.stall_locked = p.b_stall_lock != 0;
                st.control_flags = packed;
                Some(NV_OK)
            }
            ctrl::NV0073_CTRL_CMD_SYSTEM_DISABLE_VRR_HEAD => {
                if params.len() < 8 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let head = rd_u32(params, 4);
                let max_heads = if self.num_heads == 0 {
                    4
                } else {
                    self.num_heads
                };
                if head >= max_heads || head >= 4 {
                    return Some(NV_ERR_INVALID_ARGUMENT);
                }
                let st = &mut self.vrr[head as usize];
                st.enabled = false;
                st.stall_locked = false;
                st.control_flags &= 0xffff_7fff;
                Some(NV_OK)
            }
            _ => None,
        }
    }
}

impl Default for DisplayEngineState {
    fn default() -> Self {
        Self::new_headless()
    }
}

const _: () = {
    assert!(core::mem::size_of::<NvDispPioChannelAllocParams>() == 16);
    assert!(core::mem::size_of::<NvDispDmaChannelAllocParams>() == 40);
    assert!(core::mem::offset_of!(NvDispDmaChannelAllocParams, p_control) == 0x10);
    assert!(core::mem::offset_of!(NvDispDmaChannelAllocParams, h_object_error) == 0x20);
    assert!(core::mem::size_of::<Nv0073GetNumHeadsParams>() == 12);
    assert!(core::mem::size_of::<Nv0073GetScanlineParams>() == 32);
    assert!(core::mem::size_of::<Nv0073GetSupportedParams>() == 12);
    assert!(core::mem::size_of::<Nv0073SpecificGetTypeParams>() == 12);
    assert!(core::mem::size_of::<Nv0073GetEdidV2Header>() == 16);
    assert!(core::mem::size_of::<Nv0073HotplugStateParams>() == 16);
    assert!(core::mem::size_of::<Nv0073RgLineCallbackParams>() == 28);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGemImportNvkmsMemoryParams>() == 32);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGemExportNvkmsMemoryParams>() == 24);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGemAllocNvkmsMemoryParams>() == 24);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGemExportDmabufMemoryParams>() == 24);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGemIdentifyObjectParams>() == 8);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaGetDevInfoParams>() == 36);
    assert!(core::mem::size_of::<drm_gem::DrmNvidiaPrimeFenceContextCreateParams>() == 48);
    assert!(core::mem::size_of::<Nv0073DpConfigStreamParams>() == 84);
    assert!(core::mem::size_of::<Nv0073DpSingleHeadMultiStreamParams>() == 28);
    assert!(core::mem::size_of::<Nv0073VrrTimingParams>() == 44);
    assert!(core::mem::size_of::<Nv0073VrrHeadEnableParams>() == 20);
    assert!(core::mem::size_of::<Nv0073SpecificSetHdmiEnableParams>() == 12);
    assert!(core::mem::size_of::<Nv0073SpecificSetOdPacketParams>() == 60);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disp_channel_class_mapping_matches_nv040104rm() {
        for c in [
            0x917a, 0xc37a, 0xc57a, 0xc67a, 0xc97a, 0xca7a, 0xcb7a, 0xcc7a,
        ] {
            assert_eq!(
                DispChannelClass::from_rm_class(c),
                Ok(DispChannelClass::CursorImm)
            );
            assert!(!DispChannelClass::from_rm_class(c).unwrap().is_dma());
        }
        assert_eq!(
            DispChannelClass::from_rm_class(0x917b),
            Ok(DispChannelClass::OverlayImm)
        );
        assert_eq!(
            DispChannelClass::from_rm_class(0x927c),
            Ok(DispChannelClass::Base)
        );
        assert_eq!(
            DispChannelClass::from_rm_class(0x917e),
            Ok(DispChannelClass::Overlay)
        );
        for c in [
            0x947d, 0x957d, 0x977d, 0x987d, 0xc37d, 0xc57d, 0xc67d, 0xc77d, 0xc97d, 0xca7d, 0xcb7d,
            0xcc7d,
        ] {
            assert_eq!(
                DispChannelClass::from_rm_class(c),
                Ok(DispChannelClass::Core)
            );
            assert!(DispChannelClass::from_rm_class(c).unwrap().is_dma());
        }
        for c in [0xc37b, 0xc57b, 0xc67b, 0xc97b, 0xca7b, 0xcb7b, 0xcc7b] {
            assert_eq!(
                DispChannelClass::from_rm_class(c),
                Ok(DispChannelClass::WindowImm)
            );
            assert!(DispChannelClass::from_rm_class(c).unwrap().is_dma());
        }
        for c in [0xc37e, 0xc57e, 0xc67e, 0xc97e, 0xca7e, 0xcb7e, 0xcc7e] {
            assert_eq!(
                DispChannelClass::from_rm_class(c),
                Ok(DispChannelClass::Window)
            );
            assert!(DispChannelClass::from_rm_class(c).unwrap().is_dma());
        }
        assert_eq!(
            DispChannelClass::from_rm_class(0xc77f),
            Ok(DispChannelClass::Any)
        );
        assert_eq!(
            DispChannelClass::from_rm_class(0xc870),
            Err(NV_ERR_INVALID_ARGUMENT)
        );
        assert_eq!(
            DispChannelClass::from_rm_class(0xdead),
            Err(NV_ERR_INVALID_ARGUMENT)
        );
    }

    #[test]
    fn evo_and_nvdisp_channel_numbers_and_user_areas() {
        assert_eq!(evo_v0201_channel_num(DispChannelClass::Core, 0), Ok(0));
        assert_eq!(evo_v0201_channel_num(DispChannelClass::Base, 3), Ok(4));
        assert_eq!(evo_v0201_channel_num(DispChannelClass::Overlay, 2), Ok(7));
        assert_eq!(
            evo_v0201_channel_num(DispChannelClass::OverlayImm, 1),
            Ok(10)
        );
        assert_eq!(
            evo_v0201_channel_num(DispChannelClass::CursorImm, 3),
            Ok(16)
        );
        assert_eq!(
            evo_v0201_channel_num(DispChannelClass::Base, 4),
            Err(NV_ERR_GENERIC)
        );

        assert_eq!(
            evo_v0205_channel_num(DispChannelClass::OverlayImm, 0),
            Ok(13)
        );
        assert_eq!(
            evo_v0205_channel_num(DispChannelClass::CursorImm, 3),
            Ok(20)
        );
        assert_eq!(
            evo_v0205_channel_num(DispChannelClass::Window, 0),
            Err(NV_ERR_INVALID_ARGUMENT)
        );
        assert_eq!(
            evo_user_area(0),
            DispUserArea {
                offset: 0x640000,
                size: 0x1000
            }
        );
        assert_eq!(
            evo_user_area(17),
            DispUserArea {
                offset: 0x651000,
                size: 0x1000
            }
        );

        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::Core, 0, 0xf, 0xff),
            Ok(0)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::Window, 7, 0xf, 0xff),
            Ok(8)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::Window, 8, 0xf, 0xff),
            Err(NV_ERR_NOT_SUPPORTED)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::WindowImm, 0, 0xf, 0xff),
            Ok(0x21)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::CursorImm, 3, 0xf, 0xff),
            Ok(0x4c)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::Any, 0, 0xf, 0xff),
            Ok(0x7f)
        );
        assert_eq!(
            nvdisp_v0300_channel_num(DispChannelClass::Base, 0, 0xf, 0xff),
            Err(NV_ERR_INVALID_CLASS)
        );

        assert_eq!(
            nvdisp_user_area(DispChannelClass::Core, 0),
            DispUserArea {
                offset: 0x680000,
                size: 0x10000
            }
        );
        assert_eq!(
            nvdisp_user_area(DispChannelClass::Window, 1),
            DispUserArea {
                offset: 0x690000,
                size: 0x1000
            }
        );
        assert_eq!(
            nvdisp_user_area(DispChannelClass::CursorImm, 0x49),
            DispUserArea {
                offset: 0x6d8000,
                size: 0x1000
            }
        );
        assert_eq!(disp_sf_user_area(ArchFamily::Pascal).offset, 0x690000);
        assert_eq!(disp_sf_user_area(ArchFamily::Volta).offset, 0x6f0000);
        assert_eq!(disp_sf_user_area(ArchFamily::Ada).offset, 0x6f0000);
        assert_eq!(disp_sf_user_area(ArchFamily::Blackwell1).offset, 0x6f0000);
    }

    #[test]
    fn sor_head_caps_and_irq_registry_behavior() {
        let s2 = SorRegOffsets::for_sor(2);
        assert_eq!(s2.cap, 0x621004);
        assert_eq!(s2.pwr, 0x62102c);
        assert_eq!(s2.set_control, 0x621030);
        assert_eq!(sor_seq_ctl_rmw(0xffff_ffff, 5, 3), 0xfbfd_ffff);
        assert_eq!(head_ctrl_rmw(0xaa00_0123, 0), (0x123, 0xaa00_03ff));
        assert_eq!(head_ctrl_rmw(0xaa00_0123, 0x78), (0x123, 0xaa00_0078));
        assert_eq!(unpack_raster_active(0x0438_0780), (1920, 1080));

        let flags = DispSystemCapsFlags {
            cap_b0_bit0: true,
            cap_b0_bit6: true,
            cap_b1_bit1: true,
            cap_b1_bit4: true,
            cap_b1_bit6_inverted: false,
            ..Default::default()
        };
        assert_eq!(flags.pack(), [0x41, 0x52]);
        assert_eq!(
            DispSystemCapsFlags::merge_sli([0xff, 0xff], [0x00, 0x00]),
            [0x2e, 0xd0]
        );

        let dma = NvDispDmaChannelAllocParams {
            flags: 0,
            ..Default::default()
        };
        assert!(dma.connect_pb_at_grab());
        let dma_no = NvDispDmaChannelAllocParams {
            flags: 2,
            ..Default::default()
        };
        assert!(!dma_no.connect_pb_at_grab());
        assert_eq!(
            NvDispDmaChannelAllocParams::validate_pb_size(4096, 0),
            Ok(())
        );
        assert_eq!(
            NvDispDmaChannelAllocParams::validate_pb_size(4094, 0),
            Err(NV_ERR_INVALID_ARGUMENT)
        );

        let mut irqs = DispIrqRegistry::new();
        let slot = irqs
            .register(DispIrqEventKind::Vblank, 0xb300, 1, 0, 0x1234, 0x5678)
            .unwrap();
        let mut out = [DispIrqCallback::default(); 4];
        assert_eq!(
            irqs.collect_matching(DispIrqEventKind::Vblank, 0xb300, 1, &mut out),
            1
        );
        assert_eq!(out[0].callback_fn, 0x1234);
        assert_eq!(irqs.increment_vblank(1), Ok(1));
        assert_eq!(irqs.vblank_counter(1), Ok(1));
        irqs.record_hotplug(0x3, 0x4);
        assert_eq!(irqs.take_hotplug_state(), (0x3, 0x4));
        assert_eq!(irqs.take_hotplug_state(), (0, 0));
        irqs.set_gpu_suspended(2, true);
        assert!(irqs.is_gpu_suspended(2));
        assert!(irqs.unregister(slot));
        assert_eq!(
            irqs.collect_matching(DispIrqEventKind::Vblank, 0xb300, 1, &mut out),
            0
        );
    }

    #[test]
    fn advanced_display_dp_mst_vrr_hdr10_and_unlocked_framelock() {
        // 1. DP-MST PBN/timeslot & SF_DP_STREAM_CTL RMW (_nv057193rm)
        let (pbn, slots) = dp_mst_pbn_and_slots(533_250, 24, 8100, 4).unwrap();
        assert!(pbn > 0 && (1..=63).contains(&slots));
        let (addrs, vals) = sf_dp_stream_ctl_rmw(
            1,
            2,
            0x1122_3344,
            0x5566_7788,
            0x99aa_bbcc,
            0x8000_0001,
            0x05,
            0x1e,
            0x33,
            0x0a,
            0x15,
            true,
        );
        assert_eq!(addrs, [0x61c94c, 0x61c920, 0x61c918, 0x61c930]);
        assert_eq!(vals, [0x1105_3344, 0x551e_7788, 0x9933_bbcc, 0x8041_5a01]);

        // 2. VRR / G-Sync timing (_nv025573rm), stall-lock packing (_nv025557rm), RG vtotal (_nv035189rm)
        let vrr = Nv0073VrrTimingParams {
            sub_device_instance: 0,
            head: 0,
            pclk_khz: 594_000,
            h_total: 4400,
            v_total_min: 2250,
            v_total_max: 4500,
            min_refresh_milli_hz: 48_000,
            max_refresh_milli_hz: 120_000,
            ..Default::default()
        };
        assert_eq!(
            vrr.compute_vrr_ext_ns10().unwrap(),
            ((4400u64 * 100_000) / 594_000) * (4500 - 2250)
        );
        let vrr_en = Nv0073VrrHeadEnableParams {
            head: 2,
            b_enable_vrr: 1,
            b_oneshot_mode: 1,
            b_stall_lock: 1,
            vrr_flip_mode: 2,
            stall_lock_pin: 7,
            b_low_latency: 1,
            b_force_release: 1,
            b_allow_tearing: 0,
            b_crash_sync: 1,
            ..Default::default()
        };
        assert_eq!(vrr_en.pack_vrr_head_enable_flags(), 0x000d_87ba);
        assert_eq!(
            rg_effective_vtotal(2250, (100 << 16) | 0x4000, (50 << 16) | 0x4000, 0x11),
            2250 + 200 + 100
        );

        // 3. HDR10 CTA-861.3 DRM InfoFrame (0x87)
        let hdr = Hdr10StaticMetadata {
            eotf: 2, // SMPTE ST 2084 PQ
            metadata_desc_id: 0,
            display_primaries_x: [34000, 13250, 7500],
            display_primaries_y: [16000, 34500, 3000],
            white_point_x: 15635,
            white_point_y: 16450,
            max_display_mastering_luminance: 1000,
            min_display_mastering_luminance: 50,
            max_cll: 1000,
            max_fall: 400,
        };
        let pkt = hdr.pack_cta861_drm_infoframe();
        assert_eq!(pkt[0], CTA861_DRM_INFOFRAME_TYPE);
        assert_eq!(pkt[1], 1);
        assert_eq!(pkt[2], 26);
        assert_eq!(
            Hdr10StaticMetadata::validate_cta861_drm_infoframe(&pkt),
            Ok(())
        );

        // 4. Multi-Head SLI / Mosaic Framelock — UNLOCKED for non-Quadro GPUs!
        assert_eq!(
            sli_framelock_pin_toggle_unlocked(0x1, 0x2, false, false, [true, true, true, true]),
            NV_OK
        );
        assert_eq!(
            sli_framelock_pin_toggle_unlocked(0x3, 0x2, false, false, [true, true, true, true]),
            NV_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            sli_framelock_pin_toggle_unlocked(0x1, 0x2, false, false, [true, true, false, true]),
            NV_ERR_INVALID_OPERATION
        );
        assert_eq!(sli_framelock_status_unlocked(true, 0x03), Ok(0x03));
        let mut fl = FramelockSyncGroup::new();
        assert_eq!(
            fl.arm_and_lock(0xb300, 0, 0x2, 0x3, 60_000, 0x1, 0x2),
            NV_OK
        );
        assert!(fl.locked);
    }

    #[test]
    fn e2e_boot_to_kms_full_pipeline() {
        let mut disp = DisplayEngineState::new_headless();
        let mut irqs = DispIrqRegistry::new();

        // Step 1: Boot synthetic Volta display SKU with 256-byte EDID (base + CTA-861)
        let mut fake_edid = [0u8; 256];
        fake_edid[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        fake_edid[126] = 1; // 1 CTA-861 extension block
        fake_edid[128] = 0x02; // CTA-861 tag
        fake_edid[129] = 0x03; // Revision 3
        disp.configure_display(ArchFamily::Volta, 4, 0xff, 0x03, &fake_edid);

        // Step 2: EDID read via NV0073_CTRL_CMD_SPECIFIC_GET_EDID_V2
        let mut edid_buf = [0u8; 16 + 256];
        edid_buf[4..8].copy_from_slice(&1u32.to_le_bytes());
        edid_buf[8..12].copy_from_slice(&256u32.to_le_bytes());
        let rc = disp.handle_nv0073_ctrl(
            ctrl::NV0073_CTRL_CMD_SPECIFIC_GET_EDID_V2,
            &mut edid_buf,
            &mut irqs,
        );
        assert_eq!(rc, Some(NV_OK));
        assert_eq!(
            u32::from_le_bytes([edid_buf[8], edid_buf[9], edid_buf[10], edid_buf[11]]),
            256
        );
        assert_eq!(edid_buf[16..24], fake_edid[0..8]);

        // Step 3: Modeset Head 0 -> SOR 0 @ 3840x2160
        assert_eq!(disp.modeset_head(0, 0, 5, 3840, 2160), Ok(()));
        assert_eq!(unpack_raster_active(disp.raster_active[0]), (3840, 2160));

        // Step 4: Allocate DispCommon, DispSfUser, Core, Window, WindowImm, Cursor channels
        let common = disp
            .alloc_object(0x1001, NV04_DISPLAY_COMMON, 0, 0)
            .unwrap();
        assert_eq!(common.rm_class, 0x0073);
        let sf = disp.alloc_object(0x1002, 0xc371, 0, 0).unwrap();
        assert_eq!(sf.user_area_offset, 0x6f_0000);
        let core_ch = disp.alloc_object(0x2001, 0xc37d, 0, 0).unwrap();
        assert_eq!(core_ch.channel_num, 0);
        assert_eq!(core_ch.user_area_offset, 0x68_0000);
        let win_ch = disp.alloc_object(0x2002, 0xc37e, 0, 0).unwrap();
        assert_eq!(win_ch.channel_num, 1);
        assert_eq!(win_ch.user_area_offset, 0x69_0000);
        let win_imm = disp.alloc_object(0x2003, 0xc37b, 0, 0).unwrap();
        assert_eq!(win_imm.channel_num, 0x21);
        let cur_ch = disp.alloc_object(0x2004, 0xc37a, 0, 0).unwrap();
        assert_eq!(cur_ch.channel_num, 0x49);

        // Step 5: Configure DP-MST, VRR/G-Sync, HDR10 InfoFrame 0x87, Unlocked Framelock
        let mut mst_buf = [0u8; 84];
        mst_buf[0x11] = 1; // b_mst
        mst_buf[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes()); // slot_start
        mst_buf[0x2c..0x30].copy_from_slice(&30u32.to_le_bytes()); // slot_end
        mst_buf[0x30..0x34].copy_from_slice(&1200u32.to_le_bytes()); // pbn
        mst_buf[0x34..0x38].copy_from_slice(&30u32.to_le_bytes()); // timeslice
        assert_eq!(
            disp.handle_nv0073_ctrl(
                ctrl::NV0073_CTRL_CMD_DP_SET_STREAM_CONFIG,
                &mut mst_buf,
                &mut irqs,
            ),
            Some(NV_OK)
        );
        let mut vrr_buf = [0u8; 44];
        vrr_buf[0x08..0x0c].copy_from_slice(&594_000u32.to_le_bytes());
        vrr_buf[0x0c..0x0e].copy_from_slice(&4400u16.to_le_bytes());
        vrr_buf[0x18..0x1a].copy_from_slice(&4500u16.to_le_bytes());
        vrr_buf[0x1c..0x1e].copy_from_slice(&2250u16.to_le_bytes());
        vrr_buf[0x20..0x24].copy_from_slice(&48_000u32.to_le_bytes());
        vrr_buf[0x24..0x28].copy_from_slice(&120_000u32.to_le_bytes());
        assert_eq!(
            disp.handle_nv0073_ctrl(
                ctrl::NV0073_CTRL_CMD_SPECIFIC_SET_VRR,
                &mut vrr_buf,
                &mut irqs,
            ),
            Some(NV_OK)
        );
        let mut vrr_en_buf = [0u8; 20];
        vrr_en_buf[0x08] = 1; // b_enable_vrr
        vrr_en_buf[0x0a] = 1; // b_stall_lock
        assert_eq!(
            disp.handle_nv0073_ctrl(
                ctrl::NV0073_CTRL_CMD_SYSTEM_ENABLE_VRR_HEAD,
                &mut vrr_en_buf,
                &mut irqs,
            ),
            Some(NV_OK)
        );
        let hdr_pkt = Hdr10StaticMetadata {
            eotf: 2,
            max_display_mastering_luminance: 1000,
            max_cll: 1000,
            max_fall: 400,
            ..Default::default()
        }
        .pack_cta861_drm_infoframe();
        let mut od_buf = [0u8; 60];
        od_buf[4..8].copy_from_slice(&1u32.to_le_bytes());
        od_buf[8..12].copy_from_slice(&1u32.to_le_bytes());
        od_buf[12..16].copy_from_slice(&(CTA861_DRM_INFOFRAME_PACKET_LEN as u32).to_le_bytes());
        od_buf[20] = 1;
        od_buf[21..21 + CTA861_DRM_INFOFRAME_PACKET_LEN].copy_from_slice(&hdr_pkt);
        assert_eq!(
            disp.handle_nv0073_ctrl(
                ctrl::NV0073_CTRL_CMD_SPECIFIC_SET_OD_PACKET,
                &mut od_buf,
                &mut irqs,
            ),
            Some(NV_OK)
        );
        assert_eq!(disp.hdr10_active_mask, 0x1);
        assert_eq!(
            disp.framelock
                .arm_and_lock(0xb300, 0, 0x03, 0x03, 120_000, 0x1, 0x2),
            NV_OK
        );

        // Step 6: Core & Window channel commit + atomic page-flip
        let committed_core = disp.commit_channel(0x2001, 0x100, 0).unwrap();
        assert_eq!(committed_core.commit_count, 1);
        let flipped_win = disp.commit_channel(0x2002, 0x200, 0xfb01).unwrap();
        assert_eq!(flipped_win.page_flip_count, 1);
        assert_eq!(flipped_win.active_surface_handle, 0xfb01);

        // Step 7: Register & dispatch vblank + RG-line IRQ callbacks
        let vb_slot = irqs
            .register(DispIrqEventKind::Vblank, 0xb300, 0, 0, 0xdead_0001, 0x11)
            .unwrap();
        let rg_slot = irqs
            .register(DispIrqEventKind::RgLine, 0xb300, 0, 1080, 0xdead_0002, 0x22)
            .unwrap();
        assert_eq!(irqs.increment_vblank(0), Ok(1));
        let mut matched = [DispIrqCallback::default(); 4];
        assert_eq!(
            irqs.collect_matching(DispIrqEventKind::Vblank, 0xb300, 0, &mut matched),
            1
        );
        assert_eq!(
            irqs.collect_matching(DispIrqEventKind::RgLine, 0xb300, 0, &mut matched),
            1
        );

        // Step 8: DMA-BUF / PRIME export
        let dmabuf_idx = disp
            .export_dmabuf(drm_gem::NvDmaBufExportMetadata {
                gpu_id: 0xb300,
                gem_handle: 7,
                rm_memory_handle: 0xfb01,
                object_type: drm_gem::DrmNvidiaGemObjectType::DmaBuf as u32,
                phys_addr: 0x1_0000_0000,
                size_bytes: 3840 * 2160 * 4,
                pitch_bytes: 3840 * 4,
                page_kind: 0xfe,
                block_linear: 1,
                compressible: 0,
                scanout_capable: 1,
                read_only: 0,
            })
            .unwrap();
        assert_eq!(dmabuf_idx, 0);

        // Step 9: Clean teardown
        assert!(disp.release_dmabuf(7));
        assert!(irqs.unregister(vb_slot));
        assert!(irqs.unregister(rg_slot));
        for h in [0x2004, 0x2003, 0x2002, 0x2001, 0x1002, 0x1001] {
            assert!(disp.free_object(h));
        }
    }

    #[test]
    fn dp_mst_slot_reconfig_is_transactional_and_sst_releases_old_slots() {
        let mut mst = DpMstTopologyState::new();
        let s0 = Nv0073DpConfigStreamParams {
            head: 0,
            b_mst: 1,
            slot_start: 1,
            slot_end: 10,
            ..Default::default()
        };
        let s1 = Nv0073DpConfigStreamParams {
            head: 1,
            b_mst: 1,
            slot_start: 11,
            slot_end: 20,
            ..Default::default()
        };
        assert_eq!(mst.configure_stream(&s0), Ok(()));
        assert_eq!(mst.configure_stream(&s1), Ok(()));
        let mask_before = mst.allocated_slot_mask;

        // Reconfiguring head 0 to overlap head 1 must fail WITHOUT clearing head 0's slots.
        let bad = Nv0073DpConfigStreamParams {
            head: 0,
            b_mst: 1,
            slot_start: 15,
            slot_end: 25,
            ..Default::default()
        };
        assert_eq!(mst.configure_stream(&bad), Err(NV_ERR_INVALID_STATE));
        assert_eq!(mst.allocated_slot_mask, mask_before);

        // Switching head 0 from MST to SST must release slots 1..=10.
        let sst = Nv0073DpConfigStreamParams {
            head: 0,
            b_mst: 0,
            ..Default::default()
        };
        assert_eq!(mst.configure_stream(&sst), Ok(()));
        assert_eq!(mst.allocated_slot_mask & ((1u64 << 11) - 2), 0);
        // Slots 1..=10 are now free for another stream.
        let reuse = Nv0073DpConfigStreamParams {
            head: 2,
            b_mst: 1,
            slot_start: 1,
            slot_end: 10,
            ..Default::default()
        };
        assert_eq!(mst.configure_stream(&reuse), Ok(()));
    }

    #[test]
    fn export_dmabuf_rejects_duplicate_active_gem_handle() {
        let mut disp = DisplayEngineState::new_headless();
        let meta = drm_gem::NvDmaBufExportMetadata {
            gpu_id: 0xb300,
            gem_handle: 42,
            size_bytes: 4096,
            ..Default::default()
        };
        assert_eq!(disp.export_dmabuf(meta), Ok(0));
        assert_eq!(disp.export_dmabuf(meta), Err(NV_ERR_INVALID_STATE));
        assert!(disp.release_dmabuf(42));
        assert_eq!(disp.export_dmabuf(meta), Ok(0));
    }
}
