//! NVIDIA 620.73.04 vGPU-GSP guest-host mediator (`VGPU_GSP_CTRL_BUF_V1` v2 + raw `"VRPC"`).
//!
//! Zero-allocation, `#![no_std]`, `#![forbid(unsafe_code)]` protocol engine matching the
//! NVIDIA open-gpu-kernel-modules 620.73.04 (MIT) vGPU-GSP wire ABI:
//! - `src/nvidia/inc/kernel/vgpu/dev_vgpu.h` (`VGPU_GSP_CTRL_BUF_V1`, `VGPU_GSP_RESPONSE_BUF_V1`)
//! - `src/nvidia/inc/kernel/vgpu/rpc_headers.h` (`NV_VGPU_MSG_SIGNATURE_VALID = 0x43505256`)
//! - `src/nvidia/inc/kernel/vgpu/rpc_global_enums.h` (`NV_VGPU_MSG_FUNCTION_*`)
//! - `src/nvidia/interface/nv_sriov_defines.h` (`NV_VF_SCRATCH_REGISTER_GUEST_RPC_*`, doorbells)
//! - `src/common/inc/swref/published/turing/tu102/dev_vm.h` & `ampere/ga102/dev_vm.h`
//! - `src/nvidia/src/kernel/vgpu/rpc.c` (`vgpuGspSetupBuffers`, `_vgpuGspSendRequest`,
//!   `rpcRmApiAlloc_GSP`, `rpcRmApiControl_GSP`, `rpcRmApiDupObject_GSP`, `rpcRmApiFree_GSP`)

use crate::gpu::gsp_rpc::{self, RpcHeader, RPC_HEADER_BYTES};
use crate::le::idx::{put_u32 as wr_u32, put_u64 as wr_u64, u32 as rd_u32, u64 as rd_u64};

/// Default guest `NV_PMC_BOOT_1` for a vGPU VF (`NV_PMC_BOOT_1_VGPU = _VF`, `0x2 << 16`).
pub const NV_PMC_BOOT_1_VGPU_VF: u32 = 0x0002_0000;

/// Default guest `NV_PMC_BOOT_42` (`AD106` A1: `arch=0x19`, `impl=0x6`, `major=0xA`, `minor=0x1`).
///
/// Guest `nvidia-open` 620.73.04 checks `PDB_PROP_GPU_VGPU_OFFLOAD_CAPABLE`, which is `TRUE` for
/// AD102..AD107 (`0x19`) and `FALSE` for GA10x (`0x17`).
pub const DEFAULT_VGPU_BOOT42_AD106: u32 = 0x1960_00a1;

/// Default guest `NV_PMC_BOOT_0` paired with [`DEFAULT_VGPU_BOOT42_AD106`].
pub const DEFAULT_VGPU_BOOT0_AD106: u32 = 0x1960_00a1;

/// Real PF `NV_PMC_BOOT_42` for GA106 (`arch=0x17`, `impl=0x6`, `major=0xA`, `minor=0x1`).
pub const REAL_GA106_BOOT42: u32 = 0x1760_00a1;

/// `VGPU_GSP_CTRL_BUF_V1_VERSION` / `VGPU_GSP_CTRL_BUF_V2_VERSION` (`dev_vgpu.h`).
pub const VGPU_GSP_CTRL_BUF_V1_VERSION: u32 = 1;
pub const VGPU_GSP_CTRL_BUF_V2_VERSION: u32 = 2;
pub const VGPU_GSP_CTRL_BUF_SIZE_V1: usize = 4096;
pub const VGPU_GSP_RESPONSE_BUF_SIZE_V1: usize = 4096;
pub const VGPU_GSP_DEFAULT_MSG_BUF_SIZE: usize = 128 * 1024;
pub const VGPU_MAX_RPC_FRAME_BYTES: usize = VGPU_GSP_DEFAULT_MSG_BUF_SIZE;
pub const VGPU_STATIC_DATA_BYTES: usize = 77_500;
pub const VGPU_GR_STATIC_INFO_BYTES: usize = 134_512;

/// `NV_VGPU_GSP_CAPS_*` bits in `requestedGspCaps` / `enabledGspCaps` (`dev_vgpu.h:392-400`).
pub const NV_VGPU_GSP_CAPS_DEBUG_BUFF_SUPPORTED: u32 = 1 << 0;
pub const NV_VGPU_GSP_CAPS_MCTP_RPC_SUPPORTED: u32 = 1 << 1;
pub const NV_VGPU_GSP_CAPS_MCTP_EVENTS_SUPPORTED: u32 = 1 << 2;

/// `VGX` protocol version reported to guest during `SET_GUEST_SYSTEM_INFO` (`vgpu_version.h`).
pub const VGX_MAJOR_VERSION_NUMBER_620: u32 = 0x30;
pub const VGX_MINOR_VERSION_NUMBER_620: u32 = 0x0c;

/// `NV2080_CTRL_GR_INFO_INDEX_SM_VERSION` (`ctrl0080gr.h:114`).
pub const GR_INFO_INDEX_SM_VERSION: u32 = 0x0c;
/// `NV2080_CTRL_GR_INFO_SM_VERSION_8_6` (`ctrl2080gr.h:318`).
pub const SM_VERSION_8_6: u32 = 0x0000_0806;
/// `NV2080_CTRL_GR_INFO_SM_VERSION_8_9` (`ctrl2080gr.h:321`).
pub const SM_VERSION_8_9: u32 = 0x0000_0809;

/// `NV2080_CTRL_CMD_MC_GET_ARCH_INFO` (`0x20801701`).
pub const CTRL_CMD_MC_GET_ARCH_INFO: u32 = 0x2080_1701;
/// `NV2080_CTRL_CMD_GR_GET_INFO` (`0x20801201`).
pub const CTRL_CMD_GR_GET_INFO: u32 = 0x2080_1201;
/// `NV2080_CTRL_CMD_GPU_GET_INFO_V2` (`0x20800102`).
pub const CTRL_CMD_GPU_GET_INFO_V2: u32 = 0x2080_0102;
/// `NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2` (`0x00800292`).
pub const CTRL_CMD_GPU_GET_CLASSLIST_V2: u32 = 0x0080_0292;
/// `NV0080_CTRL_CMD_GPU_GET_BRAND_CAPS` (`0x00800294`).
pub const CTRL_CMD_GPU_GET_BRAND_CAPS: u32 = 0x0080_0294;
/// `NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN` (`0xc36f0108`).
pub const CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0108;
/// `NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX` (`0xc36f010a`).
pub const CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX: u32 = 0xc36f_010a;
/// `NVA06C_CTRL_CMD_GPFIFO_SCHEDULE` (`0xa06c0101`).
pub const CTRL_CMD_TSG_GPFIFO_SCHEDULE: u32 = 0xa06c_0101;
/// `NVA06F_CTRL_CMD_GPFIFO_SCHEDULE` (`0xa06f0103`).
pub const CTRL_CMD_CH_GPFIFO_SCHEDULE: u32 = 0xa06f_0103;
/// `NVA06C_CTRL_CMD_PREEMPT` (`0xa06c0105`).
pub const CTRL_CMD_TSG_PREEMPT: u32 = 0xa06c_0105;
/// `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (`0x2080012b`).
pub const CTRL_CMD_GPU_PROMOTE_CTX: u32 = 0x2080_012b;
/// `NV2080_CTRL_CMD_GPU_EVICT_CTX` (`0x2080012c`).
pub const CTRL_CMD_GPU_EVICT_CTX: u32 = 0x2080_012c;
/// `NV2080_CTRL_CMD_GPU_INITIALIZE_CTX` (`0x2080012d`).
pub const CTRL_CMD_GPU_INITIALIZE_CTX: u32 = 0x2080_012d;
/// `NV2080_CTRL_CMD_FB_GET_INFO_V2` (`0x20801303`).
pub const CTRL_CMD_FB_GET_INFO_V2: u32 = 0x2080_1303;
/// `NV2080_CTRL_CMD_GR_GET_CTX_BUFFER_INFO` (`0x20801219`).
pub const CTRL_CMD_GR_GET_CTX_BUFFER_INFO: u32 = 0x2080_1219;
/// `NV2080_CTRL_CMD_KGR_GET_CTX_BUFFER_PTES` (`0x20800a28`).
pub const CTRL_CMD_KGR_GET_CTX_BUFFER_PTES: u32 = 0x2080_0a28;
/// `NV2080_CTRL_CMD_FB_GET_FS_INFO` (`0x20801346`).
pub const CTRL_CMD_FB_GET_FS_INFO: u32 = 0x2080_1346;
/// `NV2080_CTRL_CMD_GRMGR_GET_GR_FS_INFO` (`0x20803801`).
pub const CTRL_CMD_GRMGR_GET_GR_FS_INFO: u32 = 0x2080_3801;
/// `NV2080_CTRL_CMD_CE_GET_CE_PCE_MASK` (`0x20802a02`).
pub const CTRL_CMD_CE_GET_CE_PCE_MASK: u32 = 0x2080_2a02;
/// `NV9096_CTRL_CMD_GET_ZBC_CLEAR_TABLE` (`0x90960103`).
pub const CTRL_CMD_GET_ZBC_CLEAR_TABLE: u32 = 0x9096_0103;
/// `NV90E6_CTRL_CMD_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK` (`0x90e60102`).
pub const CTRL_CMD_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK: u32 = 0x90e6_0102;
/// `NV2080_CTRL_CMD_MC_SERVICE_INTERRUPTS` (`0x20801702`).
pub const CTRL_CMD_MC_SERVICE_INTERRUPTS: u32 = 0x2080_1702;
/// `NV90F1_CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES` (`0x90f10106`).
pub const CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES: u32 = 0x90f1_0106;
/// `NV0080_CTRL_CMD_DMA_SET_DEFAULT_VASPACE` (`0x00801812`).
pub const CTRL_CMD_DMA_SET_DEFAULT_VASPACE: u32 = 0x0080_1812;
/// `NVA06F_CTRL_CMD_STOP_CHANNEL` (`0xa06f010f`).
pub const CTRL_CMD_STOP_CHANNEL: u32 = 0xa06f_010f;
/// `NV2080_CTRL_CMD_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB` (`0x20801118`).
pub const CTRL_CMD_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB: u32 = 0x2080_1118;

/// `NV_CTRL_CPU_DOORBELL_VECTORID_VALUE_CONSTANT` (`dev_ctrl.h:35`), leaf 4 bit 1.
pub const VF_CPU_DOORBELL_VECTOR: u32 = 129;
pub const VF_CPU_DOORBELL_LEAF: usize = (VF_CPU_DOORBELL_VECTOR / 32) as usize;
pub const VF_CPU_DOORBELL_BIT: u32 = 1u32 << (VF_CPU_DOORBELL_VECTOR % 32);

/// Maximum `pRpc->maxRpcSize` (`RM_PAGE_SIZE`) for legacy single-packet RPC framing.
pub const VGPU_MAX_SINGLE_RPC_BYTES: usize = 4096;

/// Logical capacity of the raw (non-MCTP, `enabled_gsp_caps = 0`) vGPU event ring
/// (`4096 / sizeof(VGPU_EVENT_BUF_ENTRY) = 102`, matching NVIDIA 620.73.04 `vgpu_events.c`).
pub const VGPU_RAW_EVENT_RING_MAX_ENTRIES: u32 = (4096 / VgpuEventBufEntry::WIRE_BYTES) as u32;

/// VF BAR0 trapped register offsets (`dev_vm.h`, `nv_ref.h`, `nv_sriov_defines.h`).
pub mod bar0_reg {
    pub const PMC_BOOT_0: u64 = 0x0000_0000;
    pub const PMC_BOOT_1: u64 = 0x0000_0004;
    pub const PMC_BOOT_42: u64 = 0x0000_0a00;

    pub const VF_L2_SYSMEM_INVALIDATE: u64 = 0x0000_0f00;
    pub const VF_L2_PEERMEM_INVALIDATE: u64 = 0x0000_0f04;
    pub const VF_BAR1_BLOCK: u64 = 0x0000_0f40;
    pub const VF_BAR2_BLOCK: u64 = 0x0000_0f48;
    pub const VF_BIND_STATUS: u64 = 0x0000_0f50;

    pub const VF_CPU_INTR_LEAF_BASE: u64 = 0x0000_1000;
    pub const VF_CPU_INTR_LEAF_END: u64 = 0x0000_1020;
    pub const VF_CPU_INTR_LEAF_EN_SET_BASE: u64 = 0x0000_1200;
    pub const VF_CPU_INTR_LEAF_EN_SET_END: u64 = 0x0000_1220;
    pub const VF_CPU_INTR_LEAF_EN_CLEAR_BASE: u64 = 0x0000_1400;
    pub const VF_CPU_INTR_LEAF_EN_CLEAR_END: u64 = 0x0000_1420;
    pub const VF_CPU_INTR_TOP: u64 = 0x0000_1600;
    pub const VF_CPU_INTR_TOP_EN_SET: u64 = 0x0000_1608;
    pub const VF_CPU_INTR_TOP_EN_CLEAR: u64 = 0x0000_1610;
    pub const VF_CPU_INTR_LEAF_TRIGGER: u64 = 0x0000_1640;

    pub const VF_MAILBOX_SCRATCH_BASE: u64 = 0x0000_2100;
    pub const VF_MAILBOX_SCRATCH_COUNT: usize = 64;
    pub const VF_MAILBOX_SCRATCH_END: u64 =
        VF_MAILBOX_SCRATCH_BASE + (VF_MAILBOX_SCRATCH_COUNT as u64) * 4;
    /// `NV_VF_SCRATCH_REGISTER_GUEST_RPC_LO` (index 2 -> `0x2108`).
    pub const VF_SCRATCH_GUEST_RPC_LO: u64 = 0x0000_2108;
    /// `NV_VF_SCRATCH_REGISTER_GUEST_RPC_HI` (index 3 -> `0x210c`).
    pub const VF_SCRATCH_GUEST_RPC_HI: u64 = 0x0000_210c;
    /// `NV_VF_SCRATCH_REGISTER_VGPU_HWS_HEADER` (index 4 -> `0x2110`).
    pub const VF_SCRATCH_VGPU_HWS_HEADER: u64 = 0x0000_2110;
    /// `NV_VF_SCRATCH_REGISTER_VGPU_HWS_PAYLOAD` (index 5 -> `0x2114`).
    pub const VF_SCRATCH_VGPU_HWS_PAYLOAD: u64 = 0x0000_2114;

    pub const VF_DOORBELL: u64 = 0x0000_2200;
    pub const VF_TIMER: u64 = 0x0000_2300;

    pub const VF_MMU_FAULT_BUFFER_LO_0: u64 = 0x0000_3000;
    pub const VF_MMU_FAULT_BUFFER_HI_0: u64 = 0x0000_3004;
    pub const VF_MMU_FAULT_BUFFER_GET_0: u64 = 0x0000_3008;
    pub const VF_MMU_FAULT_BUFFER_PUT_0: u64 = 0x0000_300c;
    pub const VF_MMU_FAULT_BUFFER_SIZE_0: u64 = 0x0000_3010;
    pub const VF_MMU_FAULT_BUFFER_LO_1: u64 = 0x0000_3020;
    pub const VF_MMU_FAULT_BUFFER_HI_1: u64 = 0x0000_3024;
    pub const VF_MMU_FAULT_BUFFER_GET_1: u64 = 0x0000_3028;
    pub const VF_MMU_FAULT_BUFFER_PUT_1: u64 = 0x0000_302c;
    pub const VF_MMU_FAULT_BUFFER_SIZE_1: u64 = 0x0000_3030;
    pub const VF_MMU_FAULT_ADDR_LO: u64 = 0x0000_3080;
    pub const VF_MMU_FAULT_ADDR_HI: u64 = 0x0000_3084;
    pub const VF_MMU_FAULT_INST_LO: u64 = 0x0000_3088;
    pub const VF_MMU_FAULT_INST_HI: u64 = 0x0000_308c;
    pub const VF_MMU_FAULT_INFO: u64 = 0x0000_3090;
    pub const VF_MMU_INVALIDATE_PDB: u64 = 0x0000_30a0;
    pub const VF_MMU_INVALIDATE_UPPER_PDB: u64 = 0x0000_30a4;
    pub const VF_MMU_INVALIDATE: u64 = 0x0000_30b0;

    pub const VF_USERMODE_TIME_0: u64 = 0x0003_0080;
    pub const VF_USERMODE_TIME_1: u64 = 0x0003_0084;
    pub const VF_USERMODE_DOORBELL: u64 = 0x0003_0090;
    pub const VF_USERMODE_ERR_CONT: u64 = 0x0003_0094;
}

/// Doorbell notification handles written to `NV_VIRTUAL_FUNCTION_PRIV_DOORBELL` (`nv_sriov_defines.h`).
pub mod doorbell_handle {
    pub const VF_RPC_SETUP: u32 = 0;
    pub const VF_RPC_MESSAGE: u32 = 1;
    pub const SERVICE_LOCKLESS_OP: u32 = 2;
    pub const VF_VGPU_HWS: u32 = 4;
}

/// Complete vGPU RPC function numbers from 620.73.04 `rpc_global_enums.h`.
pub mod vgpu_func {
    pub const NOP: u32 = 0;
    pub const SET_GUEST_SYSTEM_INFO: u32 = 1;
    pub const ALLOC_ROOT: u32 = 2;
    pub const ALLOC_DEVICE: u32 = 3;
    pub const ALLOC_MEMORY: u32 = 4;
    pub const ALLOC_CTX_DMA: u32 = 5;
    pub const ALLOC_CHANNEL_DMA: u32 = 6;
    pub const MAP_MEMORY: u32 = 7;
    pub const ALLOC_OBJECT: u32 = 9;
    pub const FREE: u32 = 10;
    pub const LOG: u32 = 11;
    pub const ALLOC_VIDMEM: u32 = 12;
    pub const UNMAP_MEMORY: u32 = 13;
    pub const MAP_MEMORY_DMA: u32 = 14;
    pub const UNMAP_MEMORY_DMA: u32 = 15;
    pub const ALLOC_SUBDEVICE: u32 = 19;
    pub const DUP_OBJECT: u32 = 21;
    pub const IDLE_CHANNELS: u32 = 22;
    pub const ALLOC_EVENT: u32 = 23;
    pub const DMA_CONTROL: u32 = 26;
    pub const DMA_FILL_PTE_MEM: u32 = 27;
    pub const ALLOC_SHARE_DEVICE: u32 = 32;
    pub const UNLOADING_GUEST_DRIVER: u32 = 47;
    pub const GET_STATIC_INFO: u32 = 51;
    pub const ALLOC_VIRTMEM: u32 = 52;
    pub const UPDATE_PDE_2: u32 = 53;
    pub const SET_PAGE_DIRECTORY: u32 = 54;
    pub const GET_STATIC_PSTATE_INFO: u32 = 55;
    pub const SET_SEMA_MEM_VALIDATION_STATE: u32 = 59;
    pub const UPDATE_GPU_PDES: u32 = 61;
    pub const SET_GUEST_SYSTEM_INFO_EXT: u32 = 64;
    pub const GET_GSP_STATIC_INFO: u32 = 65;
    pub const UPDATE_BAR_PDE: u32 = 70;
    pub const CONTINUATION_RECORD: u32 = 71;
    pub const GSP_RM_CONTROL: u32 = 76;
    pub const GET_STATIC_INFO2: u32 = 77;
    pub const UNSET_PAGE_DIRECTORY: u32 = 79;
    pub const CTRL_GET_ZBC_CLEAR_TABLE: u32 = 94;
    pub const CTRL_GPFIFO_SCHEDULE: u32 = 97;
    pub const CTRL_PREEMPT: u32 = 99;
    pub const GSP_RM_ALLOC: u32 = 103;
    pub const CTRL_GPU_PROMOTE_CTX: u32 = 111;
    pub const CTRL_GPU_INITIALIZE_CTX: u32 = 115;
    pub const CTRL_VASPACE_COPY_SERVER_RESERVED_PDES: u32 = 116;
    pub const CTRL_MC_SERVICE_INTERRUPTS: u32 = 119;
    pub const CTRL_DMA_SET_DEFAULT_VASPACE: u32 = 120;
    pub const CTRL_GET_CE_PCE_MASK: u32 = 121;
    pub const CTRL_FB_GET_INFO_V2: u32 = 142;
    pub const CTRL_GR_GET_CTX_BUFFER_INFO: u32 = 144;
    pub const CTRL_KGR_GET_CTX_BUFFER_PTES: u32 = 145;
    pub const CTRL_GPU_EVICT_CTX: u32 = 146;
    pub const CTRL_FB_GET_FS_INFO: u32 = 147;
    pub const CTRL_GRMGR_GET_GR_FS_INFO: u32 = 148;
    pub const CTRL_STOP_CHANNEL: u32 = 149;
    pub const CTRL_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB: u32 = 155;
    pub const GET_CONSOLIDATED_GR_STATIC_INFO: u32 = 156;
    pub const REGISTER_VIRTUAL_EVENT_BUFFER: u32 = 169;
    pub const CTRL_EVENT_BUFFER_UPDATE_GET: u32 = 170;
    pub const CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN: u32 = 186;
    pub const CTRL_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX: u32 = 187;
    pub const CTRL_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK: u32 = 189;
    pub const INVALIDATE_TLB: u32 = 200;
    pub const RM_API_CONTROL: u32 = 204;
    pub const GET_STATIC_DATA: u32 = 207;
    pub const CTRL_GPU_GET_INFO_V2: u32 = 209;
    pub const GET_BRAND_CAPS: u32 = 210;
    pub const CTRL_FIFO_VGPU_SWRUNLIST_SUBMIT: u32 = 230;
    pub const CTRL_FIFO_VGPU_SWRUNLIST_CHANNEL_UPDATE: u32 = 231;
}

/// RPC result codes from `rpc_headers.h:79-159`.
pub mod rpc_result {
    pub const SUCCESS: u32 = 0x0000_0000;
    pub const INVALID_ARGUMENT: u32 = 0x0000_001f;
    pub const NOT_SUPPORTED: u32 = 0x0000_0056;
    pub const INVALID_STATE: u32 = 0x0000_002b;
    pub const GENERIC: u32 = 0x0000_ffff;
    pub const RPC_UNKNOWN_FUNCTION: u32 = 0xff10_0001;
    pub const RPC_INVALID_MESSAGE_FORMAT: u32 = 0xff10_0002;
    pub const RPC_API_CONTROL_NOT_SUPPORTED: u32 = 0xff10_0009;
    pub const RPC_PENDING: u32 = 0xffff_ffff;
}

/// Hardware / RM class IDs relevant to AD106 guest -> GA106 PF translation.
pub mod rm_class {
    pub const NV01_ROOT: u32 = 0x0000;
    pub const NV01_ROOT_CLIENT: u32 = 0x0041;
    pub const NV01_DEVICE_0: u32 = 0x0080;
    pub const NV20_SUBDEVICE_0: u32 = 0x2080;
    pub const FERMI_CONTEXT_SHARE_A: u32 = 0x9067;
    pub const FERMI_VASPACE_A: u32 = 0x90f1;
    pub const KEPLER_CHANNEL_GROUP_A: u32 = 0xa06c;
    pub const TURING_USERMODE_A: u32 = 0xc461;
    pub const AMPERE_USERMODE_A: u32 = 0xc561;
    pub const HOPPER_USERMODE_A: u32 = 0xc661;
    pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0xc56f;
    pub const HOPPER_CHANNEL_GPFIFO_A: u32 = 0xc86f;
    pub const AMPERE_B: u32 = 0xc797;
    pub const ADA_A: u32 = 0xc997;
    pub const AMPERE_COMPUTE_B: u32 = 0xc7c0;
    pub const ADA_COMPUTE_A: u32 = 0xc9c0;
    pub const AMPERE_DMA_COPY_B: u32 = 0xc7b5;
    pub const HOPPER_DMA_COPY_A: u32 = 0xc8b5;
}

/// Translates Ada/Hopper guest RM class IDs exposed by an `AD106` virtual chip ID
/// to the real `GA106` hardware classes on the physical PF.
pub const fn translate_guest_class_to_host(guest_class: u32) -> u32 {
    match guest_class {
        rm_class::ADA_A => rm_class::AMPERE_B,
        rm_class::ADA_COMPUTE_A => rm_class::AMPERE_COMPUTE_B,
        rm_class::HOPPER_DMA_COPY_A => rm_class::AMPERE_DMA_COPY_B,
        rm_class::HOPPER_USERMODE_A => rm_class::AMPERE_USERMODE_A,
        rm_class::HOPPER_CHANNEL_GPFIFO_A => rm_class::AMPERE_CHANNEL_GPFIFO_A,
        other => other,
    }
}

/// Inverse translation when reporting host classes back to an `AD106` guest.
pub const fn translate_host_class_to_guest(host_class: u32) -> u32 {
    match host_class {
        rm_class::AMPERE_B => rm_class::ADA_A,
        rm_class::AMPERE_COMPUTE_B => rm_class::ADA_COMPUTE_A,
        rm_class::AMPERE_DMA_COPY_B => rm_class::HOPPER_DMA_COPY_A,
        other => other,
    }
}

/// Aperture encoded in `VGPU_GSP_BUF_ADDR_V1_APERTURE` (`dev_vgpu.h:242-245`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VgpuBufAperture {
    Invalid = 0,
    Sysmem = 1,
    Fbmem = 2,
}

/// Size encoded in `VGPU_GSP_BUF_ADDR_V2_SIZE` (`dev_vgpu.h:246-250`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VgpuBufSize {
    Size4K = 0,
    Size128K = 1,
    Size2M = 2,
    Size8K = 3,
}

impl VgpuBufSize {
    pub const fn bytes(self) -> usize {
        match self {
            Self::Size4K => 4096,
            Self::Size128K => 128 * 1024,
            Self::Size2M => 2 * 1024 * 1024,
            Self::Size8K => 8 * 1024,
        }
    }
}

/// Decoded `VGPU_GSP_BUF_INFO` (`addr` + `bar2Offset`, 16 bytes) from `dev_vgpu.h:260-263`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VgpuGspBufAddr {
    pub raw_addr: u64,
    pub bar2_offset: u64,
}

impl VgpuGspBufAddr {
    pub const fn is_valid(self) -> bool {
        (self.raw_addr & 0x1) != 0
    }

    pub const fn aperture(self) -> VgpuBufAperture {
        match (self.raw_addr >> 1) & 0x3 {
            1 => VgpuBufAperture::Sysmem,
            2 => VgpuBufAperture::Fbmem,
            _ => VgpuBufAperture::Invalid,
        }
    }

    pub const fn size(self) -> VgpuBufSize {
        match (self.raw_addr >> 3) & 0x3 {
            0 => VgpuBufSize::Size4K,
            1 => VgpuBufSize::Size128K,
            2 => VgpuBufSize::Size2M,
            _ => VgpuBufSize::Size8K,
        }
    }

    pub const fn pfn(self) -> u64 {
        self.raw_addr >> 12
    }

    /// Guest physical address (GPA / IOVA) for `Sysmem`, or `None` if invalid.
    pub const fn gpa(self) -> Option<u64> {
        if self.is_valid() {
            Some(self.raw_addr & !0xfffu64)
        } else {
            None
        }
    }

    /// Constructs a `VGPU_GSP_BUF_INFO.addr` word matching `vgpuGspMakeBufferAddress` (`rpc.c:1283`).
    pub const fn encode_sysmem(gpa: u64, size: VgpuBufSize) -> u64 {
        let pfn = (gpa >> 12) << 12;
        pfn | 0x1 | ((VgpuBufAperture::Sysmem as u64) << 1) | ((size as u64) << 3)
    }
}

/// Decoded `VGPU_GSP_CTRL_BUF_V1` (`dev_vgpu.h:265-284`, 4096 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VgpuGspCtrlBuf {
    pub version: u32,
    pub request_id: u32,
    pub response_buf: VgpuGspBufAddr,
    pub msg_buf: VgpuGspBufAddr,
    pub shared_mem: VgpuGspBufAddr,
    pub event_buf: VgpuGspBufAddr,
    pub get_event_buf: u32,
    pub guest_ecc_status: u32,
    pub sysmem_bitmap_table_pfn: u64,
    pub guest_os_type: u32,
    pub requested_gsp_caps: u32,
    pub debug_buf: VgpuGspBufAddr,
}

impl VgpuGspCtrlBuf {
    pub fn decode(bytes: &[u8]) -> Result<Self, gsp_rpc::Error> {
        if bytes.len() < 0x7c {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        Ok(Self {
            version: rd_u32(bytes, 0x000),
            request_id: rd_u32(bytes, 0x004),
            response_buf: VgpuGspBufAddr {
                raw_addr: rd_u64(bytes, 0x008),
                bar2_offset: rd_u64(bytes, 0x010),
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: rd_u64(bytes, 0x018),
                bar2_offset: rd_u64(bytes, 0x020),
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: rd_u64(bytes, 0x028),
                bar2_offset: rd_u64(bytes, 0x030),
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: rd_u64(bytes, 0x038),
                bar2_offset: rd_u64(bytes, 0x040),
            },
            get_event_buf: rd_u32(bytes, 0x048),
            guest_ecc_status: rd_u32(bytes, 0x04c),
            sysmem_bitmap_table_pfn: rd_u64(bytes, 0x050),
            guest_os_type: rd_u32(bytes, 0x058),
            requested_gsp_caps: rd_u32(bytes, 0x05c),
            debug_buf: VgpuGspBufAddr {
                raw_addr: rd_u64(bytes, 0x060),
                bar2_offset: rd_u64(bytes, 0x068),
            },
        })
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<(), gsp_rpc::Error> {
        if out.len() < 0x7c {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        zero_bytes(out);
        wr_u32(out, 0x000, self.version);
        wr_u32(out, 0x004, self.request_id);
        wr_u64(out, 0x008, self.response_buf.raw_addr);
        wr_u64(out, 0x010, self.response_buf.bar2_offset);
        wr_u64(out, 0x018, self.msg_buf.raw_addr);
        wr_u64(out, 0x020, self.msg_buf.bar2_offset);
        wr_u64(out, 0x028, self.shared_mem.raw_addr);
        wr_u64(out, 0x030, self.shared_mem.bar2_offset);
        wr_u64(out, 0x038, self.event_buf.raw_addr);
        wr_u64(out, 0x040, self.event_buf.bar2_offset);
        wr_u32(out, 0x048, self.get_event_buf);
        wr_u32(out, 0x04c, self.guest_ecc_status);
        wr_u64(out, 0x050, self.sysmem_bitmap_table_pfn);
        wr_u32(out, 0x058, self.guest_os_type);
        wr_u32(out, 0x05c, self.requested_gsp_caps);
        wr_u64(out, 0x060, self.debug_buf.raw_addr);
        wr_u64(out, 0x068, self.debug_buf.bar2_offset);
        Ok(())
    }
}

/// `VGPU_EVENT_BUF_ENTRY` (`dev_vgpu.h:160-186`, 40 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VgpuEventBufEntry {
    pub h_client: u32,
    pub h_object: u32,
    pub notify_index: u32,
    pub flags: u32,
    pub timestamp_lo: u32,
    pub timestamp_hi: u32,
    pub info32: u32,
    pub info16: u32,
    pub status: u32,
    pub rc_chid: u32,
}

impl VgpuEventBufEntry {
    pub const WIRE_BYTES: usize = 40;

    pub fn encode(&self, out: &mut [u8]) -> Result<(), gsp_rpc::Error> {
        if out.len() < Self::WIRE_BYTES {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        wr_u32(out, 0x00, self.h_client);
        wr_u32(out, 0x04, self.h_object);
        wr_u32(out, 0x08, self.notify_index);
        wr_u32(out, 0x0c, self.flags);
        wr_u32(out, 0x10, self.timestamp_lo);
        wr_u32(out, 0x14, self.timestamp_hi);
        wr_u32(out, 0x18, self.info32);
        wr_u32(out, 0x1c, self.info16);
        wr_u32(out, 0x20, self.status);
        wr_u32(out, 0x24, self.rc_chid);
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, gsp_rpc::Error> {
        if bytes.len() < Self::WIRE_BYTES {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        Ok(Self {
            h_client: rd_u32(bytes, 0x00),
            h_object: rd_u32(bytes, 0x04),
            notify_index: rd_u32(bytes, 0x08),
            flags: rd_u32(bytes, 0x0c),
            timestamp_lo: rd_u32(bytes, 0x10),
            timestamp_hi: rd_u32(bytes, 0x14),
            info32: rd_u32(bytes, 0x18),
            info16: rd_u32(bytes, 0x1c),
            status: rd_u32(bytes, 0x20),
            rc_chid: rd_u32(bytes, 0x24),
        })
    }
}

/// Decoded/encoded `VGPU_GSP_RESPONSE_BUF_V1` (`dev_vgpu.h:310-323`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VgpuGspResponseBuf {
    pub response_id: u32,
    pub put_event_buf: u32,
    pub host_ecc_status: u32,
    pub usm_type: u32,
    /// `0` selects raw 32-byte `"VRPC"` (`rpc_message_header_v`) at `msgBuf + 0` with no MCTP wrapping.
    pub enabled_gsp_caps: u32,
    pub put_save_hibernate_buf: u32,
    pub get_restore_hibernate_buf: u32,
    pub is_more_hibernate_data_save: u32,
    pub covsan_info: u32,
}

impl VgpuGspResponseBuf {
    pub const WIRE_HEADER_BYTES: usize = 0x24;

    pub fn encode_header(&self, out: &mut [u8]) -> Result<(), gsp_rpc::Error> {
        if out.len() < Self::WIRE_HEADER_BYTES {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        wr_u32(out, 0x00, self.response_id);
        wr_u32(out, 0x04, self.put_event_buf);
        wr_u32(out, 0x08, self.host_ecc_status);
        wr_u32(out, 0x0c, self.usm_type);
        wr_u32(out, 0x10, self.enabled_gsp_caps);
        wr_u32(out, 0x14, self.put_save_hibernate_buf);
        wr_u32(out, 0x18, self.get_restore_hibernate_buf);
        wr_u32(out, 0x1c, self.is_more_hibernate_data_save);
        wr_u32(out, 0x20, self.covsan_info);
        Ok(())
    }

    pub fn decode_header(bytes: &[u8]) -> Result<Self, gsp_rpc::Error> {
        if bytes.len() < Self::WIRE_HEADER_BYTES {
            return Err(gsp_rpc::Error::BufferTooSmall);
        }
        Ok(Self {
            response_id: rd_u32(bytes, 0x00),
            put_event_buf: rd_u32(bytes, 0x04),
            host_ecc_status: rd_u32(bytes, 0x08),
            usm_type: rd_u32(bytes, 0x0c),
            enabled_gsp_caps: rd_u32(bytes, 0x10),
            put_save_hibernate_buf: rd_u32(bytes, 0x14),
            get_restore_hibernate_buf: rd_u32(bytes, 0x18),
            is_more_hibernate_data_save: rd_u32(bytes, 0x1c),
            covsan_info: rd_u32(bytes, 0x20),
        })
    }
}

/// Static GPU capability profile returned to the vGPU guest via `GET_GSP_STATIC_INFO`,
/// `GET_STATIC_DATA`, and `GET_CONSOLIDATED_GR_STATIC_INFO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VgpuStaticProfile {
    pub boot0: u32,
    pub boot1: u32,
    pub boot42: u32,
    pub vram_bytes: u64,
    pub bar1_size_bytes: u64,
    pub fb_bus_width: u32,
    pub fbp_mask: u32,
    pub l2_cache_bytes: u32,
    pub sm_version: u32,
    pub max_warps_per_sm: u32,
    pub max_threads_per_warp: u32,
    pub max_sp_per_sm: u32,
    pub shader_pipe_count: u32,
    pub gpc_count: u32,
    pub tpc_per_gpc: u32,
    pub sm_per_tpc: u32,
    pub rt_core_count: u32,
    pub tensor_core_count: u32,
    pub gpu_core_count: u32,
    pub internal_client: u32,
    pub internal_device: u32,
    pub internal_subdevice: u32,
    pub name: [u8; 64],
}

impl VgpuStaticProfile {
    /// Default profile for an RTX 3060 (GA106, SM86) exposed as an AD106 VF
    /// (`NV_PMC_BOOT_42 = 0x196000a1`) so guest RM activates `VGPU_GSP_CTRL_BUF_V1`
    /// while UMDs (`nvidia-3d` / Vulkan / CUDA) compile shaders for real SM86 hardware.
    pub const fn ga106_vgpu(vram_bytes: u64, boot42_override: Option<u32>) -> Self {
        let boot42 = match boot42_override {
            Some(v) if v != 0 => v,
            _ => DEFAULT_VGPU_BOOT42_AD106,
        };
        let mut name = [0u8; 64];
        let label = b"NVIDIA GeForce RTX 3060 vGPU (GA106)";
        let mut i = 0;
        while i < label.len() {
            name[i] = label[i];
            i += 1;
        }
        Self {
            boot0: boot42,
            boot1: NV_PMC_BOOT_1_VGPU_VF,
            boot42,
            vram_bytes: if vram_bytes == 0 {
                256 * 1024 * 1024
            } else {
                vram_bytes
            },
            bar1_size_bytes: 256 * 1024 * 1024,
            fb_bus_width: 192,
            fbp_mask: 0x7,
            l2_cache_bytes: 3 * 1024 * 1024,
            sm_version: SM_VERSION_8_6,
            max_warps_per_sm: 48,
            max_threads_per_warp: 32,
            max_sp_per_sm: 128,
            shader_pipe_count: 28,
            gpc_count: 3,
            tpc_per_gpc: 5,
            sm_per_tpc: 2,
            rt_core_count: 28,
            tensor_core_count: 112,
            gpu_core_count: 3584,
            internal_client: 0xc1d0_0001,
            internal_device: 0x0080_0001,
            internal_subdevice: 0x2080_0001,
            name,
        }
    }

    /// Overrides the reported VF BAR1 aperture size (bytes) from host `pci_resource_len(pdev, 1)`.
    pub const fn with_bar1_size(mut self, bar1_size_bytes: u64) -> Self {
        if bar1_size_bytes != 0 {
            self.bar1_size_bytes = bar1_size_bytes;
        }
        self
    }

    /// Writes `NV2080_CTRL_INTERNAL_STATIC_GR_GET_INFO_PARAMS_v2E_06` (`8 * 63 * 8 = 4032` bytes)
    /// into a slice at `offset..offset+size`, populating engine 0's `infoList`.
    pub fn read_consolidated_gr_info(&self, offset: u32, out: &mut [u8]) -> usize {
        // Each GR info entry is (index: u32, data: u32) = 8 bytes; index = slot number 0..63.
        // Slot 0x0c = NV0080_CTRL_GR_INFO_INDEX_SM_VERSION.
        const ENTRIES_PER_ENG: usize = 63;
        const ENG_BYTES: usize = ENTRIES_PER_ENG * 8;
        const TOTAL_GR_INFO_BYTES: usize = 8 * ENG_BYTES; // 4032

        let mut i = 0usize;
        while i < out.len() {
            let pos = (offset as usize).saturating_add(i);
            let byte = if pos < ENG_BYTES {
                let entry_idx = pos / 8;
                let word_off = pos % 8;
                let val = if word_off < 4 {
                    entry_idx as u32
                } else {
                    match entry_idx as u32 {
                        0x03 => 256, // BUFFER_ALIGNMENT
                        0x04 => 256, // SWIZZLE_ALIGNMENT
                        0x07 => self.shader_pipe_count,
                        0x0a => 4,     // SM_REG_BANK_COUNT
                        0x0b => 65536, // SM_REG_BANK_REG_COUNT
                        0x0c => self.sm_version,
                        0x0d => self.max_warps_per_sm,
                        0x0e => self.max_threads_per_warp,
                        0x13 => self.max_sp_per_sm,
                        0x14 => self.gpc_count,
                        0x15 => 3, // LITTER_NUM_FBPS
                        0x17 => self.tpc_per_gpc,
                        0x1d => self.gpu_core_count,
                        0x20 => self.sm_per_tpc,
                        0x22 => self.rt_core_count,
                        0x23 => self.tensor_core_count,
                        0x24 => 1, // LITTER_NUM_GRS
                        _ => 0,
                    }
                };
                val.to_le_bytes()[word_off % 4]
            } else if pos < TOTAL_GR_INFO_BYTES {
                let in_eng = pos % ENG_BYTES;
                let entry_idx = in_eng / 8;
                let word_off = in_eng % 8;
                if word_off < 4 {
                    (entry_idx as u32).to_le_bytes()[word_off]
                } else {
                    0
                }
            } else {
                0
            };
            out[i] = byte;
            i += 1;
        }
        out.len()
    }
}

/// Host backend implemented by either a mock (unit tests), `ControlNode` fallback,
/// or live PF `GspRpcSession` + VFIO DMA (`vgpu_ffi.rs`).
pub trait VgpuHostBackend {
    fn read_guest_mem(&mut self, gpa: u64, dst: &mut [u8]) -> Result<(), i32>;
    fn write_guest_mem(&mut self, gpa: u64, src: &[u8]) -> Result<(), i32>;
    fn read_guest_fbmem(&mut self, _bar2_off: u64, _dst: &mut [u8]) -> Result<(), i32> {
        Err(-19)
    }
    fn write_guest_fbmem(&mut self, _bar2_off: u64, _src: &[u8]) -> Result<(), i32> {
        Err(-19)
    }
    fn hw_bar0_read32(&mut self, _offset: u64) -> Option<u32> {
        None
    }
    fn hw_bar0_write32(&mut self, _offset: u64, _val: u32) {}
    fn inject_irq(&mut self, vector: u32);

    /// Called when a VF session is being retired (entering teardown or replaced by a new setup
    /// handshake) so the host backend cleanup owner can reclaim or reconcile VF-owned host RM/DMA
    /// state, including any completed backend operation whose RPC reply could not be delivered
    /// before retirement (`had_unpublished_reply == true`).
    fn on_session_retire(&mut self, _gfid: u32, _had_unpublished_reply: bool) {}

    fn set_guest_system_info(&mut self, _vgx_major: u32, _vgx_minor: u32, _os_type: u32) -> u32 {
        rpc_result::SUCCESS
    }

    fn set_guest_system_info_ext(
        &mut self,
        _domain: u32,
        _bus: u16,
        _device: u16,
        _grid_build_csp: u32,
        _clk_enum_style: u32,
    ) -> u32 {
        rpc_result::SUCCESS
    }

    fn get_static_data(
        &mut self,
        _profile: &VgpuStaticProfile,
        _offset: u32,
        _out: &mut [u8],
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn get_consolidated_gr_static_info(
        &mut self,
        profile: &VgpuStaticProfile,
        offset: u32,
        out: &mut [u8],
    ) -> u32 {
        profile.read_consolidated_gr_info(offset, out);
        rpc_result::SUCCESS
    }

    fn get_gsp_static_info(&mut self, _profile: &VgpuStaticProfile, _out: &mut [u8]) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn rm_alloc(
        &mut self,
        client: u32,
        parent: u32,
        object: u32,
        host_class: u32,
        params: &mut [u8],
    ) -> u32;

    fn rm_free(&mut self, client: u32, parent: u32, object: u32) -> u32;

    fn rm_control(&mut self, client: u32, object: u32, cmd: u32, params: &mut [u8]) -> u32;

    fn rm_dup_object(
        &mut self,
        client: u32,
        parent: u32,
        object: u32,
        client_src: u32,
        object_src: u32,
        flags: u32,
    ) -> u32;

    #[allow(clippy::too_many_arguments)]
    fn rm_map_memory_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _dma: u32,
        _memory: u32,
        _offset: u64,
        _length: u64,
        _flags: u32,
        _kind_override: u32,
        _dma_offset: &mut u64,
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    #[allow(clippy::too_many_arguments)]
    fn rm_unmap_memory_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _dma: u32,
        _memory: u32,
        _flags: u32,
        _dma_offset: u64,
        _size: u64,
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    #[allow(clippy::too_many_arguments)]
    fn rm_alloc_memory(
        &mut self,
        _client: u32,
        _device: u32,
        _memory: u32,
        _host_class: u32,
        _flags: u32,
        _pte_adjust: u32,
        _format: u32,
        _length: u64,
        _page_count: u32,
        _page_granularity: u32,
        _numa_node: i32,
        _idr: u32,
        _pte_bytes: &[u8],
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn rm_map_memory(&mut self, _payload: &mut [u8]) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn rm_unmap_memory(&mut self, _payload: &mut [u8]) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn rm_idle_channels(&mut self, _payload: &[u8]) -> u32 {
        rpc_result::SUCCESS
    }

    #[allow(clippy::too_many_arguments)]
    fn rm_alloc_channel_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _channel: u32,
        _host_class: u32,
        _flags: u32,
        _params_v1f_04: &mut [u8],
        _chid_out: &mut u32,
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn update_bar_pde(
        &mut self,
        _bar_type: u32,
        _entry_value: u64,
        _entry_level_shift: u64,
    ) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn set_sema_mem_validation_state(&mut self, _payload: &[u8]) -> u32 {
        rpc_result::SUCCESS
    }

    fn unloading_guest_driver(&mut self, _in_pm: bool, _gc6: bool, _new_level: u32) -> u32 {
        rpc_result::SUCCESS
    }

    fn invalidate_tlb(&mut self, _pdb_gpa: u64, _reg_val: u32) -> u32 {
        rpc_result::NOT_SUPPORTED
    }

    fn vgpu_hws_command(&mut self, _header: u32, _payload: u32) -> u32 {
        rpc_result::SUCCESS
    }
}

/// Statistics tracked per VF session for diagnostics & unit tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VgpuSessionStats {
    pub setup_handshakes: u32,
    pub rpc_calls: u32,
    pub rpc_errors: u32,
    pub irqs_injected: u32,
    pub last_rpc_function: u32,
    pub last_rpc_sequence: u32,
    pub last_rpc_result: u32,
    pub class_translations: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingRpcReply {
    request_id: u32,
    reply_len: usize,
    stat_func: u32,
    stat_seq: u32,
    status: u32,
}

/// Per-VF vGPU-GSP mediator state machine (`VGPU_GSP_CTRL_BUF_V1` v2 + raw `"VRPC"`).
pub struct VgpuSession {
    pub profile: VgpuStaticProfile,
    pub gfid: u32,
    pub scratch: [u32; bar0_reg::VF_MAILBOX_SCRATCH_COUNT],
    pub bar1_block: u32,
    pub bar2_block: u32,
    pub intr_top_en: u32,
    pub intr_leaf_en: [u32; 8],
    pub intr_leaf_pending: [u32; 8],
    pub mmu_fault_lo: [u32; 2],
    pub mmu_fault_hi: [u32; 2],
    pub mmu_fault_get: [u32; 2],
    pub mmu_fault_put: [u32; 2],
    pub mmu_fault_size: [u32; 2],
    pub mmu_invalidate_pdb: u32,
    pub mmu_invalidate_upper_pdb: u32,
    pub ctrl_buf_gpa: Option<u64>,
    pub response_buf_gpa: Option<u64>,
    pub msg_buf_gpa: Option<u64>,
    pub msg_buf_aperture: VgpuBufAperture,
    pub msg_buf_bar2_offset: u64,
    pub msg_buf_bytes: usize,
    pub shared_mem_gpa: Option<u64>,
    pub shared_mem_aperture: VgpuBufAperture,
    pub shared_mem_bar2_offset: u64,
    pub shared_mem_bytes: usize,
    pub event_buf_gpa: Option<u64>,
    pub event_buf_aperture: VgpuBufAperture,
    pub event_buf_bar2_offset: u64,
    pub event_buf_bytes: usize,
    pub put_event_buf: u32,
    pub negotiated_vgx_major: u32,
    pub negotiated_vgx_minor: u32,
    pub guest_os_type: u32,
    pub guest_domain: u32,
    pub guest_bus: u16,
    pub guest_device: u16,
    pub guest_grid_build_csp: u32,
    pub guest_clk_domain_enum_style: u32,
    pub timer_ns: u64,
    pub setup_complete: bool,
    /// Set as soon as teardown begins so RPC dispatch and event injection immediately stop
    /// accessing retiring guest buffers even if the teardown acknowledgement write fails.
    pub teardown_pending: bool,
    /// Cached `requestId` captured on the first successful teardown read so retries always
    /// acknowledge the original teardown request even if the guest mutates `ctrl_buf`.
    teardown_request_id: Option<u32>,
    pub hide_vf_on_first_boot1_read: bool,
    boot1_probe_read_done: bool,
    pub stats: VgpuSessionStats,
    pending_rpc_reply: Option<PendingRpcReply>,
    /// Set if an unpublished RPC reply was abandoned when a newer `requestId` arrived,
    /// so session retirement still reports `had_unpublished_reply = true` to the backend.
    had_abandoned_rpc_reply: bool,
    large_rpc_active: bool,
    large_rpc_hdr: RpcHeader,
    large_rpc_expected: usize,
    large_rpc_received: usize,
    large_rpc_next_seq: u32,
    /// Single scratch frame buffer (128 KiB max) kept in the session struct so stack frames
    /// stay far below `tools/check_kernel_module.py`'s 1,024-byte kernel limit.
    frame_buf: [u8; VGPU_MAX_RPC_FRAME_BYTES],
}

impl VgpuSession {
    /// Initializes an already zero-initialized `VgpuSession` in-place (avoids 4 KiB stack temporaries).
    pub fn init_in_place(&mut self, gfid: u32, profile: VgpuStaticProfile) {
        self.profile = profile;
        self.gfid = gfid;
        self.negotiated_vgx_major = VGX_MAJOR_VERSION_NUMBER_620;
        self.negotiated_vgx_minor = VGX_MINOR_VERSION_NUMBER_620;
        self.timer_ns = 0x0000_0001_0000_0000;
        self.setup_complete = false;
        self.teardown_pending = false;
        self.teardown_request_id = None;
        self.hide_vf_on_first_boot1_read = true;
        self.boot1_probe_read_done = false;
        self.pending_rpc_reply = None;
        self.had_abandoned_rpc_reply = false;
        self.large_rpc_active = false;
        self.large_rpc_hdr = RpcHeader::request(0, 0, 0, gfid);
    }

    pub const fn new(gfid: u32, profile: VgpuStaticProfile) -> Self {
        Self {
            profile,
            gfid,
            scratch: [0u32; bar0_reg::VF_MAILBOX_SCRATCH_COUNT],
            bar1_block: 0,
            bar2_block: 0,
            intr_top_en: 0,
            intr_leaf_en: [0u32; 8],
            intr_leaf_pending: [0u32; 8],
            mmu_fault_lo: [0u32; 2],
            mmu_fault_hi: [0u32; 2],
            mmu_fault_get: [0u32; 2],
            mmu_fault_put: [0u32; 2],
            mmu_fault_size: [0u32; 2],
            mmu_invalidate_pdb: 0,
            mmu_invalidate_upper_pdb: 0,
            ctrl_buf_gpa: None,
            response_buf_gpa: None,
            msg_buf_gpa: None,
            msg_buf_aperture: VgpuBufAperture::Invalid,
            msg_buf_bar2_offset: 0,
            msg_buf_bytes: 0,
            shared_mem_gpa: None,
            shared_mem_aperture: VgpuBufAperture::Invalid,
            shared_mem_bar2_offset: 0,
            shared_mem_bytes: 0,
            event_buf_gpa: None,
            event_buf_aperture: VgpuBufAperture::Invalid,
            event_buf_bar2_offset: 0,
            event_buf_bytes: 0,
            put_event_buf: 0,
            negotiated_vgx_major: VGX_MAJOR_VERSION_NUMBER_620,
            negotiated_vgx_minor: VGX_MINOR_VERSION_NUMBER_620,
            guest_os_type: 0,
            guest_domain: 0,
            guest_bus: 0,
            guest_device: 0,
            guest_grid_build_csp: 0,
            guest_clk_domain_enum_style: 0,
            timer_ns: 0x0000_0001_0000_0000,
            setup_complete: false,
            teardown_pending: false,
            teardown_request_id: None,
            hide_vf_on_first_boot1_read: false,
            boot1_probe_read_done: false,
            stats: VgpuSessionStats {
                setup_handshakes: 0,
                rpc_calls: 0,
                rpc_errors: 0,
                irqs_injected: 0,
                last_rpc_function: 0,
                last_rpc_sequence: 0,
                last_rpc_result: 0,
                class_translations: 0,
            },
            pending_rpc_reply: None,
            had_abandoned_rpc_reply: false,
            large_rpc_active: false,
            large_rpc_hdr: RpcHeader::request(0, 0, 0, gfid),
            large_rpc_expected: 0,
            large_rpc_received: 0,
            large_rpc_next_seq: 0,
            frame_buf: [0u8; VGPU_MAX_RPC_FRAME_BYTES],
        }
    }

    /// Returns `true` if a completed RPC reply is still awaiting guest acknowledgement.
    pub const fn has_pending_rpc_reply(&self) -> bool {
        self.pending_rpc_reply.is_some()
    }

    /// Assembles the 64-bit `VGPU_GSP_BUF_ADDR_V1` written across
    /// `NV_VIRTUAL_FUNCTION_PRIV_MAILBOX_SCRATCH(2/3)` (`0x2108/0x210c`).
    pub const fn ctrl_scratch_raw(&self) -> u64 {
        (self.scratch[2] as u64) | ((self.scratch[3] as u64) << 32)
    }

    /// Handles a trapped VF BAR0 read (32-bit aligned or 64-bit split).
    pub fn bar0_read32(&mut self, offset: u64) -> u32 {
        match offset {
            bar0_reg::PMC_BOOT_0 => self.profile.boot0,
            bar0_reg::PMC_BOOT_1 => {
                if self.hide_vf_on_first_boot1_read && !self.boot1_probe_read_done {
                    self.boot1_probe_read_done = true;
                    0
                } else {
                    self.profile.boot1
                }
            }
            bar0_reg::PMC_BOOT_42 => self.profile.boot42,
            bar0_reg::VF_BAR1_BLOCK => self.bar1_block,
            bar0_reg::VF_BAR2_BLOCK => self.bar2_block,
            bar0_reg::VF_BIND_STATUS => 0, // Always idle (BAR1_PENDING=0, BAR2_PENDING=0)
            bar0_reg::VF_CPU_INTR_TOP => {
                let mut top = 0u32;
                let mut i = 0usize;
                while i < 8 {
                    if (self.intr_leaf_pending[i] & self.intr_leaf_en[i]) != 0 {
                        top |= 1u32 << (i / 2);
                    }
                    i += 1;
                }
                top
            }
            bar0_reg::VF_CPU_INTR_TOP_EN_SET | bar0_reg::VF_CPU_INTR_TOP_EN_CLEAR => {
                self.intr_top_en
            }
            o if (bar0_reg::VF_CPU_INTR_LEAF_BASE..bar0_reg::VF_CPU_INTR_LEAF_END).contains(&o) => {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_BASE) / 4) as usize;
                self.intr_leaf_pending[idx]
            }
            o if (bar0_reg::VF_CPU_INTR_LEAF_EN_SET_BASE
                ..bar0_reg::VF_CPU_INTR_LEAF_EN_SET_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_EN_SET_BASE) / 4) as usize;
                self.intr_leaf_en[idx]
            }
            o if (bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_BASE
                ..bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_BASE) / 4) as usize;
                self.intr_leaf_en[idx]
            }
            o if (bar0_reg::VF_MAILBOX_SCRATCH_BASE..bar0_reg::VF_MAILBOX_SCRATCH_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_MAILBOX_SCRATCH_BASE) / 4) as usize;
                self.scratch[idx]
            }
            bar0_reg::VF_TIMER => {
                self.timer_ns = self.timer_ns.wrapping_add(1024);
                (self.timer_ns >> 10) as u32
            }
            bar0_reg::VF_MMU_FAULT_BUFFER_LO_0 => self.mmu_fault_lo[0],
            bar0_reg::VF_MMU_FAULT_BUFFER_HI_0 => self.mmu_fault_hi[0],
            bar0_reg::VF_MMU_FAULT_BUFFER_GET_0 => self.mmu_fault_get[0],
            bar0_reg::VF_MMU_FAULT_BUFFER_PUT_0 => self.mmu_fault_put[0],
            bar0_reg::VF_MMU_FAULT_BUFFER_SIZE_0 => self.mmu_fault_size[0],
            bar0_reg::VF_MMU_FAULT_BUFFER_LO_1 => self.mmu_fault_lo[1],
            bar0_reg::VF_MMU_FAULT_BUFFER_HI_1 => self.mmu_fault_hi[1],
            bar0_reg::VF_MMU_FAULT_BUFFER_GET_1 => self.mmu_fault_get[1],
            bar0_reg::VF_MMU_FAULT_BUFFER_PUT_1 => self.mmu_fault_put[1],
            bar0_reg::VF_MMU_FAULT_BUFFER_SIZE_1 => self.mmu_fault_size[1],
            bar0_reg::VF_MMU_FAULT_ADDR_LO
            | bar0_reg::VF_MMU_FAULT_ADDR_HI
            | bar0_reg::VF_MMU_FAULT_INST_LO
            | bar0_reg::VF_MMU_FAULT_INST_HI
            | bar0_reg::VF_MMU_FAULT_INFO => 0,
            bar0_reg::VF_MMU_INVALIDATE_PDB => self.mmu_invalidate_pdb,
            bar0_reg::VF_MMU_INVALIDATE_UPPER_PDB => self.mmu_invalidate_upper_pdb,
            bar0_reg::VF_MMU_INVALIDATE => 0,
            bar0_reg::VF_USERMODE_TIME_0 => {
                self.timer_ns = self.timer_ns.wrapping_add(1000);
                self.timer_ns as u32
            }
            bar0_reg::VF_USERMODE_TIME_1 => (self.timer_ns >> 32) as u32,
            bar0_reg::VF_USERMODE_ERR_CONT => 0,
            _ => 0,
        }
    }

    /// Handles a trapped VF BAR0 read, forwarding hardware BAR/MMU status registers when attached.
    pub fn bar0_read32_with_backend<B: VgpuHostBackend>(
        &mut self,
        offset: u64,
        backend: &mut B,
    ) -> u32 {
        match offset {
            bar0_reg::VF_BAR1_BLOCK
            | bar0_reg::VF_BAR2_BLOCK
            | bar0_reg::VF_BIND_STATUS
            | bar0_reg::VF_MMU_INVALIDATE_PDB
            | bar0_reg::VF_MMU_INVALIDATE_UPPER_PDB
            | bar0_reg::VF_MMU_INVALIDATE
            | bar0_reg::VF_USERMODE_TIME_0
            | bar0_reg::VF_USERMODE_TIME_1
            | bar0_reg::VF_USERMODE_DOORBELL
            | bar0_reg::VF_USERMODE_ERR_CONT => {
                if let Some(hw) = backend.hw_bar0_read32(offset) {
                    return hw;
                }
            }
            _ => {}
        }
        self.bar0_read32(offset)
    }

    /// Handles a trapped VF BAR0 32-bit write, triggering setup / RPC / HWS on doorbell writes.
    pub fn bar0_write32<B: VgpuHostBackend>(
        &mut self,
        offset: u64,
        val: u32,
        backend: &mut B,
    ) -> Result<(), i32> {
        match offset {
            bar0_reg::VF_BAR1_BLOCK => {
                self.bar1_block = val;
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_BAR2_BLOCK => {
                self.bar2_block = val;
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_L2_SYSMEM_INVALIDATE | bar0_reg::VF_L2_PEERMEM_INVALIDATE => {
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_CPU_INTR_TOP_EN_SET => self.intr_top_en |= val,
            bar0_reg::VF_CPU_INTR_TOP_EN_CLEAR => self.intr_top_en &= !val,
            o if (bar0_reg::VF_CPU_INTR_LEAF_BASE..bar0_reg::VF_CPU_INTR_LEAF_END).contains(&o) => {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_BASE) / 4) as usize;
                // Write-1-to-clear semantics
                self.intr_leaf_pending[idx] &= !val;
            }
            o if (bar0_reg::VF_CPU_INTR_LEAF_EN_SET_BASE
                ..bar0_reg::VF_CPU_INTR_LEAF_EN_SET_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_EN_SET_BASE) / 4) as usize;
                self.intr_leaf_en[idx] |= val;
            }
            o if (bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_BASE
                ..bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_CPU_INTR_LEAF_EN_CLEAR_BASE) / 4) as usize;
                self.intr_leaf_en[idx] &= !val;
            }
            bar0_reg::VF_CPU_INTR_LEAF_TRIGGER => {
                let leaf = ((val >> 5) & 0x7) as usize;
                let bit = val & 0x1f;
                self.intr_leaf_pending[leaf] |= 1u32 << bit;
                backend.inject_irq(0);
                self.stats.irqs_injected = self.stats.irqs_injected.saturating_add(1);
            }
            o if (bar0_reg::VF_MAILBOX_SCRATCH_BASE..bar0_reg::VF_MAILBOX_SCRATCH_END)
                .contains(&o) =>
            {
                let idx = ((o - bar0_reg::VF_MAILBOX_SCRATCH_BASE) / 4) as usize;
                self.scratch[idx] = val;
            }
            bar0_reg::VF_DOORBELL => {
                self.handle_doorbell(val, backend)?;
            }
            bar0_reg::VF_MMU_FAULT_BUFFER_LO_0 => self.mmu_fault_lo[0] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_HI_0 => self.mmu_fault_hi[0] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_GET_0 => self.mmu_fault_get[0] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_PUT_0 => self.mmu_fault_put[0] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_SIZE_0 => {
                // SET_DEFAULT (bit 30) populates _VAL (19:0) with default entry count (0x80 = 4 KiB).
                if (val & (1 << 30)) != 0 {
                    self.mmu_fault_size[0] = (val & !(0x000f_ffff | (1 << 30))) | 0x80;
                } else {
                    self.mmu_fault_size[0] = val;
                }
            }
            bar0_reg::VF_MMU_FAULT_BUFFER_LO_1 => self.mmu_fault_lo[1] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_HI_1 => self.mmu_fault_hi[1] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_GET_1 => self.mmu_fault_get[1] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_PUT_1 => self.mmu_fault_put[1] = val,
            bar0_reg::VF_MMU_FAULT_BUFFER_SIZE_1 => {
                if (val & (1 << 30)) != 0 {
                    self.mmu_fault_size[1] = (val & !(0x000f_ffff | (1 << 30))) | 0x80;
                } else {
                    self.mmu_fault_size[1] = val;
                }
            }
            bar0_reg::VF_MMU_INVALIDATE_PDB => {
                self.mmu_invalidate_pdb = val;
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_MMU_INVALIDATE_UPPER_PDB => {
                self.mmu_invalidate_upper_pdb = val;
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_MMU_INVALIDATE => {
                backend.hw_bar0_write32(offset, val);
            }
            bar0_reg::VF_USERMODE_DOORBELL => {
                backend.hw_bar0_write32(offset, val);
            }
            _ => {}
        }
        Ok(())
    }

    /// Services `NV_VIRTUAL_FUNCTION_PRIV_DOORBELL` (`0x2200`) writes.
    pub fn handle_doorbell<B: VgpuHostBackend>(
        &mut self,
        token: u32,
        backend: &mut B,
    ) -> Result<(), i32> {
        match token {
            doorbell_handle::VF_RPC_SETUP => self.service_setup_doorbell(backend),
            doorbell_handle::VF_RPC_MESSAGE => self.service_message_doorbell(backend),
            doorbell_handle::VF_VGPU_HWS => {
                let hdr = self.scratch[4];
                let payload = self.scratch[5];
                let st = backend.vgpu_hws_command(hdr, payload);
                self.scratch[5] = st;
                // Mark HEADER.STATUS = DONE (2 at bits 26:25)
                self.scratch[4] = (hdr & !(0x3 << 25)) | (0x2 << 25);
                Ok(())
            }
            doorbell_handle::SERVICE_LOCKLESS_OP => Ok(()),
            _ => Ok(()),
        }
    }

    fn raise_vf_irq<B: VgpuHostBackend>(&mut self, leaf: usize, bit_mask: u32, backend: &mut B) {
        if leaf < self.intr_leaf_pending.len() {
            self.intr_leaf_pending[leaf] |= bit_mask;
        }
        backend.inject_irq(0);
        self.stats.irqs_injected = self.stats.irqs_injected.saturating_add(1);
    }

    /// Latches an arbitrary GPU interrupt vector in `VF_CPU_INTR_LEAF(i)` and injects virtual IRQ 0.
    pub fn inject_hw_vector<B: VgpuHostBackend>(&mut self, vector: u32, backend: &mut B) {
        let leaf = ((vector / 32) as usize).min(self.intr_leaf_pending.len() - 1);
        let bit = 1u32 << (vector % 32);
        self.raise_vf_irq(leaf, bit, backend);
    }

    /// Writes a `VGPU_EVENT_BUF_ENTRY` into `eventBuf` (SYSMEM or FBMEM), advances `putEventBuf`
    /// in `responseBuf`, latches `VF_CPU_DOORBELL_VECTOR` (leaf 4 bit 1), and raises IRQ 0.
    ///
    /// Uses the raw ring's logical capacity (`min(event_buf_bytes / 40, 102)` when
    /// `enabled_gsp_caps = 0`, matching NVIDIA 620.73.04 `vgpu_events.c`), checks the guest's
    /// `getEventBuf` cursor before enqueueing (returning `-EAGAIN` / `-11` when full), and
    /// advances `self.put_event_buf` only after `responseBuf.putEventBuf` is written.
    pub fn inject_vgpu_event<B: VgpuHostBackend>(
        &mut self,
        entry: &VgpuEventBufEntry,
        backend: &mut B,
    ) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        let ctrl_gpa = self.ctrl_buf_gpa.ok_or(-19)?;
        let resp_gpa = self.response_buf_gpa.ok_or(-19)?;
        if self.event_buf_aperture == VgpuBufAperture::Invalid
            || self.event_buf_bytes < VgpuEventBufEntry::WIRE_BYTES
        {
            return Err(-19);
        }
        let buf_entries = (self.event_buf_bytes / VgpuEventBufEntry::WIRE_BYTES) as u32;
        let max_entries = buf_entries.min(VGPU_RAW_EVENT_RING_MAX_ENTRIES);
        if max_entries < 2 {
            return Err(-22);
        }
        let mut get_bytes = [0u8; 4];
        backend.read_guest_mem(ctrl_gpa + 0x48, &mut get_bytes)?;
        let get_idx = rd_u32(&get_bytes, 0);
        if get_idx >= max_entries {
            return Err(-22);
        }
        let cur_idx = self.put_event_buf % max_entries;
        let next_put = (cur_idx + 1) % max_entries;
        if next_put == get_idx {
            // Ring is full; do not overwrite unread entries or collide PUT with GET.
            return Err(-11);
        }
        let mut raw = [0u8; VgpuEventBufEntry::WIRE_BYTES];
        entry.encode(&mut raw).map_err(|_| -22)?;
        Self::write_buf_at(
            self.event_buf_aperture,
            self.event_buf_gpa,
            self.event_buf_bar2_offset,
            self.event_buf_bytes,
            backend,
            u64::from(cur_idx) * (VgpuEventBufEntry::WIRE_BYTES as u64),
            &raw,
        )?;
        let mut put_bytes = [0u8; 4];
        wr_u32(&mut put_bytes, 0, next_put);
        backend.write_guest_mem(resp_gpa + 0x04, &put_bytes)?;
        self.put_event_buf = next_put;
        self.raise_vf_irq(VF_CPU_DOORBELL_LEAF, VF_CPU_DOORBELL_BIT, backend);
        Ok(())
    }

    pub fn read_shared_mem_at<B: VgpuHostBackend>(
        &self,
        backend: &mut B,
        off: u64,
        dst: &mut [u8],
    ) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        Self::read_buf_at(
            self.shared_mem_aperture,
            self.shared_mem_gpa,
            self.shared_mem_bar2_offset,
            self.shared_mem_bytes,
            backend,
            off,
            dst,
        )
    }

    pub fn write_shared_mem_at<B: VgpuHostBackend>(
        &self,
        backend: &mut B,
        off: u64,
        src: &[u8],
    ) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        Self::write_buf_at(
            self.shared_mem_aperture,
            self.shared_mem_gpa,
            self.shared_mem_bar2_offset,
            self.shared_mem_bytes,
            backend,
            off,
            src,
        )
    }

    pub fn read_event_buf_at<B: VgpuHostBackend>(
        &self,
        backend: &mut B,
        off: u64,
        dst: &mut [u8],
    ) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        Self::read_buf_at(
            self.event_buf_aperture,
            self.event_buf_gpa,
            self.event_buf_bar2_offset,
            self.event_buf_bytes,
            backend,
            off,
            dst,
        )
    }

    pub fn write_event_buf_at<B: VgpuHostBackend>(
        &self,
        backend: &mut B,
        off: u64,
        src: &[u8],
    ) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        Self::write_buf_at(
            self.event_buf_aperture,
            self.event_buf_gpa,
            self.event_buf_bar2_offset,
            self.event_buf_bytes,
            backend,
            off,
            src,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn buf_ranges_overlap(
        ap_a: VgpuBufAperture,
        gpa_a: Option<u64>,
        bar2_a: u64,
        len_a: usize,
        ap_b: VgpuBufAperture,
        gpa_b: Option<u64>,
        bar2_b: u64,
        len_b: usize,
    ) -> Result<bool, i32> {
        if ap_a == VgpuBufAperture::Invalid || ap_a != ap_b || len_a == 0 || len_b == 0 {
            return Ok(false);
        }
        let (base_a, base_b) = match ap_a {
            VgpuBufAperture::Sysmem => (gpa_a.ok_or(-22)?, gpa_b.ok_or(-22)?),
            VgpuBufAperture::Fbmem => (bar2_a, bar2_b),
            VgpuBufAperture::Invalid => return Ok(false),
        };
        let end_a = base_a.checked_add(len_a as u64).ok_or(-22)?;
        let end_b = base_b.checked_add(len_b as u64).ok_or(-22)?;
        Ok(base_a < end_b && base_b < end_a)
    }

    fn service_setup_doorbell<B: VgpuHostBackend>(&mut self, backend: &mut B) -> Result<(), i32> {
        let ctrl_info = VgpuGspBufAddr {
            raw_addr: self.ctrl_scratch_raw(),
            bar2_offset: 0,
        };
        if !ctrl_info.is_valid() {
            // Guest RM sends VALIDITY_INVALID on teardown (`_vgpuGspTeardownCommunicationWithPlugin`).
            // Immediately fence RPC dispatch and event injection via `teardown_pending = true` and
            // `setup_complete = false` so retiring guest buffers cannot be used for new work even if
            // reading `requestId` or writing the teardown acknowledgement fails; keep ctrl/response
            // GPAs and the captured teardown `requestId` only until the acknowledgement is delivered.
            let had_unpublished = self.pending_rpc_reply.is_some() || self.had_abandoned_rpc_reply;
            let retiring_session =
                !self.teardown_pending && (self.setup_complete || had_unpublished);
            self.teardown_pending = true;
            self.setup_complete = false;
            self.large_rpc_active = false;
            self.pending_rpc_reply = None;
            self.had_abandoned_rpc_reply = false;
            if retiring_session {
                backend.on_session_retire(self.gfid, had_unpublished);
            }

            let had_resp = if let Some(resp_gpa) = self.response_buf_gpa {
                let req_id = if let Some(saved_id) = self.teardown_request_id {
                    saved_id
                } else if let Some(ctrl_gpa) = self.ctrl_buf_gpa {
                    let mut hdr = [0u8; 0x80];
                    backend.read_guest_mem(ctrl_gpa, &mut hdr)?;
                    let id = rd_u32(&hdr, 0x004);
                    self.teardown_request_id = Some(id);
                    id
                } else {
                    0
                };
                let resp = VgpuGspResponseBuf {
                    response_id: req_id,
                    enabled_gsp_caps: 0,
                    ..VgpuGspResponseBuf::default()
                };
                let mut rbuf = [0u8; VgpuGspResponseBuf::WIRE_HEADER_BYTES];
                resp.encode_header(&mut rbuf).map_err(|_| -22)?;
                backend.write_guest_mem(resp_gpa, &rbuf)?;
                true
            } else {
                false
            };

            self.teardown_pending = false;
            self.teardown_request_id = None;
            self.boot1_probe_read_done = false;
            self.ctrl_buf_gpa = None;
            self.response_buf_gpa = None;
            self.msg_buf_aperture = VgpuBufAperture::Invalid;
            self.msg_buf_gpa = None;
            self.msg_buf_bar2_offset = 0;
            self.msg_buf_bytes = 0;
            self.shared_mem_aperture = VgpuBufAperture::Invalid;
            self.shared_mem_gpa = None;
            self.shared_mem_bar2_offset = 0;
            self.shared_mem_bytes = 0;
            self.event_buf_aperture = VgpuBufAperture::Invalid;
            self.event_buf_gpa = None;
            self.event_buf_bar2_offset = 0;
            self.event_buf_bytes = 0;
            self.put_event_buf = 0;
            if had_resp {
                self.raise_vf_irq(VF_CPU_DOORBELL_LEAF, VF_CPU_DOORBELL_BIT, backend);
            }
            return Ok(());
        }

        if self.teardown_pending {
            // Do not allow a replacement setup to overwrite old ctrl/response GPAs
            // before the pending teardown acknowledgement has been delivered.
            return Err(-16);
        }

        let Some(ctrl_gpa) = ctrl_info.gpa() else {
            return Err(-22);
        };
        let mut ctrl_hdr = [0u8; 0x80];
        backend.read_guest_mem(ctrl_gpa, &mut ctrl_hdr)?;
        let ctrl = VgpuGspCtrlBuf::decode(&ctrl_hdr).map_err(|_| -22)?;

        if ctrl.version != VGPU_GSP_CTRL_BUF_V1_VERSION
            && ctrl.version != VGPU_GSP_CTRL_BUF_V2_VERSION
        {
            return Err(-22);
        }

        let Some(resp_gpa) = ctrl.response_buf.gpa() else {
            return Err(-22);
        };
        if !ctrl.msg_buf.is_valid() {
            return Err(-22);
        }
        let msg_ap = ctrl.msg_buf.aperture();
        if msg_ap == VgpuBufAperture::Invalid {
            return Err(-22);
        }

        // Stage the replacement setup locally and write the acknowledgement header BEFORE
        // replacing any existing active session buffers or continuation state.
        let new_msg_bytes = ctrl.msg_buf.size().bytes();
        if new_msg_bytes < RPC_HEADER_BYTES {
            return Err(-22);
        }
        let new_shared_ap = if ctrl.shared_mem.is_valid() {
            ctrl.shared_mem.aperture()
        } else {
            VgpuBufAperture::Invalid
        };
        let new_shared_bytes = if ctrl.shared_mem.is_valid() {
            ctrl.shared_mem.size().bytes()
        } else {
            0
        };
        let new_event_ap = if ctrl.event_buf.is_valid() {
            ctrl.event_buf.aperture()
        } else {
            VgpuBufAperture::Invalid
        };
        let new_event_bytes = if ctrl.event_buf.is_valid() {
            ctrl.event_buf.size().bytes()
        } else {
            0
        };

        // Reject any pairwise overlap among the guest control, response, message,
        // shared-memory, and event buffers within the same aperture so event, response,
        // or shared-memory writes cannot corrupt RPC frames or response headers.
        let ctrl_bytes = ctrl_info.size().bytes().max(0x80);
        let resp_bytes = ctrl
            .response_buf
            .size()
            .bytes()
            .max(VgpuGspResponseBuf::WIRE_HEADER_BYTES);
        let bufs = [
            (VgpuBufAperture::Sysmem, Some(ctrl_gpa), 0u64, ctrl_bytes),
            (VgpuBufAperture::Sysmem, Some(resp_gpa), 0u64, resp_bytes),
            (
                msg_ap,
                ctrl.msg_buf.gpa(),
                ctrl.msg_buf.bar2_offset,
                new_msg_bytes,
            ),
            (
                new_shared_ap,
                ctrl.shared_mem.gpa(),
                ctrl.shared_mem.bar2_offset,
                new_shared_bytes,
            ),
            (
                new_event_ap,
                ctrl.event_buf.gpa(),
                ctrl.event_buf.bar2_offset,
                new_event_bytes,
            ),
        ];
        for i in 0..bufs.len() {
            for j in (i + 1)..bufs.len() {
                if Self::buf_ranges_overlap(
                    bufs[i].0, bufs[i].1, bufs[i].2, bufs[i].3, bufs[j].0, bufs[j].1, bufs[j].2,
                    bufs[j].3,
                )? {
                    return Err(-22);
                }
            }
        }

        // Publish `VGPU_GSP_RESPONSE_BUF_V1` with `enabledGspCaps = 0` so guest RM keeps raw
        // 32-byte `"VRPC"` framing at `msgBuf + 0` (no MCTP wrapping).
        let resp = VgpuGspResponseBuf {
            response_id: ctrl.request_id,
            put_event_buf: 0,
            host_ecc_status: 0,
            usm_type: 0,
            enabled_gsp_caps: 0,
            ..VgpuGspResponseBuf::default()
        };
        let mut resp_bytes = [0u8; VgpuGspResponseBuf::WIRE_HEADER_BYTES];
        resp.encode_header(&mut resp_bytes).map_err(|_| -22)?;
        backend.write_guest_mem(resp_gpa, &resp_bytes)?;

        // Notify the host backend before discarding any prior active session or unpublished reply.
        let had_unpublished = self.pending_rpc_reply.is_some() || self.had_abandoned_rpc_reply;
        if self.setup_complete || had_unpublished {
            backend.on_session_retire(self.gfid, had_unpublished);
        }

        // Commit the acknowledged setup before raising the IRQ.
        self.ctrl_buf_gpa = Some(ctrl_gpa);
        self.response_buf_gpa = Some(resp_gpa);
        self.msg_buf_aperture = msg_ap;
        self.msg_buf_bar2_offset = ctrl.msg_buf.bar2_offset;
        self.msg_buf_gpa = ctrl.msg_buf.gpa();
        self.msg_buf_bytes = new_msg_bytes;
        self.shared_mem_aperture = new_shared_ap;
        self.shared_mem_bar2_offset = ctrl.shared_mem.bar2_offset;
        self.shared_mem_gpa = ctrl.shared_mem.gpa();
        self.shared_mem_bytes = new_shared_bytes;
        self.event_buf_aperture = new_event_ap;
        self.event_buf_bar2_offset = ctrl.event_buf.bar2_offset;
        self.event_buf_gpa = ctrl.event_buf.gpa();
        self.event_buf_bytes = new_event_bytes;
        self.put_event_buf = 0;
        self.guest_os_type = ctrl.guest_os_type;
        self.large_rpc_active = false;
        self.pending_rpc_reply = None;
        self.had_abandoned_rpc_reply = false;
        self.teardown_pending = false;
        self.teardown_request_id = None;
        self.setup_complete = true;
        self.stats.setup_handshakes = self.stats.setup_handshakes.saturating_add(1);
        self.raise_vf_irq(VF_CPU_DOORBELL_LEAF, VF_CPU_DOORBELL_BIT, backend);
        Ok(())
    }

    fn check_buf_range(buf_bytes: usize, off: u64, len: usize) -> Result<(), i32> {
        let off_usize = usize::try_from(off).map_err(|_| -22)?;
        let end = off_usize.checked_add(len).ok_or(-22)?;
        if end > buf_bytes {
            return Err(-22);
        }
        Ok(())
    }

    fn read_buf_at<B: VgpuHostBackend>(
        ap: VgpuBufAperture,
        gpa: Option<u64>,
        bar2_off: u64,
        buf_bytes: usize,
        backend: &mut B,
        off: u64,
        dst: &mut [u8],
    ) -> Result<(), i32> {
        match Self::buf_addr(ap, gpa, bar2_off, buf_bytes, off, dst.len())? {
            (VgpuBufAperture::Sysmem, addr) => backend.read_guest_mem(addr, dst),
            (_, addr) => backend.read_guest_fbmem(addr, dst),
        }
    }

    /// Where [`Self::read_buf_at`] / [`Self::write_buf_at`] access `len` bytes at `off`: the range is checked
    /// against `buf_bytes`, then resolved in guest system memory (`gpa`, -19 without one) or the guest's BAR2
    /// framebuffer window (`bar2_off`); -22 when the address or its end overflows, -19 for an invalid aperture.
    fn buf_addr(
        ap: VgpuBufAperture,
        gpa: Option<u64>,
        bar2_off: u64,
        buf_bytes: usize,
        off: u64,
        len: usize,
    ) -> Result<(VgpuBufAperture, u64), i32> {
        Self::check_buf_range(buf_bytes, off, len)?;
        let len_u64 = u64::try_from(len).map_err(|_| -22)?;
        let base = match ap {
            VgpuBufAperture::Sysmem => gpa.ok_or(-19)?,
            VgpuBufAperture::Fbmem => bar2_off,
            VgpuBufAperture::Invalid => return Err(-19),
        };
        let addr = base.checked_add(off).ok_or(-22)?;
        let _ = addr.checked_add(len_u64).ok_or(-22)?;
        Ok((ap, addr))
    }

    fn write_buf_at<B: VgpuHostBackend>(
        ap: VgpuBufAperture,
        gpa: Option<u64>,
        bar2_off: u64,
        buf_bytes: usize,
        backend: &mut B,
        off: u64,
        src: &[u8],
    ) -> Result<(), i32> {
        match Self::buf_addr(ap, gpa, bar2_off, buf_bytes, off, src.len())? {
            (VgpuBufAperture::Sysmem, addr) => backend.write_guest_mem(addr, src),
            (_, addr) => backend.write_guest_fbmem(addr, src),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_buf_matches_saved_reply<B: VgpuHostBackend>(
        &self,
        msg_ap: VgpuBufAperture,
        msg_gpa: Option<u64>,
        msg_bar2_off: u64,
        msg_buf_bytes: usize,
        backend: &mut B,
        reply_len: usize,
    ) -> bool {
        if reply_len == 0 || reply_len > self.frame_buf.len() || reply_len > msg_buf_bytes {
            return false;
        }
        let mut chunk = [0u8; 64];
        let mut off = 0usize;
        while off < reply_len {
            let n = (reply_len - off).min(chunk.len());
            if Self::read_buf_at(
                msg_ap,
                msg_gpa,
                msg_bar2_off,
                msg_buf_bytes,
                backend,
                off as u64,
                &mut chunk[..n],
            )
            .is_err()
            {
                return false;
            }
            if chunk[..n] != self.frame_buf[off..off + n] {
                return false;
            }
            off += n;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_pending_rpc_reply<B: VgpuHostBackend>(
        &mut self,
        backend: &mut B,
        msg_ap: VgpuBufAperture,
        msg_gpa: Option<u64>,
        msg_bar2_off: u64,
        msg_buf_bytes: usize,
        resp_gpa: u64,
    ) -> Result<(), i32> {
        let Some(pending) = self.pending_rpc_reply else {
            return Ok(());
        };
        // Rewrite the authoritative saved reply frame to `msgBuf` before publishing
        // `responseId` so any intermediate mutation during a retry window is repaired.
        // If `msgBuf` is no longer writable, allow publishing `responseId` ONLY when a
        // bounded readback confirms the entire saved reply is already intact in `msgBuf`.
        if let Err(write_err) = Self::write_buf_at(
            msg_ap,
            msg_gpa,
            msg_bar2_off,
            msg_buf_bytes,
            backend,
            0,
            &self.frame_buf[..pending.reply_len],
        ) {
            if !self.verify_buf_matches_saved_reply(
                msg_ap,
                msg_gpa,
                msg_bar2_off,
                msg_buf_bytes,
                backend,
                pending.reply_len,
            ) {
                return Err(write_err);
            }
        }
        let mut resp_id_bytes = [0u8; 4];
        wr_u32(&mut resp_id_bytes, 0, pending.request_id);
        backend.write_guest_mem(resp_gpa, &resp_id_bytes)?;
        self.pending_rpc_reply = None;
        self.raise_vf_irq(VF_CPU_DOORBELL_LEAF, VF_CPU_DOORBELL_BIT, backend);
        self.stats.rpc_calls = self.stats.rpc_calls.saturating_add(1);
        self.stats.last_rpc_function = pending.stat_func;
        self.stats.last_rpc_sequence = pending.stat_seq;
        self.stats.last_rpc_result = pending.status;
        if pending.status != rpc_result::SUCCESS {
            self.stats.rpc_errors = self.stats.rpc_errors.saturating_add(1);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_rpc_error_and_ack<B: VgpuHostBackend>(
        &mut self,
        backend: &mut B,
        msg_ap: VgpuBufAperture,
        msg_gpa: Option<u64>,
        msg_bar2_off: u64,
        msg_buf_bytes: usize,
        resp_gpa: u64,
        request_id: u32,
        mut err_hdr: RpcHeader,
        stat_func: u32,
        stat_seq: u32,
        status: u32,
    ) -> Result<(), i32> {
        err_hdr.length = RPC_HEADER_BYTES as u32;
        err_hdr.rpc_result = status;
        err_hdr.rpc_result_private = status;
        err_hdr
            .encode(&mut self.frame_buf[..RPC_HEADER_BYTES])
            .map_err(|_| -22)?;
        self.pending_rpc_reply = Some(PendingRpcReply {
            request_id,
            reply_len: RPC_HEADER_BYTES,
            stat_func,
            stat_seq,
            status,
        });
        self.publish_pending_rpc_reply(
            backend,
            msg_ap,
            msg_gpa,
            msg_bar2_off,
            msg_buf_bytes,
            resp_gpa,
        )
    }

    fn service_message_doorbell<B: VgpuHostBackend>(&mut self, backend: &mut B) -> Result<(), i32> {
        if self.teardown_pending || !self.setup_complete {
            return Err(-19);
        }
        let Some(ctrl_gpa) = self.ctrl_buf_gpa else {
            return Err(-19);
        };
        let Some(resp_gpa) = self.response_buf_gpa else {
            return Err(-19);
        };
        let msg_ap = self.msg_buf_aperture;
        let msg_gpa = self.msg_buf_gpa;
        let msg_bar2_off = self.msg_buf_bar2_offset;
        let msg_buf_bytes = self.msg_buf_bytes;
        if msg_ap == VgpuBufAperture::Invalid || msg_buf_bytes < RPC_HEADER_BYTES {
            return Err(-19);
        }

        // Read requestId from VGPU_GSP_CTRL_BUF_V1.
        let mut ctrl_hdr = [0u8; 16];
        backend.read_guest_mem(ctrl_gpa, &mut ctrl_hdr)?;
        let request_id = rd_u32(&ctrl_hdr, 0x04);

        if let Some(pending) = self.pending_rpc_reply {
            if pending.request_id == request_id {
                return self.publish_pending_rpc_reply(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                );
            }
            // A different requestId indicates a genuinely new request; record that a
            // completed reply was abandoned for this session, clear stale pending state,
            // and run normal frame validation and dispatch.
            self.had_abandoned_rpc_reply = true;
            self.pending_rpc_reply = None;
        }

        // Read the raw 32-byte "VRPC" header at msgBuf + 0.
        let mut hdr_bytes = [0u8; RPC_HEADER_BYTES];
        Self::read_buf_at(
            msg_ap,
            msg_gpa,
            msg_bar2_off,
            msg_buf_bytes,
            backend,
            0,
            &mut hdr_bytes,
        )?;
        let mut rpc = match RpcHeader::decode(&hdr_bytes) {
            Ok(h) => h,
            Err(_) => {
                self.large_rpc_active = false;
                let raw_w0 = rd_u32(&hdr_bytes, 0);
                let raw_w1 = rd_u32(&hdr_bytes, 4);
                let err_hdr = RpcHeader::request(0, 0, 0, self.gfid);
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    err_hdr,
                    raw_w0,
                    raw_w1,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            }
        };

        if rpc.function == vgpu_func::CONTINUATION_RECORD {
            if !self.large_rpc_active || rpc.sequence != self.large_rpc_next_seq {
                self.large_rpc_active = false;
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    rpc,
                    rpc.function,
                    rpc.sequence,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            }

            let rpc_len = rpc.length as usize;
            let remaining = self
                .large_rpc_expected
                .saturating_sub(self.large_rpc_received);
            if rpc_len < RPC_HEADER_BYTES || rpc_len > msg_buf_bytes {
                self.large_rpc_active = false;
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    rpc,
                    rpc.function,
                    rpc.sequence,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            }
            let chunk_len = rpc_len - RPC_HEADER_BYTES;
            if chunk_len > remaining
                || self
                    .large_rpc_received
                    .checked_add(chunk_len)
                    .is_none_or(|end| end > self.frame_buf.len())
            {
                self.large_rpc_active = false;
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    rpc,
                    rpc.function,
                    rpc.sequence,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            }
            if chunk_len > 0 {
                Self::read_buf_at(
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    backend,
                    RPC_HEADER_BYTES as u64,
                    &mut self.frame_buf
                        [self.large_rpc_received..self.large_rpc_received + chunk_len],
                )?;
            }
            self.large_rpc_received += chunk_len;
            self.large_rpc_next_seq = self.large_rpc_next_seq.wrapping_add(1);

            if self.large_rpc_received < self.large_rpc_expected {
                // Wait for subsequent CONTINUATION_RECORD chunks before dispatching.
                return Ok(());
            }

            self.large_rpc_active = false;
            let mut primary_hdr = self.large_rpc_hdr;
            let payload_len = self.large_rpc_received.saturating_sub(RPC_HEADER_BYTES);
            let status = self.dispatch_vrpc(&mut primary_hdr, payload_len, backend);

            primary_hdr.rpc_result = status;
            if primary_hdr.rpc_result_private == rpc_result::RPC_PENDING {
                primary_hdr.rpc_result_private = status;
            }
            // Write the full reassembled reply contiguously into `msgBuf` (up to negotiated
            // `msg_buf_bytes`) so bidirectional fragmented RPCs (`GSP_RM_CONTROL`, `ALLOC_OBJECT`)
            // deliver output bytes past 4096 in a single guest-compatible transfer.
            let write_len = self.large_rpc_received.min(msg_buf_bytes);
            primary_hdr.length = write_len as u32;
            let _ = primary_hdr.encode(&mut self.frame_buf[..RPC_HEADER_BYTES]);
            // Retain the completed reply before the first write so a retry after either a
            // `msgBuf` or `responseId` I/O failure resumes publication without re-dispatching.
            self.pending_rpc_reply = Some(PendingRpcReply {
                request_id,
                reply_len: write_len,
                stat_func: primary_hdr.function,
                stat_seq: primary_hdr.sequence,
                status,
            });
            return self.publish_pending_rpc_reply(
                backend,
                msg_ap,
                msg_gpa,
                msg_bar2_off,
                msg_buf_bytes,
                resp_gpa,
            );
        }

        self.large_rpc_active = false;
        let frame_len = rpc.length as usize;
        if frame_len < RPC_HEADER_BYTES
            || frame_len > msg_buf_bytes
            || frame_len > VGPU_MAX_RPC_FRAME_BYTES
        {
            return self.write_rpc_error_and_ack(
                backend,
                msg_ap,
                msg_gpa,
                msg_bar2_off,
                msg_buf_bytes,
                resp_gpa,
                request_id,
                rpc,
                rpc.function,
                rpc.sequence,
                rpc_result::RPC_INVALID_MESSAGE_FORMAT,
            );
        }
        if frame_len > RPC_HEADER_BYTES {
            Self::read_buf_at(
                msg_ap,
                msg_gpa,
                msg_bar2_off,
                msg_buf_bytes,
                backend,
                RPC_HEADER_BYTES as u64,
                &mut self.frame_buf[RPC_HEADER_BYTES..frame_len],
            )?;
        }
        let _ = rpc.encode(&mut self.frame_buf[..RPC_HEADER_BYTES]);

        // Extend frame read/write length beyond fixed `rpc.length` for `RM_API_CONTROL` (204)
        // (`0x20 + paramsSize`) and `GSP_RM_ALLOC` (103) (`0x20 + paramsSize`) (`rpc.c:6019, 11773`).
        // The two messages only differ in where the params size lives.
        let control_offset = if frame_len >= RPC_HEADER_BYTES + 0x20 {
            match rpc.function {
                vgpu_func::RM_API_CONTROL => Some(0x18),
                vgpu_func::GSP_RM_ALLOC => Some(0x14),
                _ => None,
            }
        } else {
            None
        };
        let mut effective_len = frame_len;
        if let Some(params_offset) = control_offset {
            let params_size = rd_u32(&self.frame_buf[RPC_HEADER_BYTES..], params_offset) as usize;
            let Some(full_len) = (RPC_HEADER_BYTES + 0x20)
                .checked_add(params_size)
                .map(|n| n.max(frame_len))
            else {
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    rpc,
                    rpc.function,
                    rpc.sequence,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            };
            if full_len > msg_buf_bytes || full_len > VGPU_MAX_RPC_FRAME_BYTES {
                return self.write_rpc_error_and_ack(
                    backend,
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    resp_gpa,
                    request_id,
                    rpc,
                    rpc.function,
                    rpc.sequence,
                    rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                );
            }
            if full_len > frame_len {
                Self::read_buf_at(
                    msg_ap,
                    msg_gpa,
                    msg_bar2_off,
                    msg_buf_bytes,
                    backend,
                    frame_len as u64,
                    &mut self.frame_buf[frame_len..full_len],
                )?;
                effective_len = full_len;
            }
        } else {
            // Check whether `_issueRpcLarge` / `_issuePteDescRpc` fragmented this RPC across
            // subsequent `CONTINUATION_RECORD` (71) messages.
            let expected_total = if rpc.function == vgpu_func::ALLOC_MEMORY
                && frame_len >= RPC_HEADER_BYTES + 0x3c
            {
                let pte_count = (rd_u32(&self.frame_buf[RPC_HEADER_BYTES..], 0x38) >> 16) as usize;
                Some((RPC_HEADER_BYTES + 0x40 + pte_count.saturating_mul(8), false))
            } else if rpc.function == vgpu_func::GSP_RM_CONTROL
                && frame_len >= VGPU_MAX_SINGLE_RPC_BYTES
                && frame_len >= RPC_HEADER_BYTES + 0x28
            {
                let params_size = rd_u32(&self.frame_buf[RPC_HEADER_BYTES..], 0x10) as usize;
                Some(((RPC_HEADER_BYTES + 0x28).saturating_add(params_size), true))
            } else if rpc.function == vgpu_func::ALLOC_OBJECT
                && frame_len >= VGPU_MAX_SINGLE_RPC_BYTES
                && frame_len >= RPC_HEADER_BYTES + 0x18
            {
                let param_len = rd_u32(&self.frame_buf[RPC_HEADER_BYTES..], 0x10) as usize;
                Some(((RPC_HEADER_BYTES + 0x18).saturating_add(param_len), true))
            } else {
                None
            };

            if let Some((total, needs_full_reply)) = expected_total {
                if total > frame_len {
                    let max_allowed = if needs_full_reply {
                        msg_buf_bytes.min(VGPU_MAX_RPC_FRAME_BYTES)
                    } else {
                        VGPU_MAX_RPC_FRAME_BYTES
                    };
                    if total <= max_allowed {
                        self.large_rpc_active = true;
                        self.large_rpc_hdr = rpc;
                        self.large_rpc_expected = total;
                        self.large_rpc_received = frame_len;
                        self.large_rpc_next_seq = rpc.sequence.wrapping_add(1);
                        return Ok(());
                    }
                    return self.write_rpc_error_and_ack(
                        backend,
                        msg_ap,
                        msg_gpa,
                        msg_bar2_off,
                        msg_buf_bytes,
                        resp_gpa,
                        request_id,
                        rpc,
                        rpc.function,
                        rpc.sequence,
                        rpc_result::RPC_INVALID_MESSAGE_FORMAT,
                    );
                }
            }
        }

        let payload_len = effective_len.saturating_sub(RPC_HEADER_BYTES);
        let status = self.dispatch_vrpc(&mut rpc, payload_len, backend);

        rpc.rpc_result = status;
        if rpc.rpc_result_private == rpc_result::RPC_PENDING {
            rpc.rpc_result_private = status;
        }
        let _ = rpc.encode(&mut self.frame_buf[..RPC_HEADER_BYTES]);
        // Retain the completed reply before the first write so a retry after either a
        // `msgBuf` or `responseId` I/O failure resumes publication without re-dispatching.
        self.pending_rpc_reply = Some(PendingRpcReply {
            request_id,
            reply_len: effective_len,
            stat_func: rpc.function,
            stat_seq: rpc.sequence,
            status,
        });
        self.publish_pending_rpc_reply(
            backend,
            msg_ap,
            msg_gpa,
            msg_bar2_off,
            msg_buf_bytes,
            resp_gpa,
        )
    }

    fn dispatch_vrpc<B: VgpuHostBackend>(
        &mut self,
        rpc: &mut RpcHeader,
        payload_len: usize,
        backend: &mut B,
    ) -> u32 {
        let payload = &mut self.frame_buf[RPC_HEADER_BYTES..RPC_HEADER_BYTES + payload_len];
        match rpc.function {
            vgpu_func::NOP => rpc_result::SUCCESS,

            vgpu_func::SET_GUEST_SYSTEM_INFO => {
                if payload.len() < 8 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let guest_major = rd_u32(payload, 0);
                let guest_minor = rd_u32(payload, 4);
                self.negotiated_vgx_major = guest_major.min(VGX_MAJOR_VERSION_NUMBER_620);
                self.negotiated_vgx_minor = if guest_major <= VGX_MAJOR_VERSION_NUMBER_620 {
                    guest_minor
                } else {
                    VGX_MINOR_VERSION_NUMBER_620
                };
                wr_u32(payload, 0, self.negotiated_vgx_major);
                wr_u32(payload, 4, self.negotiated_vgx_minor);
                let st = backend.set_guest_system_info(
                    self.negotiated_vgx_major,
                    self.negotiated_vgx_minor,
                    self.guest_os_type,
                );
                rpc.rpc_result_private = st;
                st
            }

            vgpu_func::SET_GUEST_SYSTEM_INFO_EXT => {
                // `rpc_set_guest_system_info_ext_v30_06`:
                // +0x000 guestDriverBranch[0x100], +0x100 domain(u32), +0x104 bus(u16),
                // +0x106 device(u16), +0x108 gridBuildCsp(u32), +0x10c bGuestClkDomainEnumStyleEnabled(u32)
                if payload.len() < 0x10c {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                self.guest_domain = rd_u32(payload, 0x100);
                self.guest_bus = u16::from_le_bytes([payload[0x104], payload[0x105]]);
                self.guest_device = u16::from_le_bytes([payload[0x106], payload[0x107]]);
                self.guest_grid_build_csp = rd_u32(payload, 0x108);
                self.guest_clk_domain_enum_style = if payload.len() >= 0x110 {
                    rd_u32(payload, 0x10c)
                } else {
                    0
                };
                backend.set_guest_system_info_ext(
                    self.guest_domain,
                    self.guest_bus,
                    self.guest_device,
                    self.guest_grid_build_csp,
                    self.guest_clk_domain_enum_style,
                )
            }

            vgpu_func::GET_STATIC_DATA => {
                if payload.len() < 8 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let off = rd_u32(payload, 0);
                let size = (rd_u32(payload, 4) as usize).min(payload.len().saturating_sub(8));
                backend.get_static_data(&self.profile, off, &mut payload[8..8 + size])
            }

            vgpu_func::GET_CONSOLIDATED_GR_STATIC_INFO => {
                if payload.len() < 8 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let off = rd_u32(payload, 0);
                let size = (rd_u32(payload, 4) as usize).min(payload.len().saturating_sub(8));
                backend.get_consolidated_gr_static_info(
                    &self.profile,
                    off,
                    &mut payload[8..8 + size],
                )
            }

            vgpu_func::GET_GSP_STATIC_INFO => backend.get_gsp_static_info(&self.profile, payload),

            vgpu_func::GET_STATIC_INFO
            | vgpu_func::GET_STATIC_INFO2
            | vgpu_func::GET_STATIC_PSTATE_INFO => rpc_result::NOT_SUPPORTED,

            vgpu_func::ALLOC_ROOT => {
                if payload.len() < 8 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0);
                let st =
                    backend.rm_alloc(h_client, h_client, h_client, rm_class::NV01_ROOT, payload);
                rpc.rpc_result_private = st;
                st
            }

            vgpu_func::ALLOC_SHARE_DEVICE => {
                // `rpc_alloc_share_device_v03_00` (`g_rpc-structures.h:355-361`):
                // +0x00 hClient, +0x04 hDevice, +0x08 hClass, +0x0c pad[4], +0x10 NV_DEVICE_ALLOCATION_PARAMETERS_v03_00 (48 B).
                if payload.len() < 0x10 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_device = rd_u32(payload, 0x04);
                let h_class = rd_u32(payload, 0x08);
                let wire = &payload[0x10..];
                // Repack `NV_DEVICE_ALLOCATION_PARAMETERS_v03_00` (48 B) -> SDK `NV0080_ALLOC_PARAMETERS` (56 B).
                let mut sdk_dev = [0u8; 56];
                if wire.len() >= 48 {
                    wr_u32(&mut sdk_dev, 0x00, 0); // deviceId = 0
                    wr_u32(&mut sdk_dev, 0x04, rd_u32(wire, 0x08)); // hClientShare
                    wr_u32(&mut sdk_dev, 0x08, rd_u32(wire, 0x0c)); // hTargetClient
                    wr_u32(&mut sdk_dev, 0x0c, rd_u32(wire, 0x10)); // hTargetDevice
                    wr_u32(&mut sdk_dev, 0x10, rd_u32(wire, 0x14)); // flags
                    wr_u64(&mut sdk_dev, 0x18, rd_u64(wire, 0x18)); // vaSpaceSize
                    wr_u32(&mut sdk_dev, 0x30, rd_u32(wire, 0x20)); // vaMode
                }
                backend.rm_alloc(h_client, h_client, h_device, h_class, &mut sdk_dev)
            }

            vgpu_func::ALLOC_SUBDEVICE => {
                // `rpc_alloc_subdevice_v08_01` (`g_rpc-structures.h:243-247`):
                // +0x00 subDeviceInst, +0x04 pad[4], +0x08 hRoot, +0x0c hObjectParent,
                // +0x10 hObjectNew, +0x14 hClass, +0x18 pAllocParms(u64), +0x20 status.
                if payload.len() < 36 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x08);
                let h_parent = rd_u32(payload, 0x0c);
                let h_object = rd_u32(payload, 0x10);
                let h_class = rd_u32(payload, 0x14);
                let st = backend.rm_alloc(h_client, h_parent, h_object, h_class, &mut payload[..4]);
                wr_u32(payload, 0x20, st);
                st
            }

            vgpu_func::ALLOC_OBJECT => {
                // `rpc_alloc_object_v2C_01` (`g_rpc-structures.h:191-199`):
                // +0x00 hClient, +0x04 hParent, +0x08 hObject, +0x0c hClass,
                // +0x10 param_len, +0x14 pad[4], +0x18 params[]
                if payload.len() < 24 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_parent = rd_u32(payload, 0x04);
                let h_object = rd_u32(payload, 0x08);
                let guest_class = rd_u32(payload, 0x0c);
                let param_len =
                    (rd_u32(payload, 0x10) as usize).min(payload.len().saturating_sub(24));
                let host_class = Self::map_class(&mut self.stats, guest_class);
                if host_class == rm_class::FERMI_VASPACE_A && param_len >= 32 {
                    // Repack `alloc_object_FERMI_VASPACE_A_v2B_04` (40 B) -> SDK `NV_VASPACE_ALLOCATION_PARAMETERS` (56 B).
                    let wire = &mut payload[24..24 + param_len];
                    let mut sdk_vas = [0u8; 56];
                    wr_u32(&mut sdk_vas, 0x00, rd_u32(wire, 0x00)); // index
                    wr_u32(&mut sdk_vas, 0x04, rd_u32(wire, 0x04)); // flags
                    wr_u64(&mut sdk_vas, 0x08, rd_u64(wire, 0x08)); // vaSize
                    wr_u32(&mut sdk_vas, 0x20, rd_u32(wire, 0x10)); // bigPageSize
                    wr_u64(&mut sdk_vas, 0x28, rd_u64(wire, 0x18)); // vaBase
                    if wire.len() >= 36 {
                        wr_u32(&mut sdk_vas, 0x30, rd_u32(wire, 0x20)); // pasid
                    }
                    let st =
                        backend.rm_alloc(h_client, h_parent, h_object, host_class, &mut sdk_vas);
                    if st == rpc_result::SUCCESS {
                        wr_u64(wire, 0x08, rd_u64(&sdk_vas, 0x08));
                        wr_u64(wire, 0x18, rd_u64(&sdk_vas, 0x28));
                    }
                    st
                } else {
                    backend.rm_alloc(
                        h_client,
                        h_parent,
                        h_object,
                        host_class,
                        &mut payload[24..24 + param_len],
                    )
                }
            }

            vgpu_func::GSP_RM_ALLOC => {
                // `rpc_gsp_rm_alloc_v03_00` (`g_rpc-structures.h:1526`):
                // +0x00 hClient, +0x04 hParent, +0x08 hObject, +0x0c hClass,
                // +0x10 status, +0x14 paramsSize, +0x18 flags, +0x1c reserved[4], +0x20 params[]
                if payload.len() < 0x20 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_parent = rd_u32(payload, 0x04);
                let h_object = rd_u32(payload, 0x08);
                let guest_class = rd_u32(payload, 0x0c);
                let params_size =
                    (rd_u32(payload, 0x14) as usize).min(payload.len().saturating_sub(0x20));
                let host_class = Self::map_class(&mut self.stats, guest_class);
                let st = backend.rm_alloc(
                    h_client,
                    h_parent,
                    h_object,
                    host_class,
                    &mut payload[0x20..0x20 + params_size],
                );
                wr_u32(payload, 0x10, st);
                st
            }

            vgpu_func::FREE => {
                // `NVOS00_PARAMETERS_v03_00`: hRoot, hObjectParent, hObjectOld, status
                if payload.len() < 16 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_root = rd_u32(payload, 0);
                let h_parent = rd_u32(payload, 4);
                let h_object = rd_u32(payload, 8);
                let st = backend.rm_free(h_root, h_parent, h_object);
                wr_u32(payload, 12, st);
                st
            }

            vgpu_func::DUP_OBJECT => {
                // `NVOS55_PARAMETERS_v03_00`: hClient, hParent, hObject, hClientSrc, hObjectSrc, flags, status
                if payload.len() < 28 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0);
                let h_parent = rd_u32(payload, 4);
                let h_object = rd_u32(payload, 8);
                let h_client_src = rd_u32(payload, 12);
                let h_object_src = rd_u32(payload, 16);
                let flags = rd_u32(payload, 20);
                let st = backend.rm_dup_object(
                    h_client,
                    h_parent,
                    h_object,
                    h_client_src,
                    h_object_src,
                    flags,
                );
                wr_u32(payload, 24, st);
                st
            }

            vgpu_func::GSP_RM_CONTROL => {
                // `rpc_gsp_rm_control_v03_00` (`g_rpc-structures.h:1541`):
                // +0x00 hClient, +0x04 hObject, +0x08 cmd, +0x0c status, +0x10 paramsSize,
                // +0x14 rmapiRpcFlags, +0x18 rmctrlFlags, +0x1c rmctrlAccessRight, +0x20 reserved0 (u64), +0x28 params[]
                if payload.len() < 0x28 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_object = rd_u32(payload, 0x04);
                let cmd = rd_u32(payload, 0x08);
                let params_size =
                    (rd_u32(payload, 0x10) as usize).min(payload.len().saturating_sub(0x28));
                let st = Self::handle_rm_control(
                    &self.profile,
                    backend,
                    h_client,
                    h_object,
                    cmd,
                    &mut payload[0x28..0x28 + params_size],
                );
                wr_u32(payload, 0x0c, st);
                st
            }

            vgpu_func::RM_API_CONTROL => {
                // `rpc_rm_api_control_v`: `NVOS54_PARAMETERS_v03_00` (28B/32B aligned) + `rm_api_params` (8B) + params
                // (`NVOS54`: +0x00 hClient, +0x04 hObject, +0x08 cmd, +0x10 params (u64), +0x18 paramsSize, +0x1c status, +0x20 rm_api_params)
                if payload.len() < 0x20 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_object = rd_u32(payload, 0x04);
                let cmd = rd_u32(payload, 0x08);
                let params_size =
                    (rd_u32(payload, 0x18) as usize).min(payload.len().saturating_sub(0x20));
                let st = Self::handle_rm_control(
                    &self.profile,
                    backend,
                    h_client,
                    h_object,
                    cmd,
                    &mut payload[0x20..0x20 + params_size],
                );
                wr_u32(payload, 0x1c, st);
                st
            }

            vgpu_func::UPDATE_BAR_PDE => {
                // `UpdateBarPde_v15_00`: +0x00 barType (u32), +0x08 entryValue (u64), +0x10 entryLevelShift (u64)
                if payload.len() < 24 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let bar_type = rd_u32(payload, 0x00);
                let entry_value = rd_u64(payload, 0x08);
                let entry_shift = rd_u64(payload, 0x10);
                backend.update_bar_pde(bar_type, entry_value, entry_shift)
            }

            vgpu_func::SET_SEMA_MEM_VALIDATION_STATE => {
                backend.set_sema_mem_validation_state(payload)
            }

            vgpu_func::MAP_MEMORY_DMA => {
                // `NVOS46_PARAMETERS_v2C_05` (`g_sdk-structures.h`):
                // +0x00 hClient, +0x04 hDevice, +0x08 hDma, +0x0c hMemory,
                // +0x10 offset (u64), +0x18 length (u64), +0x20 flags (u32),
                // +0x24 kindOverride (u32), +0x28 dmaOffset (u64), +0x30 status (u32).
                if payload.len() < 0x38 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_device = rd_u32(payload, 0x04);
                let h_dma = rd_u32(payload, 0x08);
                let h_memory = rd_u32(payload, 0x0c);
                let offset = rd_u64(payload, 0x10);
                let length = rd_u64(payload, 0x18);
                let flags = rd_u32(payload, 0x20);
                let kind_override = rd_u32(payload, 0x24);
                let mut dma_offset = rd_u64(payload, 0x28);
                let st = backend.rm_map_memory_dma(
                    h_client,
                    h_device,
                    h_dma,
                    h_memory,
                    offset,
                    length,
                    flags,
                    kind_override,
                    &mut dma_offset,
                );
                wr_u64(payload, 0x28, dma_offset);
                wr_u32(payload, 0x30, st);
                st
            }

            vgpu_func::UNMAP_MEMORY_DMA => {
                // `NVOS47_PARAMETERS_v2C_05` (`g_sdk-structures.h:384-394`):
                // +0x00 hClient, +0x04 hDevice, +0x08 hDma, +0x0c hMemory,
                // +0x10 flags, +0x18 dmaOffset, +0x20 size, +0x28 status.
                if payload.len() < 0x2c {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_device = rd_u32(payload, 0x04);
                let h_dma = rd_u32(payload, 0x08);
                let h_memory = rd_u32(payload, 0x0c);
                let flags = rd_u32(payload, 0x10);
                let dma_offset = rd_u64(payload, 0x18);
                let size = rd_u64(payload, 0x20);
                let st = backend.rm_unmap_memory_dma(
                    h_client, h_device, h_dma, h_memory, flags, dma_offset, size,
                );
                wr_u32(payload, 0x28, st);
                st
            }

            vgpu_func::ALLOC_MEMORY => {
                // `rpc_alloc_memory_v30_0A` (`g_rpc-structures.h:110-124`):
                // +0x00 hClient, +0x04 hDevice, +0x08 hMemory, +0x0c hClass, +0x10 flags,
                // +0x14 pteAdjust, +0x18 format, +0x20 length, +0x28 pageCount,
                // +0x2c pageArrayGranularity, +0x30 numaNode, +0x38 pteDesc (idr/length), +0x40 pte_pde[].
                if payload.len() < 0x3c {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_device = rd_u32(payload, 0x04);
                let h_memory = rd_u32(payload, 0x08);
                let guest_class = rd_u32(payload, 0x0c);
                let flags = rd_u32(payload, 0x10);
                let pte_adjust = rd_u32(payload, 0x14);
                let format = rd_u32(payload, 0x18);
                let length = rd_u64(payload, 0x20);
                let page_count = rd_u32(payload, 0x28);
                let page_granularity = rd_u32(payload, 0x2c);
                let numa_node = rd_u32(payload, 0x30) as i32;
                let pte_desc_word = rd_u32(payload, 0x38);
                let idr = pte_desc_word & 0x3;
                let pte_count = ((pte_desc_word >> 16) & 0xffff) as usize;
                let avail = payload.len().saturating_sub(0x40);
                let pte_len = pte_count.saturating_mul(8).min(avail);
                let host_class = Self::map_class(&mut self.stats, guest_class);
                backend.rm_alloc_memory(
                    h_client,
                    h_device,
                    h_memory,
                    host_class,
                    flags,
                    pte_adjust,
                    format,
                    length,
                    page_count,
                    page_granularity,
                    numa_node,
                    idr,
                    &payload[0x40..0x40 + pte_len],
                )
            }

            vgpu_func::MAP_MEMORY => backend.rm_map_memory(payload),
            vgpu_func::UNMAP_MEMORY => backend.rm_unmap_memory(payload),
            vgpu_func::IDLE_CHANNELS => backend.rm_idle_channels(payload),
            vgpu_func::ALLOC_CHANNEL_DMA => {
                // `rpc_alloc_channel_dma_v1F_04` (`g_rpc-structures.h:128-137`):
                // +0x00 hClient, +0x04 hDevice, +0x08 hChannel, +0x0c hClass, +0x10 flags,
                // +0x18 NV_CHANNEL_ALLOC_PARAMS_v1F_04 (216 B), +0xf0 chid(u32).
                if payload.len() < 0xf4 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_device = rd_u32(payload, 0x04);
                let h_channel = rd_u32(payload, 0x08);
                let guest_class = rd_u32(payload, 0x0c);
                let flags = rd_u32(payload, 0x10);
                let host_class = Self::map_class(&mut self.stats, guest_class);
                let mut chid = rd_u32(payload, 0xf0);
                let st = backend.rm_alloc_channel_dma(
                    h_client,
                    h_device,
                    h_channel,
                    host_class,
                    flags,
                    &mut payload[0x18..0xf0],
                    &mut chid,
                );
                wr_u32(payload, 0xf0, chid);
                st
            }

            vgpu_func::GET_BRAND_CAPS => {
                if payload.len() < 4 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let st = backend.rm_control(
                    self.profile.internal_client,
                    self.profile.internal_device,
                    CTRL_CMD_GPU_GET_BRAND_CAPS,
                    &mut payload[..4],
                );
                if st == rpc_result::NOT_SUPPORTED
                    || st == rpc_result::RPC_API_CONTROL_NOT_SUPPORTED
                {
                    wr_u32(payload, 0, 0);
                    rpc_result::SUCCESS
                } else {
                    st
                }
            }

            vgpu_func::CTRL_GPFIFO_SCHEDULE => {
                // `rpc_ctrl_gpfifo_schedule_v1A_0A`: +0x00 hClient, +0x04 hObject, +0x08 cmd,
                // +0x0c bEnable (`NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS_v03_00`).
                // Physical GSP-RM expects full 3-byte `NVA06F_CTRL_GPFIFO_SCHEDULE_PARAMS`:
                // { bEnable, bSkipSubmit=0, bSkipEnable=0 }.
                if payload.len() < 0x0d {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_object = rd_u32(payload, 0x04);
                let cmd = rd_u32(payload, 0x08);
                let ctrl_cmd = if cmd != 0 {
                    cmd
                } else {
                    CTRL_CMD_CH_GPFIFO_SCHEDULE
                };
                let mut sched_params = [payload[0x0c], 0u8, 0u8];
                let st = Self::handle_rm_control(
                    &self.profile,
                    backend,
                    h_client,
                    h_object,
                    ctrl_cmd,
                    &mut sched_params,
                );
                payload[0x0c] = sched_params[0];
                st
            }

            vgpu_func::CTRL_GPU_GET_INFO_V2
            | vgpu_func::CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN
            | vgpu_func::CTRL_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX
            | vgpu_func::CTRL_PREEMPT
            | vgpu_func::CTRL_GPU_PROMOTE_CTX
            | vgpu_func::CTRL_GPU_INITIALIZE_CTX
            | vgpu_func::CTRL_GPU_EVICT_CTX
            | vgpu_func::CTRL_FB_GET_INFO_V2
            | vgpu_func::CTRL_GR_GET_CTX_BUFFER_INFO
            | vgpu_func::CTRL_KGR_GET_CTX_BUFFER_PTES
            | vgpu_func::CTRL_FB_GET_FS_INFO
            | vgpu_func::CTRL_GRMGR_GET_GR_FS_INFO
            | vgpu_func::CTRL_GET_CE_PCE_MASK
            | vgpu_func::CTRL_GET_ZBC_CLEAR_TABLE
            | vgpu_func::CTRL_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK
            | vgpu_func::CTRL_MC_SERVICE_INTERRUPTS
            | vgpu_func::CTRL_VASPACE_COPY_SERVER_RESERVED_PDES
            | vgpu_func::CTRL_DMA_SET_DEFAULT_VASPACE
            | vgpu_func::CTRL_STOP_CHANNEL
            | vgpu_func::CTRL_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB => {
                // Standard `rpc_ctrl_*` wire layout: +0x00 hClient, +0x04 hObject, +0x08 ctrlParams[]
                if payload.len() < 8 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let h_client = rd_u32(payload, 0x00);
                let h_object = rd_u32(payload, 0x04);
                let cmd = match rpc.function {
                    vgpu_func::CTRL_GPU_GET_INFO_V2 => CTRL_CMD_GPU_GET_INFO_V2,
                    vgpu_func::CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN => {
                        CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN
                    }
                    vgpu_func::CTRL_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX => {
                        CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX
                    }
                    vgpu_func::CTRL_PREEMPT => CTRL_CMD_TSG_PREEMPT,
                    vgpu_func::CTRL_GPU_PROMOTE_CTX => CTRL_CMD_GPU_PROMOTE_CTX,
                    vgpu_func::CTRL_GPU_INITIALIZE_CTX => CTRL_CMD_GPU_INITIALIZE_CTX,
                    vgpu_func::CTRL_GPU_EVICT_CTX => CTRL_CMD_GPU_EVICT_CTX,
                    vgpu_func::CTRL_FB_GET_INFO_V2 => CTRL_CMD_FB_GET_INFO_V2,
                    vgpu_func::CTRL_GR_GET_CTX_BUFFER_INFO => CTRL_CMD_GR_GET_CTX_BUFFER_INFO,
                    vgpu_func::CTRL_KGR_GET_CTX_BUFFER_PTES => CTRL_CMD_KGR_GET_CTX_BUFFER_PTES,
                    vgpu_func::CTRL_FB_GET_FS_INFO => CTRL_CMD_FB_GET_FS_INFO,
                    vgpu_func::CTRL_GRMGR_GET_GR_FS_INFO => CTRL_CMD_GRMGR_GET_GR_FS_INFO,
                    vgpu_func::CTRL_GET_CE_PCE_MASK => CTRL_CMD_CE_GET_CE_PCE_MASK,
                    vgpu_func::CTRL_GET_ZBC_CLEAR_TABLE => CTRL_CMD_GET_ZBC_CLEAR_TABLE,
                    vgpu_func::CTRL_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK => {
                        CTRL_CMD_MASTER_GET_VIRTUAL_FUNCTION_ERROR_CONT_INTR_MASK
                    }
                    vgpu_func::CTRL_MC_SERVICE_INTERRUPTS => CTRL_CMD_MC_SERVICE_INTERRUPTS,
                    vgpu_func::CTRL_VASPACE_COPY_SERVER_RESERVED_PDES => {
                        CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES
                    }
                    vgpu_func::CTRL_DMA_SET_DEFAULT_VASPACE => CTRL_CMD_DMA_SET_DEFAULT_VASPACE,
                    vgpu_func::CTRL_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB => {
                        CTRL_CMD_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB
                    }
                    _ => CTRL_CMD_STOP_CHANNEL,
                };
                Self::handle_rm_control(
                    &self.profile,
                    backend,
                    h_client,
                    h_object,
                    cmd,
                    &mut payload[8..],
                )
            }

            vgpu_func::LOG => rpc_result::SUCCESS,

            vgpu_func::ALLOC_VIDMEM
            | vgpu_func::ALLOC_VIRTMEM
            | vgpu_func::ALLOC_CTX_DMA
            | vgpu_func::ALLOC_EVENT
            | vgpu_func::DMA_CONTROL
            | vgpu_func::DMA_FILL_PTE_MEM
            | vgpu_func::UPDATE_PDE_2
            | vgpu_func::SET_PAGE_DIRECTORY
            | vgpu_func::UNSET_PAGE_DIRECTORY
            | vgpu_func::UPDATE_GPU_PDES
            | vgpu_func::REGISTER_VIRTUAL_EVENT_BUFFER
            | vgpu_func::CTRL_EVENT_BUFFER_UPDATE_GET
            | vgpu_func::CTRL_FIFO_VGPU_SWRUNLIST_SUBMIT
            | vgpu_func::CTRL_FIFO_VGPU_SWRUNLIST_CHANNEL_UPDATE => rpc_result::NOT_SUPPORTED,

            vgpu_func::INVALIDATE_TLB => {
                if payload.len() < 12 {
                    return rpc_result::RPC_INVALID_MESSAGE_FORMAT;
                }
                let pdb_gpa = u64::from_le_bytes([
                    payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                    payload[6], payload[7],
                ]);
                let reg_val = rd_u32(payload, 8);
                backend.invalidate_tlb(pdb_gpa, reg_val)
            }

            vgpu_func::UNLOADING_GUEST_DRIVER => {
                let in_pm = payload.first().copied().unwrap_or(0) != 0;
                let gc6 = payload.get(1).copied().unwrap_or(0) != 0;
                let new_level = if payload.len() >= 8 {
                    rd_u32(payload, 4)
                } else {
                    0
                };
                self.boot1_probe_read_done = false;
                backend.unloading_guest_driver(in_pm, gc6, new_level)
            }

            _ => rpc_result::RPC_UNKNOWN_FUNCTION,
        }
    }

    fn map_class(stats: &mut VgpuSessionStats, guest_class: u32) -> u32 {
        let host = translate_guest_class_to_host(guest_class);
        if host != guest_class {
            stats.class_translations = stats.class_translations.saturating_add(1);
        }
        host
    }

    fn handle_rm_control<B: VgpuHostBackend>(
        profile: &VgpuStaticProfile,
        backend: &mut B,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> u32 {
        let st = backend.rm_control(client, object, cmd, params);
        // Ensure SM version & arch queries remain consistent with the profile.
        if st == rpc_result::SUCCESS {
            if cmd == CTRL_CMD_MC_GET_ARCH_INFO && params.len() >= 16 {
                let arch = (profile.boot42 >> 20) & 0x3f0;
                let imp = (profile.boot42 >> 20) & 0xf;
                let rev = (((profile.boot42 >> 16) & 0xf) << 4) | ((profile.boot42 >> 12) & 0xf);
                wr_u32(params, 0, arch);
                wr_u32(params, 4, imp);
                wr_u32(params, 8, rev);
            } else if cmd == CTRL_CMD_GR_GET_INFO && params.len() >= 8 {
                let count = rd_u32(params, 0) as usize;
                // Inline list check when flattened after count/ptr
                let _ = count;
            }
        }
        st
    }
}

/// Pure-Rust in-memory mock backend for unit testing the complete vGPU protocol offline.
pub struct MockVgpuHostBackend {
    pub guest_mem: [u8; 32 * 1024],
    pub fb_mem: [u8; 32 * 1024],
    pub base_gpa: u64,
    pub irqs_injected: u32,
    pub alloc_count: u32,
    pub last_alloc_host_class: u32,
    pub last_alloc_params_len: usize,
    pub last_alloc_vas_va_base: u64,
    pub last_alloc_dev_va_mode: u32,
    pub alloc_mem_count: u32,
    pub last_alloc_mem_ptes: usize,
    pub last_alloc_mem_first_pfn: u64,
    pub alloc_chan_count: u32,
    pub last_chan_chid: u32,
    pub idle_chan_count: u32,
    pub control_count: u32,
    pub last_control_cmd: u32,
    pub last_control_params_len: usize,
    pub last_sched_params: [u8; 3],
    pub free_count: u32,
    pub unload_count: u32,
    pub dma_map_count: u32,
    pub last_dma_map_kind_override: u32,
    pub dma_unmap_count: u32,
    pub bar_pde_updates: u32,
    pub hw_doorbell_writes: u32,
    pub last_hw_doorbell_val: u32,
    pub sysinfo_ext_count: u32,
}

impl MockVgpuHostBackend {
    pub const fn new(base_gpa: u64) -> Self {
        Self {
            guest_mem: [0u8; 32 * 1024],
            fb_mem: [0u8; 32 * 1024],
            base_gpa,
            irqs_injected: 0,
            alloc_count: 0,
            last_alloc_host_class: 0,
            last_alloc_params_len: 0,
            last_alloc_vas_va_base: 0,
            last_alloc_dev_va_mode: 0,
            alloc_mem_count: 0,
            last_alloc_mem_ptes: 0,
            last_alloc_mem_first_pfn: 0,
            alloc_chan_count: 0,
            last_chan_chid: 0,
            idle_chan_count: 0,
            control_count: 0,
            last_control_cmd: 0,
            last_control_params_len: 0,
            last_sched_params: [0u8; 3],
            free_count: 0,
            unload_count: 0,
            dma_map_count: 0,
            last_dma_map_kind_override: 0,
            dma_unmap_count: 0,
            bar_pde_updates: 0,
            hw_doorbell_writes: 0,
            last_hw_doorbell_val: 0,
            sysinfo_ext_count: 0,
        }
    }

    fn guest_slice(&self, gpa: u64, len: usize) -> Result<&[u8], i32> {
        let off = gpa.checked_sub(self.base_gpa).ok_or(-14)? as usize;
        let end = off.checked_add(len).ok_or(-14)?;
        if end > self.guest_mem.len() {
            return Err(-14);
        }
        Ok(&self.guest_mem[off..end])
    }

    fn guest_slice_mut(&mut self, gpa: u64, len: usize) -> Result<&mut [u8], i32> {
        let off = gpa.checked_sub(self.base_gpa).ok_or(-14)? as usize;
        let end = off.checked_add(len).ok_or(-14)?;
        if end > self.guest_mem.len() {
            return Err(-14);
        }
        Ok(&mut self.guest_mem[off..end])
    }
}

impl VgpuHostBackend for MockVgpuHostBackend {
    fn read_guest_mem(&mut self, gpa: u64, dst: &mut [u8]) -> Result<(), i32> {
        let src = self.guest_slice(gpa, dst.len())?;
        copy_bytes(dst, src);
        Ok(())
    }

    fn write_guest_mem(&mut self, gpa: u64, src: &[u8]) -> Result<(), i32> {
        let dst = self.guest_slice_mut(gpa, src.len())?;
        copy_bytes(dst, src);
        Ok(())
    }

    fn read_guest_fbmem(&mut self, bar2_off: u64, dst: &mut [u8]) -> Result<(), i32> {
        let off = bar2_off as usize;
        let end = off.checked_add(dst.len()).ok_or(-14)?;
        if end > self.fb_mem.len() {
            return Err(-14);
        }
        copy_bytes(dst, &self.fb_mem[off..end]);
        Ok(())
    }

    fn write_guest_fbmem(&mut self, bar2_off: u64, src: &[u8]) -> Result<(), i32> {
        let off = bar2_off as usize;
        let end = off.checked_add(src.len()).ok_or(-14)?;
        if end > self.fb_mem.len() {
            return Err(-14);
        }
        copy_bytes(&mut self.fb_mem[off..end], src);
        Ok(())
    }

    fn hw_bar0_read32(&mut self, offset: u64) -> Option<u32> {
        match offset {
            bar0_reg::VF_USERMODE_TIME_0 => Some(0x1234_5678),
            bar0_reg::VF_USERMODE_TIME_1 => Some(0x0000_00ab),
            bar0_reg::VF_USERMODE_ERR_CONT => Some(0x0000_0001),
            bar0_reg::VF_USERMODE_DOORBELL => Some(self.last_hw_doorbell_val),
            _ => None,
        }
    }

    fn hw_bar0_write32(&mut self, offset: u64, val: u32) {
        if offset == bar0_reg::VF_USERMODE_DOORBELL {
            self.hw_doorbell_writes = self.hw_doorbell_writes.saturating_add(1);
            self.last_hw_doorbell_val = val;
        }
    }

    fn inject_irq(&mut self, _vector: u32) {
        self.irqs_injected = self.irqs_injected.saturating_add(1);
    }

    fn set_guest_system_info_ext(
        &mut self,
        _domain: u32,
        _bus: u16,
        _device: u16,
        _grid_build_csp: u32,
        _clk_enum_style: u32,
    ) -> u32 {
        self.sysinfo_ext_count += 1;
        rpc_result::SUCCESS
    }

    fn rm_alloc(
        &mut self,
        _client: u32,
        _parent: u32,
        _object: u32,
        host_class: u32,
        params: &mut [u8],
    ) -> u32 {
        self.alloc_count += 1;
        self.last_alloc_host_class = host_class;
        self.last_alloc_params_len = params.len();
        if host_class == rm_class::FERMI_VASPACE_A && params.len() >= 56 {
            self.last_alloc_vas_va_base = rd_u64(params, 0x28);
        } else if host_class == rm_class::NV01_DEVICE_0 && params.len() >= 56 {
            self.last_alloc_dev_va_mode = rd_u32(params, 0x30);
        }
        rpc_result::SUCCESS
    }

    fn rm_free(&mut self, _client: u32, _parent: u32, _object: u32) -> u32 {
        self.free_count += 1;
        rpc_result::SUCCESS
    }

    fn rm_control(&mut self, _client: u32, _object: u32, cmd: u32, params: &mut [u8]) -> u32 {
        self.control_count += 1;
        self.last_control_cmd = cmd;
        self.last_control_params_len = params.len();
        if cmd == CTRL_CMD_MC_GET_ARCH_INFO && params.len() >= 16 {
            wr_u32(params, 12, 0);
        } else if cmd == CTRL_CMD_CH_GPFIFO_SCHEDULE && params.len() >= 3 {
            self.last_sched_params = [params[0], params[1], params[2]];
        } else if cmd == CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN && params.len() >= 4 {
            wr_u32(params, 0, 0x0002_0007);
        } else if cmd == CTRL_CMD_CE_GET_CE_PCE_MASK && params.len() >= 8 {
            wr_u32(params, 4, 0x0000_000f);
        } else if cmd == CTRL_CMD_GPU_GET_BRAND_CAPS && params.len() >= 4 {
            wr_u32(params, 0, 0x0000_0001);
        } else if params.len() >= 4600 {
            // Mutate bytes past the first 4096-byte record to test fragmented bidirectional replies.
            wr_u32(params, 60, 0xcafe_babe);
            wr_u32(params, 4500, 0xfeed_face);
        } else if params.len() >= 64 {
            // Echo a marker beyond byte 8 to verify RM_API_CONTROL / GSP_RM_ALLOC full frame copies.
            wr_u32(params, 60, 0xcafe_babe);
        }
        rpc_result::SUCCESS
    }

    fn rm_dup_object(
        &mut self,
        _client: u32,
        _parent: u32,
        _object: u32,
        _client_src: u32,
        _object_src: u32,
        _flags: u32,
    ) -> u32 {
        rpc_result::SUCCESS
    }

    fn rm_map_memory_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _dma: u32,
        _memory: u32,
        _offset: u64,
        _length: u64,
        _flags: u32,
        kind_override: u32,
        dma_offset: &mut u64,
    ) -> u32 {
        self.dma_map_count += 1;
        self.last_dma_map_kind_override = kind_override;
        if *dma_offset == 0 {
            *dma_offset = 0x1000_0000;
        }
        rpc_result::SUCCESS
    }

    fn rm_unmap_memory_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _dma: u32,
        _memory: u32,
        _flags: u32,
        _dma_offset: u64,
        _size: u64,
    ) -> u32 {
        self.dma_unmap_count += 1;
        rpc_result::SUCCESS
    }

    fn rm_alloc_memory(
        &mut self,
        _client: u32,
        _device: u32,
        _memory: u32,
        host_class: u32,
        _flags: u32,
        _pte_adjust: u32,
        _format: u32,
        _length: u64,
        _page_count: u32,
        _page_granularity: u32,
        _numa_node: i32,
        _idr: u32,
        pte_bytes: &[u8],
    ) -> u32 {
        self.alloc_mem_count += 1;
        self.last_alloc_host_class = host_class;
        self.last_alloc_mem_ptes = pte_bytes.len() / 8;
        if pte_bytes.len() >= 8 {
            self.last_alloc_mem_first_pfn = rd_u64(pte_bytes, 0);
        }
        rpc_result::SUCCESS
    }

    fn rm_idle_channels(&mut self, _payload: &[u8]) -> u32 {
        self.idle_chan_count += 1;
        rpc_result::SUCCESS
    }

    fn rm_alloc_channel_dma(
        &mut self,
        _client: u32,
        _device: u32,
        _channel: u32,
        host_class: u32,
        _flags: u32,
        _params_v1f_04: &mut [u8],
        chid_out: &mut u32,
    ) -> u32 {
        self.alloc_chan_count += 1;
        self.last_alloc_host_class = host_class;
        *chid_out = 7;
        self.last_chan_chid = 7;
        rpc_result::SUCCESS
    }

    fn update_bar_pde(
        &mut self,
        _bar_type: u32,
        _entry_value: u64,
        _entry_level_shift: u64,
    ) -> u32 {
        self.bar_pde_updates += 1;
        rpc_result::SUCCESS
    }

    fn unloading_guest_driver(&mut self, _in_pm: bool, _gc6: bool, _new_level: u32) -> u32 {
        self.unload_count += 1;
        rpc_result::SUCCESS
    }
}

#[inline]
fn zero_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = core::hint::black_box(0);
    }
}

#[inline]
fn copy_bytes(dst: &mut [u8], src: &[u8]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = core::hint::black_box(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_GPA: u64 = 0x1000_0000;
    const CTRL_GPA: u64 = BASE_GPA;
    const RESP_GPA: u64 = BASE_GPA + 0x1000;
    const SHM_GPA: u64 = BASE_GPA + 0x2000;
    const EVT_GPA: u64 = BASE_GPA + 0x3000;
    const MSG_GPA: u64 = BASE_GPA + 0x4000;

    fn send_vrpc(
        session: &mut VgpuSession,
        backend: &mut MockVgpuHostBackend,
        req_id: u32,
        seq: u32,
        func_id: u32,
        payload: &[u8],
    ) -> (RpcHeader, [u8; 512]) {
        let mut frame = [0u8; 512];
        let hdr = RpcHeader::request(func_id, payload.len() as u32, seq, session.gfid);
        hdr.encode(&mut frame[..RPC_HEADER_BYTES]).unwrap();
        frame[RPC_HEADER_BYTES..RPC_HEADER_BYTES + payload.len()].copy_from_slice(payload);
        backend
            .write_guest_mem(MSG_GPA, &frame[..RPC_HEADER_BYTES + payload.len()])
            .unwrap();

        let mut req_id_bytes = [0u8; 4];
        wr_u32(&mut req_id_bytes, 0, req_id);
        backend
            .write_guest_mem(CTRL_GPA + 4, &req_id_bytes)
            .unwrap();

        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                backend,
            )
            .unwrap();

        let mut resp_id = [0u8; 4];
        backend.read_guest_mem(RESP_GPA, &mut resp_id).unwrap();
        assert_eq!(rd_u32(&resp_id, 0), req_id);

        let mut out_frame = [0u8; 512];
        backend
            .read_guest_mem(MSG_GPA, &mut out_frame[..RPC_HEADER_BYTES + payload.len()])
            .unwrap();
        let out_hdr = RpcHeader::decode(&out_frame[..RPC_HEADER_BYTES]).unwrap();
        (out_hdr, out_frame)
    }

    #[test]
    fn bar0_identity_and_bind_status_match_vgpu_vf_contract() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        assert_eq!(
            session.bar0_read32(bar0_reg::PMC_BOOT_1),
            NV_PMC_BOOT_1_VGPU_VF
        );
        assert_eq!(
            session.bar0_read32(bar0_reg::PMC_BOOT_42),
            DEFAULT_VGPU_BOOT42_AD106
        );
        assert_eq!(session.bar0_read32(bar0_reg::VF_BIND_STATUS), 0);

        // Override boot42
        let custom = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, Some(0x1920_00a1));
        let mut s2 = VgpuSession::new(2, custom);
        assert_eq!(s2.bar0_read32(bar0_reg::PMC_BOOT_42), 0x1920_00a1);
    }

    #[test]
    fn scratch_64bit_gpa_assembly_and_ctrl_buf_v2_handshake() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);

        let ctrl = VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(SHM_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(EVT_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            requested_gsp_caps: NV_VGPU_GSP_CAPS_MCTP_RPC_SUPPORTED
                | NV_VGPU_GSP_CAPS_MCTP_EVENTS_SUPPORTED,
            guest_os_type: 0x0010_000a,
            ..VgpuGspCtrlBuf::default()
        };
        let mut ctrl_bytes = [0u8; 0x80];
        ctrl.encode(&mut ctrl_bytes).unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();

        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        assert_eq!(session.ctrl_scratch_raw(), ctrl_encoded);

        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        assert!(session.setup_complete);
        assert_eq!(session.ctrl_buf_gpa, Some(CTRL_GPA));
        assert_eq!(session.response_buf_gpa, Some(RESP_GPA));
        assert_eq!(session.msg_buf_gpa, Some(MSG_GPA));
        assert_eq!(session.msg_buf_bytes, 128 * 1024);
        assert_eq!(backend.irqs_injected, 1);

        let mut resp_bytes = [0u8; VgpuGspResponseBuf::WIRE_HEADER_BYTES];
        backend.read_guest_mem(RESP_GPA, &mut resp_bytes).unwrap();
        let resp = VgpuGspResponseBuf::decode_header(&resp_bytes).unwrap();
        assert_eq!(resp.response_id, 1);
        assert_eq!(resp.enabled_gsp_caps, 0);
    }

    #[test]
    fn vrpc_header_validation_and_class_translation() {
        assert_eq!(
            translate_guest_class_to_host(rm_class::ADA_A),
            rm_class::AMPERE_B
        );
        assert_eq!(
            translate_guest_class_to_host(rm_class::ADA_COMPUTE_A),
            rm_class::AMPERE_COMPUTE_B
        );
        assert_eq!(
            translate_guest_class_to_host(rm_class::HOPPER_DMA_COPY_A),
            rm_class::AMPERE_DMA_COPY_B
        );
        assert_eq!(
            translate_guest_class_to_host(rm_class::HOPPER_USERMODE_A),
            rm_class::AMPERE_USERMODE_A
        );
        assert_eq!(
            translate_host_class_to_guest(rm_class::AMPERE_B),
            rm_class::ADA_A
        );

        // Corrupt VRPC signature -> RPC_INVALID_MESSAGE_FORMAT
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        let bad_hdr = [0xdeu8; RPC_HEADER_BYTES];
        backend.write_guest_mem(MSG_GPA, &bad_hdr).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        let mut out_hdr = [0u8; RPC_HEADER_BYTES];
        backend.read_guest_mem(MSG_GPA, &mut out_hdr).unwrap();
        let dec = RpcHeader::decode(&out_hdr).unwrap();
        assert_eq!(dec.rpc_result, rpc_result::RPC_INVALID_MESSAGE_FORMAT);
    }

    #[test]
    fn full_guest_boot_alloc_control_free_unload_roundtrip() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);

        // 1. Setup handshake
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        // 2. SET_GUEST_SYSTEM_INFO
        let mut sysinfo = [0u8; 16];
        wr_u32(&mut sysinfo, 0, 0x30);
        wr_u32(&mut sysinfo, 4, 0x0c);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            2,
            1,
            vgpu_func::SET_GUEST_SYSTEM_INFO,
            &sysinfo,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);

        // 3. GET_CONSOLIDATED_GR_STATIC_INFO (check SM86 = 0x806 at index 0x0c * 8 + 4)
        let mut gr_req = [0u8; 8 + 16 * 8];
        wr_u32(&mut gr_req, 0, 0);
        wr_u32(&mut gr_req, 4, 16 * 8);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            3,
            2,
            vgpu_func::GET_CONSOLIDATED_GR_STATIC_INFO,
            &gr_req,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        let sm_off = RPC_HEADER_BYTES + 8 + (GR_INFO_INDEX_SM_VERSION as usize) * 8;
        assert_eq!(rd_u32(&out, sm_off), GR_INFO_INDEX_SM_VERSION);
        assert_eq!(rd_u32(&out, sm_off + 4), SM_VERSION_8_6);

        // 4. GSP_RM_ALLOC for ADA_A (0xC997) -> translated to AMPERE_B (0xC797)
        let mut alloc_payload = [0u8; 0x24];
        wr_u32(&mut alloc_payload, 0x00, 0xc1d0_0001);
        wr_u32(&mut alloc_payload, 0x04, 0x0001_0001);
        wr_u32(&mut alloc_payload, 0x08, 0x0002_0001);
        wr_u32(&mut alloc_payload, 0x0c, rm_class::ADA_A);
        wr_u32(&mut alloc_payload, 0x14, 4);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            4,
            3,
            vgpu_func::GSP_RM_ALLOC,
            &alloc_payload,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_alloc_host_class, rm_class::AMPERE_B);
        assert_eq!(session.stats.class_translations, 1);

        // 5. GSP_RM_CONTROL for MC_GET_ARCH_INFO (0x20801701)
        let mut ctrl_payload = [0u8; 0x28 + 16];
        wr_u32(&mut ctrl_payload, 0x00, 0xc1d0_0001);
        wr_u32(&mut ctrl_payload, 0x04, 0x2080_0001);
        wr_u32(&mut ctrl_payload, 0x08, CTRL_CMD_MC_GET_ARCH_INFO);
        wr_u32(&mut ctrl_payload, 0x10, 16);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            5,
            4,
            vgpu_func::GSP_RM_CONTROL,
            &ctrl_payload,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_control_cmd, CTRL_CMD_MC_GET_ARCH_INFO);
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 0x28), 0x190); // AD106 arch
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 0x28 + 4), 0x6); // AD106 impl

        // 6. FREE
        let mut free_payload = [0u8; 16];
        wr_u32(&mut free_payload, 0, 0xc1d0_0001);
        wr_u32(&mut free_payload, 8, 0x0002_0001);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            6,
            5,
            vgpu_func::FREE,
            &free_payload,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.free_count, 1);

        // 7. UNLOADING_GUEST_DRIVER
        let unload_payload = [0u8; 8];
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            7,
            6,
            vgpu_func::UNLOADING_GUEST_DRIVER,
            &unload_payload,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.unload_count, 1);
    }

    #[test]
    fn unmodified_guest_boot1_probe_quirk_and_teardown_ack() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        session.hide_vf_on_first_boot1_read = true;
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);

        // First read returns 0 (non-VF) so non-GRID rm_is_vgpu_supported_device passes.
        assert_eq!(session.bar0_read32(bar0_reg::PMC_BOOT_1), 0);
        // Subsequent reads return NV_PMC_BOOT_1_VGPU_VF so rm_get_is_gsp_capable_vgpu and RM HAL see VF.
        assert_eq!(
            session.bar0_read32(bar0_reg::PMC_BOOT_1),
            NV_PMC_BOOT_1_VGPU_VF
        );
        assert_eq!(
            session.bar0_read32(bar0_reg::PMC_BOOT_1),
            NV_PMC_BOOT_1_VGPU_VF
        );

        // Setup handshake
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 10,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        // Teardown updates requestId in CTRL_BUF and writes VALIDITY_INVALID (0) to SCRATCH(2/3).
        wr_u32(&mut ctrl_bytes, 4, 11);
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_HI, 0, &mut backend)
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, 0, &mut backend)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        let mut resp_bytes = [0u8; VgpuGspResponseBuf::WIRE_HEADER_BYTES];
        backend.read_guest_mem(RESP_GPA, &mut resp_bytes).unwrap();
        let resp = VgpuGspResponseBuf::decode_header(&resp_bytes).unwrap();
        assert_eq!(resp.response_id, 11);
        assert!(!session.setup_complete);
        // Probe quirk resets on teardown so subsequent driver reload works.
        assert_eq!(session.bar0_read32(bar0_reg::PMC_BOOT_1), 0);
        assert_eq!(
            session.bar0_read32(bar0_reg::PMC_BOOT_1),
            NV_PMC_BOOT_1_VGPU_VF
        );
    }

    fn setup_test_session(session: &mut VgpuSession, backend: &mut MockVgpuHostBackend) {
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(SHM_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(EVT_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                backend,
            )
            .unwrap();
    }

    #[test]
    fn alloc_structs_offsets_and_extended_control_alloc_framing() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);
        setup_test_session(&mut session, &mut backend);

        // 1. ALLOC_SHARE_DEVICE (32): params at +0x10, repacked into NV0080_ALLOC_PARAMETERS (56B).
        let mut share_dev = [0u8; 0x40];
        wr_u32(&mut share_dev, 0x00, 0xc1d0_0001);
        wr_u32(&mut share_dev, 0x04, 0x0080_0001);
        wr_u32(&mut share_dev, 0x08, rm_class::NV01_DEVICE_0);
        // NV_DEVICE_ALLOCATION_PARAMETERS_v03_00 at +0x10: vaMode at +0x20 (so payload +0x30).
        wr_u32(&mut share_dev, 0x30, 2);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            2,
            1,
            vgpu_func::ALLOC_SHARE_DEVICE,
            &share_dev,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_alloc_host_class, rm_class::NV01_DEVICE_0);
        assert_eq!(backend.last_alloc_params_len, 56);
        assert_eq!(backend.last_alloc_dev_va_mode, 2);

        // 2. ALLOC_SUBDEVICE (19): hClient@0x08, status@0x20.
        let mut subdev = [0u8; 40];
        wr_u32(&mut subdev, 0x00, 0);
        wr_u32(&mut subdev, 0x08, 0xc1d0_0001);
        wr_u32(&mut subdev, 0x0c, 0x0080_0001);
        wr_u32(&mut subdev, 0x10, 0x2080_0001);
        wr_u32(&mut subdev, 0x14, rm_class::NV20_SUBDEVICE_0);
        wr_u32(&mut subdev, 0x20, 0xdead_beef);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            3,
            2,
            vgpu_func::ALLOC_SUBDEVICE,
            &subdev,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_alloc_host_class, rm_class::NV20_SUBDEVICE_0);
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 0x20), rpc_result::SUCCESS);

        // 3. ALLOC_OBJECT (9) for FERMI_VASPACE_A: params at +0x18, repacked to 56B SDK struct.
        let mut obj = [0u8; 24 + 40];
        wr_u32(&mut obj, 0x00, 0xc1d0_0001);
        wr_u32(&mut obj, 0x04, 0x0080_0001);
        wr_u32(&mut obj, 0x08, 0x90f1_0001);
        wr_u32(&mut obj, 0x0c, rm_class::FERMI_VASPACE_A);
        wr_u32(&mut obj, 0x10, 40);
        wr_u64(&mut obj, 24 + 0x18, 0x0000_0001_0000_0000); // vaBase
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            4,
            3,
            vgpu_func::ALLOC_OBJECT,
            &obj,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_alloc_host_class, rm_class::FERMI_VASPACE_A);
        assert_eq!(backend.last_alloc_params_len, 56);
        assert_eq!(backend.last_alloc_vas_va_base, 0x0000_0001_0000_0000);

        // 4. RM_API_CONTROL (204): fixed rpc.length = 72, real params at payload+0x20 (> 8 bytes!).
        let mut frame = [0u8; 256];
        let hdr = RpcHeader::request(vgpu_func::RM_API_CONTROL, 40, 4, 1);
        hdr.encode(&mut frame[..RPC_HEADER_BYTES]).unwrap();
        wr_u32(&mut frame, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut frame, RPC_HEADER_BYTES + 0x04, 0x2080_0001);
        wr_u32(&mut frame, RPC_HEADER_BYTES + 0x08, 0x2080_9999);
        wr_u32(&mut frame, RPC_HEADER_BYTES + 0x18, 64); // paramsSize = 64
        wr_u32(&mut frame, RPC_HEADER_BYTES + 0x1c, 0xffff_ffff);
        backend
            .write_guest_mem(MSG_GPA, &frame[..RPC_HEADER_BYTES + 0x20 + 64])
            .unwrap();
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 5);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        assert_eq!(backend.last_control_params_len, 64);
        let mut out_buf = [0u8; 256];
        backend
            .read_guest_mem(MSG_GPA, &mut out_buf[..RPC_HEADER_BYTES + 0x20 + 64])
            .unwrap();
        assert_eq!(
            rd_u32(&out_buf, RPC_HEADER_BYTES + 0x1c),
            rpc_result::SUCCESS
        );
        assert_eq!(rd_u32(&out_buf, RPC_HEADER_BYTES + 0x20 + 60), 0xcafe_babe);

        // 5. GSP_RM_ALLOC (103): fixed rpc.length = 64, real paramsSize = 48 at payload+0x20.
        let mut gsp_alloc = [0u8; 256];
        let hdr = RpcHeader::request(vgpu_func::GSP_RM_ALLOC, 32, 5, 1);
        hdr.encode(&mut gsp_alloc[..RPC_HEADER_BYTES]).unwrap();
        wr_u32(&mut gsp_alloc, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut gsp_alloc, RPC_HEADER_BYTES + 0x04, 0x0080_0001);
        wr_u32(&mut gsp_alloc, RPC_HEADER_BYTES + 0x08, 0xc997_0001);
        wr_u32(&mut gsp_alloc, RPC_HEADER_BYTES + 0x0c, rm_class::ADA_A);
        wr_u32(&mut gsp_alloc, RPC_HEADER_BYTES + 0x14, 48);
        backend
            .write_guest_mem(MSG_GPA, &gsp_alloc[..RPC_HEADER_BYTES + 0x20 + 48])
            .unwrap();
        wr_u32(&mut req_id, 0, 6);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        assert_eq!(backend.last_alloc_host_class, rm_class::AMPERE_B);
        assert_eq!(backend.last_alloc_params_len, 48);

        // 6. UNMAP_MEMORY_DMA (15): status written at +0x28.
        let mut unmap = [0u8; 48];
        wr_u32(&mut unmap, 0x00, 0xc1d0_0001);
        wr_u64(&mut unmap, 0x20, 0x2000);
        wr_u32(&mut unmap, 0x28, 0xdead_beef);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            7,
            6,
            vgpu_func::UNMAP_MEMORY_DMA,
            &unmap,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.dma_unmap_count, 1);
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 0x28), rpc_result::SUCCESS);

        // 7. CTRL_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB (155) -> RM control 0x20801118 (24B params).
        let mut zombie = [0u8; 8 + 24];
        wr_u32(&mut zombie, 0x00, 0xc1d0_0001);
        wr_u32(&mut zombie, 0x04, 0x2080_0001);
        wr_u64(&mut zombie, 0x08, 0x0010_0000); // base
        wr_u64(&mut zombie, 0x10, 0x1000); // size
        wr_u32(&mut zombie, 0x18, 2); // ADDR_FBMEM
        wr_u32(&mut zombie, 0x1c, 1); // UNCACHED
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            8,
            7,
            vgpu_func::CTRL_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB,
            &zombie,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(
            backend.last_control_cmd,
            CTRL_CMD_FIFO_SETUP_VF_ZOMBIE_SUBCTX_PDB
        );
        assert_eq!(backend.last_control_params_len, 24);
    }

    #[test]
    fn continuation_record_reassembles_large_alloc_memory() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);
        setup_test_session(&mut session, &mut backend);

        // 600 PTEs -> payload = 0x40 + 600*8 = 4864 bytes -> total = 32 + 4864 = 4896 (> 4096).
        let pte_count = 600usize;
        let total_len = RPC_HEADER_BYTES + 0x40 + pte_count * 8;
        let mut full = [0u8; 5120];
        let p_hdr = RpcHeader::request(
            vgpu_func::ALLOC_MEMORY,
            (total_len - RPC_HEADER_BYTES) as u32,
            10,
            1,
        );
        p_hdr.encode(&mut full[..RPC_HEADER_BYTES]).unwrap();
        wr_u32(&mut full, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x04, 0x0080_0001);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x08, 0x0040_0001);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x0c, 0x0040);
        wr_u64(
            &mut full,
            RPC_HEADER_BYTES + 0x20,
            (pte_count as u64) * 4096,
        );
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x28, pte_count as u32);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x38, (pte_count as u32) << 16);
        for i in 0..pte_count {
            wr_u64(
                &mut full,
                RPC_HEADER_BYTES + 0x40 + i * 8,
                0x1000 + i as u64,
            );
        }

        // Packet 0: first 4096 bytes with rpc.length = 4096.
        let mut pkt0 = [0u8; 4096];
        pkt0.copy_from_slice(&full[..4096]);
        let mut pkt0_hdr = p_hdr;
        pkt0_hdr.length = 4096;
        pkt0_hdr.encode(&mut pkt0[..RPC_HEADER_BYTES]).unwrap();
        backend.write_guest_mem(MSG_GPA, &pkt0).unwrap();
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 20);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        // Not dispatched yet: responseId must still be 1 (from setup).
        assert_eq!(backend.alloc_mem_count, 0);
        let mut resp_id = [0u8; 4];
        backend.read_guest_mem(RESP_GPA, &mut resp_id).unwrap();
        assert_eq!(rd_u32(&resp_id, 0), 1);

        // Packet 1: CONTINUATION_RECORD with remaining 800 bytes.
        let rem = total_len - 4096;
        let mut pkt1 = [0u8; 1024];
        let c_hdr = RpcHeader::request(vgpu_func::CONTINUATION_RECORD, rem as u32, 11, 1);
        c_hdr.encode(&mut pkt1[..RPC_HEADER_BYTES]).unwrap();
        pkt1[RPC_HEADER_BYTES..RPC_HEADER_BYTES + rem].copy_from_slice(&full[4096..total_len]);
        backend
            .write_guest_mem(MSG_GPA, &pkt1[..RPC_HEADER_BYTES + rem])
            .unwrap();
        wr_u32(&mut req_id, 0, 21);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();

        assert_eq!(backend.alloc_mem_count, 1);
        assert_eq!(backend.last_alloc_mem_ptes, pte_count);
        assert_eq!(backend.last_alloc_mem_first_pfn, 0x1000);
        backend.read_guest_mem(RESP_GPA, &mut resp_id).unwrap();
        assert_eq!(rd_u32(&resp_id, 0), 21);
        assert_ne!(
            session.intr_leaf_pending[VF_CPU_DOORBELL_LEAF] & VF_CPU_DOORBELL_BIT,
            0
        );
    }

    #[test]
    fn fbmem_shared_event_buffers_and_dma_control_and_usermode_doorbell() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);

        // Setup with sharedMem and eventBuf in ADDR_FBMEM (aperture=2).
        let fb_shared_addr =
            0x1000_0000u64 | 0x1 | (2u64 << 1) | ((VgpuBufSize::Size8K as u64) << 3);
        let fb_event_addr =
            0x1001_0000u64 | 0x1 | (2u64 << 1) | ((VgpuBufSize::Size4K as u64) << 3);
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: fb_shared_addr,
                bar2_offset: 0x1000,
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: fb_event_addr,
                bar2_offset: 0x3000,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        assert_eq!(session.shared_mem_aperture, VgpuBufAperture::Fbmem);
        assert_eq!(session.shared_mem_bar2_offset, 0x1000);
        assert_eq!(session.event_buf_aperture, VgpuBufAperture::Fbmem);
        assert_eq!(session.event_buf_bar2_offset, 0x3000);

        // Write to FBMEM sharedMem and inject an event into FBMEM eventBuf.
        session
            .write_shared_mem_at(&mut backend, 0x90, &[0x03, 0, 0, 0])
            .unwrap();
        let mut pstate_read = [0u8; 4];
        backend.read_guest_fbmem(0x1090, &mut pstate_read).unwrap();
        assert_eq!(pstate_read, [0x03, 0, 0, 0]);

        let evt = VgpuEventBufEntry {
            h_client: 0xc1d0_0001,
            h_object: 0x2080_0001,
            notify_index: 1,
            flags: (4u32 << 16) | 1,
            status: 0,
            ..VgpuEventBufEntry::default()
        };
        session.inject_vgpu_event(&evt, &mut backend).unwrap();
        assert_eq!(session.put_event_buf, 1);
        let mut raw_evt = [0u8; VgpuEventBufEntry::WIRE_BYTES];
        backend.read_guest_fbmem(0x3000, &mut raw_evt).unwrap();
        assert_eq!(VgpuEventBufEntry::decode(&raw_evt).unwrap(), evt);

        // Verify VF_USERMODE_DOORBELL (0x30090) & 0x30080..0x30094 forwarding.
        session
            .bar0_write32(bar0_reg::VF_USERMODE_DOORBELL, 0x0002_0007, &mut backend)
            .unwrap();
        assert_eq!(backend.hw_doorbell_writes, 1);
        assert_eq!(backend.last_hw_doorbell_val, 0x0002_0007);
        assert_eq!(
            session.bar0_read32_with_backend(bar0_reg::VF_USERMODE_TIME_0, &mut backend),
            0x1234_5678
        );
        assert_eq!(
            session.bar0_read32_with_backend(bar0_reg::VF_USERMODE_DOORBELL, &mut backend),
            0x0002_0007
        );

        // Verify SET_GUEST_SYSTEM_INFO_EXT (64) & rpcDmaControl_wrapper commands (210, 186, 121, 97, 209, 142, 144, 145).
        let mut ext = [0u8; 0x110];
        wr_u32(&mut ext, 0x100, 0x0001);
        ext[0x104] = 0x07;
        ext[0x106] = 0x04;
        wr_u32(&mut ext, 0x10c, 1);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            2,
            1,
            vgpu_func::SET_GUEST_SYSTEM_INFO_EXT,
            &ext,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.sysinfo_ext_count, 1);
        assert_eq!(session.guest_clk_domain_enum_style, 1);

        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            3,
            2,
            vgpu_func::GET_BRAND_CAPS,
            &[0u8; 4],
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES), 1);

        let mut token_req = [0u8; 12];
        wr_u32(&mut token_req, 0, 0xc1d0_0001);
        wr_u32(&mut token_req, 4, 0xc56f_0001);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            4,
            3,
            vgpu_func::CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN,
            &token_req,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 8), 0x0002_0007);

        let mut sched_req = [0u8; 16];
        wr_u32(&mut sched_req, 0, 0xc1d0_0001);
        wr_u32(&mut sched_req, 4, 0xc56f_0001);
        wr_u32(&mut sched_req, 8, CTRL_CMD_CH_GPFIFO_SCHEDULE);
        sched_req[12] = 1;
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            5,
            4,
            vgpu_func::CTRL_GPFIFO_SCHEDULE,
            &sched_req,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_control_cmd, CTRL_CMD_CH_GPFIFO_SCHEDULE);

        let mut chan_req = [0u8; 0xf4];
        wr_u32(&mut chan_req, 0x00, 0xc1d0_0001);
        wr_u32(&mut chan_req, 0x04, 0x0080_0001);
        wr_u32(&mut chan_req, 0x08, 0xc86f_0001);
        wr_u32(&mut chan_req, 0x0c, rm_class::HOPPER_CHANNEL_GPFIFO_A);
        let (h, out) = send_vrpc(
            &mut session,
            &mut backend,
            6,
            5,
            vgpu_func::ALLOC_CHANNEL_DMA,
            &chan_req,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(
            backend.last_alloc_host_class,
            rm_class::AMPERE_CHANNEL_GPFIFO_A
        );
        assert_eq!(rd_u32(&out, RPC_HEADER_BYTES + 0xf0), 7);
    }

    #[test]
    fn event_ring_geometry_full_check_cursor_atomicity_and_buffer_bounds() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);

        // Configure 128 KiB event buffer, 4 KiB shared memory; raw ring still caps at 102 entries.
        let ctrl_encoded = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        let mut ctrl_bytes = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(SHM_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(BASE_GPA + 0x5000, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_bytes)
        .unwrap();
        backend.write_guest_mem(CTRL_GPA, &ctrl_bytes).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_encoded >> 32) as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                ctrl_encoded as u32,
                &mut backend,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut backend,
            )
            .unwrap();

        // Accessor bounds: ending exactly at 4096 succeeds; crossing 4096 fails.
        let mut b1 = [0u8; 1];
        assert!(session
            .read_shared_mem_at(&mut backend, 4095, &mut b1)
            .is_ok());
        let mut b2 = [0u8; 2];
        assert_eq!(
            session.read_shared_mem_at(&mut backend, 4095, &mut b2),
            Err(-22)
        );
        assert_eq!(
            session.write_shared_mem_at(&mut backend, 4095, &b2),
            Err(-22)
        );

        // Enqueue 101 events (slots 0..=100, PUT=101) while guest GET=0 -> 102nd fails with -EAGAIN.
        let evt = VgpuEventBufEntry {
            h_client: 1,
            h_object: 2,
            ..VgpuEventBufEntry::default()
        };
        for expected_put in 1..VGPU_RAW_EVENT_RING_MAX_ENTRIES {
            session.inject_vgpu_event(&evt, &mut backend).unwrap();
            assert_eq!(session.put_event_buf, expected_put);
        }
        assert_eq!(session.inject_vgpu_event(&evt, &mut backend), Err(-11));
        assert_eq!(session.put_event_buf, VGPU_RAW_EVENT_RING_MAX_ENTRIES - 1);

        // Once guest advances GET to 1, PUT wraps 101 -> 0 cleanly (never 102!).
        let mut get_one = [0u8; 4];
        wr_u32(&mut get_one, 0, 1);
        backend.write_guest_mem(CTRL_GPA + 0x48, &get_one).unwrap();
        session.inject_vgpu_event(&evt, &mut backend).unwrap();
        assert_eq!(session.put_event_buf, 0);

        // Negotiated 4 KiB msgBuf rejects frames > 4096 bytes instead of truncating.
        let mut hdr_bytes = [0u8; RPC_HEADER_BYTES];
        let mut big_hdr = RpcHeader::request(vgpu_func::NOP, 4128 - RPC_HEADER_BYTES as u32, 1, 1);
        big_hdr.length = 4128;
        big_hdr.encode(&mut hdr_bytes).unwrap();
        backend.write_guest_mem(MSG_GPA, &hdr_bytes).unwrap();
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 2);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        backend.read_guest_mem(MSG_GPA, &mut hdr_bytes).unwrap();
        assert_eq!(
            RpcHeader::decode(&hdr_bytes).unwrap().rpc_result,
            rpc_result::RPC_INVALID_MESSAGE_FORMAT
        );
    }

    #[test]
    fn fragmented_bidirectional_control_kind_override_schedule_padding_and_fail_closed_defaults() {
        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut backend = MockVgpuHostBackend::new(BASE_GPA);
        setup_test_session(&mut session, &mut backend);

        // 1. MAP_MEMORY_DMA passes kindOverride at +0x24.
        let mut dma_map = [0u8; 0x38];
        wr_u32(&mut dma_map, 0x00, 0xc1d0_0001);
        wr_u32(&mut dma_map, 0x24, 0x0000_0006); // kindOverride = KIND_GENERIC_MEMORY
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            2,
            1,
            vgpu_func::MAP_MEMORY_DMA,
            &dma_map,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_dma_map_kind_override, 0x06);

        // 2. CTRL_GPFIFO_SCHEDULE ignores nonzero alignment padding at +0x0d/+0x0e.
        let mut sched = [0u8; 16];
        wr_u32(&mut sched, 0, 0xc1d0_0001);
        wr_u32(&mut sched, 4, 0xc56f_0001);
        wr_u32(&mut sched, 8, CTRL_CMD_CH_GPFIFO_SCHEDULE);
        sched[0x0c] = 1;
        sched[0x0d] = 0xaa;
        sched[0x0e] = 0xbb;
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            3,
            2,
            vgpu_func::CTRL_GPFIFO_SCHEDULE,
            &sched,
        );
        assert_eq!(h.rpc_result, rpc_result::SUCCESS);
        assert_eq!(backend.last_sched_params, [1, 0, 0]);

        // 3. Unimplemented state-changing RPCs & default static-data stubs return NOT_SUPPORTED.
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            4,
            3,
            vgpu_func::SET_PAGE_DIRECTORY,
            &[0u8; 16],
        );
        assert_eq!(h.rpc_result, rpc_result::NOT_SUPPORTED);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            5,
            4,
            vgpu_func::REGISTER_VIRTUAL_EVENT_BUFFER,
            &[0u8; 16],
        );
        assert_eq!(h.rpc_result, rpc_result::NOT_SUPPORTED);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            6,
            5,
            vgpu_func::GET_STATIC_DATA,
            &[0u8; 16],
        );
        assert_eq!(h.rpc_result, rpc_result::NOT_SUPPORTED);
        let (h, _) = send_vrpc(
            &mut session,
            &mut backend,
            7,
            6,
            vgpu_func::GET_GSP_STATIC_INFO,
            &[0u8; 16],
        );
        assert_eq!(h.rpc_result, rpc_result::NOT_SUPPORTED);

        // 4. Fragmented bidirectional GSP_RM_CONTROL (>4096 bytes) returns output tail past 4096.
        let params_size = 4600usize;
        let total_len = RPC_HEADER_BYTES + 0x28 + params_size;
        let mut full = [0u8; 5120];
        let p_hdr = RpcHeader::request(
            vgpu_func::GSP_RM_CONTROL,
            (total_len - RPC_HEADER_BYTES) as u32,
            20,
            1,
        );
        p_hdr.encode(&mut full[..RPC_HEADER_BYTES]).unwrap();
        wr_u32(&mut full, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x04, 0x2080_0001);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x08, 0x2080_9999);
        wr_u32(&mut full, RPC_HEADER_BYTES + 0x10, params_size as u32);

        let mut pkt0 = [0u8; 4096];
        pkt0.copy_from_slice(&full[..4096]);
        let mut pkt0_hdr = p_hdr;
        pkt0_hdr.length = 4096;
        pkt0_hdr.encode(&mut pkt0[..RPC_HEADER_BYTES]).unwrap();
        backend.write_guest_mem(MSG_GPA, &pkt0).unwrap();
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 30);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();

        // Oversized continuation (rem + 8) is rejected without dispatching.
        let rem = total_len - 4096;
        let mut bad_pkt1 = [0u8; 1024];
        let bad_c_hdr = RpcHeader::request(vgpu_func::CONTINUATION_RECORD, (rem + 8) as u32, 21, 1);
        bad_c_hdr.encode(&mut bad_pkt1[..RPC_HEADER_BYTES]).unwrap();
        backend
            .write_guest_mem(MSG_GPA, &bad_pkt1[..RPC_HEADER_BYTES + rem + 8])
            .unwrap();
        wr_u32(&mut req_id, 0, 31);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let ctrl_before = backend.control_count;
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        assert_eq!(backend.control_count, ctrl_before);
        let mut err_hdr_bytes = [0u8; RPC_HEADER_BYTES];
        backend.read_guest_mem(MSG_GPA, &mut err_hdr_bytes).unwrap();
        assert_eq!(
            RpcHeader::decode(&err_hdr_bytes).unwrap().rpc_result,
            rpc_result::RPC_INVALID_MESSAGE_FORMAT
        );

        // Resend packet 0 + exact-length continuation -> reply contains backend bytes past 4096.
        backend.write_guest_mem(MSG_GPA, &pkt0).unwrap();
        wr_u32(&mut req_id, 0, 32);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();
        let mut pkt1 = [0u8; 1024];
        let c_hdr = RpcHeader::request(vgpu_func::CONTINUATION_RECORD, rem as u32, 21, 1);
        c_hdr.encode(&mut pkt1[..RPC_HEADER_BYTES]).unwrap();
        pkt1[RPC_HEADER_BYTES..RPC_HEADER_BYTES + rem].copy_from_slice(&full[4096..total_len]);
        backend
            .write_guest_mem(MSG_GPA, &pkt1[..RPC_HEADER_BYTES + rem])
            .unwrap();
        wr_u32(&mut req_id, 0, 33);
        backend.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut backend,
            )
            .unwrap();

        let mut reply = [0u8; 5120];
        backend
            .read_guest_mem(MSG_GPA, &mut reply[..total_len])
            .unwrap();
        let reply_hdr = RpcHeader::decode(&reply[..RPC_HEADER_BYTES]).unwrap();
        assert_eq!(reply_hdr.rpc_result, rpc_result::SUCCESS);
        assert_eq!(reply_hdr.length as usize, total_len);
        assert_eq!(rd_u32(&reply, RPC_HEADER_BYTES + 0x28 + 60), 0xcafe_babe);
        assert_eq!(rd_u32(&reply, RPC_HEADER_BYTES + 0x28 + 4500), 0xfeed_face);
    }

    #[test]
    fn setup_replacement_and_teardown_ack_preserve_state_on_io_failure() {
        struct FailRespWriteBackend {
            inner: MockVgpuHostBackend,
            fail_write_gpa: Option<u64>,
        }
        impl VgpuHostBackend for FailRespWriteBackend {
            fn read_guest_mem(&mut self, gpa: u64, dst: &mut [u8]) -> Result<(), i32> {
                self.inner.read_guest_mem(gpa, dst)
            }
            fn write_guest_mem(&mut self, gpa: u64, src: &[u8]) -> Result<(), i32> {
                if self.fail_write_gpa == Some(gpa) {
                    return Err(-5);
                }
                self.inner.write_guest_mem(gpa, src)
            }
            fn inject_irq(&mut self, vector: u32) {
                self.inner.inject_irq(vector);
            }
            fn rm_alloc(&mut self, c: u32, p: u32, o: u32, hc: u32, params: &mut [u8]) -> u32 {
                self.inner.rm_alloc(c, p, o, hc, params)
            }
            fn rm_free(&mut self, c: u32, p: u32, o: u32) -> u32 {
                self.inner.rm_free(c, p, o)
            }
            fn rm_control(&mut self, c: u32, o: u32, cmd: u32, params: &mut [u8]) -> u32 {
                self.inner.rm_control(c, o, cmd, params)
            }
            fn rm_dup_object(&mut self, c: u32, p: u32, o: u32, cs: u32, os: u32, f: u32) -> u32 {
                self.inner.rm_dup_object(c, p, o, cs, os, f)
            }
        }

        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut mock = MockVgpuHostBackend::new(BASE_GPA);
        setup_test_session(&mut session, &mut mock);
        let handshakes_a = session.stats.setup_handshakes;

        // Replacement setup B whose response-header write fails must leave setup A intact.
        let resp_b_gpa = BASE_GPA + 0x6000;
        let mut ctrl_b = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 99,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(resp_b_gpa, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_b)
        .unwrap();
        mock.write_guest_mem(CTRL_GPA, &ctrl_b).unwrap();
        let mut fb = FailRespWriteBackend {
            inner: mock,
            fail_write_gpa: Some(resp_b_gpa),
        };
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb
            ),
            Err(-5)
        );
        assert_eq!(session.response_buf_gpa, Some(RESP_GPA));
        assert_eq!(session.msg_buf_bytes, 128 * 1024);
        assert_eq!(session.stats.setup_handshakes, handshakes_a);

        // Teardown with failing response write returns Err and keeps ctrl/resp GPAs for retry.
        let mut ctrl_td = [0u8; 0x80];
        wr_u32(&mut ctrl_td, 4, 77);
        fb.inner.write_guest_mem(CTRL_GPA, &ctrl_td).unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_HI, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, 0, &mut fb)
            .unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb
            ),
            Err(-5)
        );
        assert_eq!(session.ctrl_buf_gpa, Some(CTRL_GPA));
        assert_eq!(session.response_buf_gpa, Some(RESP_GPA));
        assert!(session.teardown_pending);
        assert!(!session.setup_complete);
        // While teardown is pending, neither RPC dispatch, event injection, direct shared/event
        // buffer accessors, nor a replacement setup may touch retiring buffers or overwrite
        // pending teardown handshake addresses.
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-19)
        );
        assert_eq!(
            session.inject_vgpu_event(&VgpuEventBufEntry::default(), &mut fb),
            Err(-19)
        );
        let mut scratch_byte = [0u8; 1];
        assert_eq!(
            session.read_shared_mem_at(&mut fb, 0, &mut scratch_byte),
            Err(-19)
        );
        assert_eq!(session.write_shared_mem_at(&mut fb, 0, &[0x5au8]), Err(-19));
        assert_eq!(
            session.read_event_buf_at(&mut fb, 0, &mut scratch_byte),
            Err(-19)
        );
        assert_eq!(session.write_event_buf_at(&mut fb, 0, &[0x5au8]), Err(-19));
        // Mutate requestId on CTRL_GPA to 99 while teardown ack is pending and attempt a valid
        // replacement setup -> must fail with -EBUSY (-16), and the subsequent teardown retry
        // must still acknowledge the originally captured requestId=77 (not 99).
        fb.fail_write_gpa = None;
        let mut mutated_req = [0u8; 4];
        wr_u32(&mut mutated_req, 0, 99);
        fb.inner
            .write_guest_mem(CTRL_GPA + 4, &mutated_req)
            .unwrap();
        let ctrl_b_gpa = BASE_GPA + 0x7000;
        fb.inner.write_guest_mem(ctrl_b_gpa, &ctrl_b).unwrap();
        let alt_ctrl_raw = VgpuGspBufAddr::encode_sysmem(ctrl_b_gpa, VgpuBufSize::Size4K);
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (alt_ctrl_raw >> 32) as u32,
                &mut fb,
            )
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_LO,
                alt_ctrl_raw as u32,
                &mut fb,
            )
            .unwrap();
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb
            ),
            Err(-16)
        );
        assert!(session.teardown_pending);
        assert_eq!(session.ctrl_buf_gpa, Some(CTRL_GPA));
        assert_eq!(session.response_buf_gpa, Some(RESP_GPA));

        // Restore invalid scratch and retry teardown after transient error -> succeeds and
        // writes exact original requestId=77 (ignoring mutated 99), clearing both GPAs.
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_HI, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();
        assert!(!session.teardown_pending);
        assert_eq!(session.ctrl_buf_gpa, None);
        assert_eq!(session.response_buf_gpa, None);
        let mut rbuf = [0u8; VgpuGspResponseBuf::WIRE_HEADER_BYTES];
        fb.inner.read_guest_mem(RESP_GPA, &mut rbuf).unwrap();
        assert_eq!(
            VgpuGspResponseBuf::decode_header(&rbuf)
                .unwrap()
                .response_id,
            77
        );

        // Setup must reject overlapping msgBuf and sharedMem/eventBuf ranges in the same aperture.
        let mut overlap_ctrl = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 101,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            shared_mem: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA + 0x1000, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut overlap_ctrl)
        .unwrap();
        fb.inner.write_guest_mem(CTRL_GPA, &overlap_ctrl).unwrap();
        let ctrl_raw = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_raw >> 32) as u32,
                &mut fb,
            )
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, ctrl_raw as u32, &mut fb)
            .unwrap();
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb
            ),
            Err(-22)
        );
        // Setup must also reject overlapping responseBuf and sysmem eventBuf ranges.
        let mut resp_event_overlap = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 102,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            event_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut resp_event_overlap)
        .unwrap();
        fb.inner
            .write_guest_mem(CTRL_GPA, &resp_event_overlap)
            .unwrap();
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb
            ),
            Err(-22)
        );
        assert!(!session.setup_complete);
    }

    #[test]
    fn error_ack_retry_publishes_response_id_without_dispatching_reply() {
        struct UnloadCountingBackend {
            inner: MockVgpuHostBackend,
            fail_write_gpa: Option<u64>,
            unload_calls: u32,
        }
        impl VgpuHostBackend for UnloadCountingBackend {
            fn read_guest_mem(&mut self, gpa: u64, dst: &mut [u8]) -> Result<(), i32> {
                self.inner.read_guest_mem(gpa, dst)
            }
            fn write_guest_mem(&mut self, gpa: u64, src: &[u8]) -> Result<(), i32> {
                if self.fail_write_gpa == Some(gpa) {
                    return Err(-5);
                }
                self.inner.write_guest_mem(gpa, src)
            }
            fn inject_irq(&mut self, vector: u32) {
                self.inner.inject_irq(vector);
            }
            fn rm_alloc(&mut self, c: u32, p: u32, o: u32, hc: u32, params: &mut [u8]) -> u32 {
                self.inner.rm_alloc(c, p, o, hc, params)
            }
            fn rm_free(&mut self, c: u32, p: u32, o: u32) -> u32 {
                self.inner.rm_free(c, p, o)
            }
            fn rm_control(&mut self, c: u32, o: u32, cmd: u32, params: &mut [u8]) -> u32 {
                self.inner.rm_control(c, o, cmd, params)
            }
            fn rm_dup_object(&mut self, c: u32, p: u32, o: u32, cs: u32, os: u32, f: u32) -> u32 {
                self.inner.rm_dup_object(c, p, o, cs, os, f)
            }
            fn unloading_guest_driver(&mut self, _in_pm: bool, _gc6: bool, _new_level: u32) -> u32 {
                self.unload_calls += 1;
                rpc_result::SUCCESS
            }
        }

        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut fb = UnloadCountingBackend {
            inner: MockVgpuHostBackend::new(BASE_GPA),
            fail_write_gpa: None,
            unload_calls: 0,
        };
        // Negotiate a 4 KiB msgBuf so a 4,128-byte UNLOADING_GUEST_DRIVER frame is rejected.
        let mut ctrl_buf = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_buf)
        .unwrap();
        fb.write_guest_mem(CTRL_GPA, &ctrl_buf).unwrap();
        let ctrl_raw = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_raw >> 32) as u32,
                &mut fb,
            )
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, ctrl_raw as u32, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();

        // Send oversized UNLOADING_GUEST_DRIVER (4,128 B > 4 KiB) with responseId write failing.
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 55);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let mut bad_hdr = [0u8; RPC_HEADER_BYTES];
        RpcHeader::request(vgpu_func::UNLOADING_GUEST_DRIVER, 4128, 9, 1)
            .encode(&mut bad_hdr)
            .unwrap();
        fb.write_guest_mem(MSG_GPA, &bad_hdr).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert_eq!(fb.unload_calls, 0);

        // Retry same request_id=55 after I/O recovers: must publish responseId without
        // dispatching the 32-byte error reply written into msgBuf as an unload request.
        fb.fail_write_gpa = None;
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.unload_calls, 0);
        assert_eq!(session.stats.rpc_errors, 1);
        assert_eq!(
            session.stats.last_rpc_result,
            rpc_result::RPC_INVALID_MESSAGE_FORMAT
        );
        let mut resp_id_out = [0u8; 4];
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 55);

        // A genuinely new request (request_id=56) still runs normal validation and dispatch.
        wr_u32(&mut req_id, 0, 56);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let mut good_hdr = [0u8; RPC_HEADER_BYTES];
        RpcHeader::request(
            vgpu_func::UNLOADING_GUEST_DRIVER,
            RPC_HEADER_BYTES as u32,
            10,
            1,
        )
        .encode(&mut good_hdr)
        .unwrap();
        fb.write_guest_mem(MSG_GPA, &good_hdr).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.unload_calls, 1);
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 56);

        // Separate case: submit a genuinely new request (request_id=58) IMMEDIATELY after
        // request_id=57's error-ack responseId write fails (while pending_rpc_reply is STILL set).
        // Request 58 must clear stale pending state, dispatch exactly once, and publish responseId=58.
        wr_u32(&mut req_id, 0, 57);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.write_guest_mem(MSG_GPA, &bad_hdr).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert!(session.pending_rpc_reply.is_some());
        fb.fail_write_gpa = None;
        wr_u32(&mut req_id, 0, 58);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.write_guest_mem(MSG_GPA, &good_hdr).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.unload_calls, 2);
        assert!(session.pending_rpc_reply.is_none());
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 58);
    }

    #[test]
    fn dispatched_rpc_and_continuation_retry_publish_without_redispatching() {
        struct StrictOnceBackend {
            inner: MockVgpuHostBackend,
            fail_write_gpa: Option<u64>,
            free_calls: u32,
            ctrl_calls: u32,
            retire_events: [(u32, bool); 4],
            retire_count: usize,
        }
        impl VgpuHostBackend for StrictOnceBackend {
            fn read_guest_mem(&mut self, gpa: u64, dst: &mut [u8]) -> Result<(), i32> {
                self.inner.read_guest_mem(gpa, dst)
            }
            fn write_guest_mem(&mut self, gpa: u64, src: &[u8]) -> Result<(), i32> {
                if self.fail_write_gpa == Some(gpa) {
                    return Err(-5);
                }
                self.inner.write_guest_mem(gpa, src)
            }
            fn inject_irq(&mut self, vector: u32) {
                self.inner.inject_irq(vector);
            }
            fn on_session_retire(&mut self, gfid: u32, had_unpublished_reply: bool) {
                if self.retire_count < self.retire_events.len() {
                    self.retire_events[self.retire_count] = (gfid, had_unpublished_reply);
                    self.retire_count += 1;
                }
            }
            fn rm_alloc(&mut self, c: u32, p: u32, o: u32, hc: u32, params: &mut [u8]) -> u32 {
                self.inner.rm_alloc(c, p, o, hc, params)
            }
            fn rm_free(&mut self, _c: u32, _p: u32, _o: u32) -> u32 {
                self.free_calls += 1;
                if self.free_calls == 1 {
                    rpc_result::SUCCESS
                } else {
                    // Any duplicate dispatch fails, matching non-idempotent RM FREE.
                    rpc_result::INVALID_STATE
                }
            }
            fn rm_control(&mut self, _c: u32, _o: u32, _cmd: u32, params: &mut [u8]) -> u32 {
                self.ctrl_calls += 1;
                if self.ctrl_calls != 1 {
                    return rpc_result::INVALID_STATE;
                }
                // Write a sentinel past the 4 KiB boundary in the continuation output buffer.
                if params.len() >= 5000 {
                    wr_u32(params, 4500, 0x1357_9bdf);
                }
                rpc_result::SUCCESS
            }
            fn rm_dup_object(&mut self, c: u32, p: u32, o: u32, cs: u32, os: u32, f: u32) -> u32 {
                self.inner.rm_dup_object(c, p, o, cs, os, f)
            }
        }

        let profile = VgpuStaticProfile::ga106_vgpu(256 * 1024 * 1024, None);
        let mut session = VgpuSession::new(1, profile);
        let mut fb = StrictOnceBackend {
            inner: MockVgpuHostBackend::new(BASE_GPA),
            fail_write_gpa: None,
            free_calls: 0,
            ctrl_calls: 0,
            retire_events: [(0, false); 4],
            retire_count: 0,
        };
        let mut ctrl_buf = [0u8; 0x80];
        VgpuGspCtrlBuf {
            version: VGPU_GSP_CTRL_BUF_V2_VERSION,
            request_id: 1,
            response_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(RESP_GPA, VgpuBufSize::Size4K),
                bar2_offset: 0,
            },
            msg_buf: VgpuGspBufAddr {
                raw_addr: VgpuGspBufAddr::encode_sysmem(MSG_GPA, VgpuBufSize::Size128K),
                bar2_offset: 0,
            },
            ..VgpuGspCtrlBuf::default()
        }
        .encode(&mut ctrl_buf)
        .unwrap();
        fb.write_guest_mem(CTRL_GPA, &ctrl_buf).unwrap();
        let ctrl_raw = VgpuGspBufAddr::encode_sysmem(CTRL_GPA, VgpuBufSize::Size4K);
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_raw >> 32) as u32,
                &mut fb,
            )
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, ctrl_raw as u32, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();

        // 1. Single-frame FREE RPC: fail responseId write -> retry must NOT call rm_free again.
        let mut req_id = [0u8; 4];
        wr_u32(&mut req_id, 0, 81);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let mut free_frame = [0u8; RPC_HEADER_BYTES + 16];
        RpcHeader::request(vgpu_func::FREE, 16, 1, 1)
            .encode(&mut free_frame[..RPC_HEADER_BYTES])
            .unwrap();
        wr_u32(&mut free_frame, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut free_frame, RPC_HEADER_BYTES + 4, 0xc1d0_0002);
        wr_u32(&mut free_frame, RPC_HEADER_BYTES + 8, 0xc1d0_0003);
        fb.write_guest_mem(MSG_GPA, &free_frame).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert_eq!(fb.free_calls, 1);
        fb.fail_write_gpa = None;
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.free_calls, 1);
        assert_eq!(session.stats.last_rpc_result, rpc_result::SUCCESS);
        let mut resp_id_out = [0u8; 4];
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 81);

        // 2. Completed continuation GSP_RM_CONTROL (> 4 KiB): fail msgBuf reply write first,
        //    then fail responseId write -> retries resume publication and deliver output bytes
        //    past 4096 while calling rm_control strictly once.
        let params_size = 5000usize;
        let total_len = RPC_HEADER_BYTES + 0x28 + params_size;
        let first_len = VGPU_MAX_SINGLE_RPC_BYTES;
        let cont_payload_len = total_len - first_len;

        // First fragment
        wr_u32(&mut req_id, 0, 82);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let mut frag1 = [0u8; VGPU_MAX_SINGLE_RPC_BYTES];
        RpcHeader::request(
            vgpu_func::GSP_RM_CONTROL,
            (first_len - RPC_HEADER_BYTES) as u32,
            20,
            1,
        )
        .encode(&mut frag1[..RPC_HEADER_BYTES])
        .unwrap();
        wr_u32(&mut frag1, RPC_HEADER_BYTES, 0xc1d0_0001);
        wr_u32(&mut frag1, RPC_HEADER_BYTES + 4, 0xc1d0_0002);
        wr_u32(&mut frag1, RPC_HEADER_BYTES + 8, 0x2080_9999);
        wr_u32(&mut frag1, RPC_HEADER_BYTES + 0x10, params_size as u32);
        fb.write_guest_mem(MSG_GPA, &frag1).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.ctrl_calls, 0);

        // Final continuation fragment: fail msgBuf reply write first!
        wr_u32(&mut req_id, 0, 83);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        let mut frag2 = [0u8; 2048];
        let frag2_len = RPC_HEADER_BYTES + cont_payload_len;
        RpcHeader::request(
            vgpu_func::CONTINUATION_RECORD,
            cont_payload_len as u32,
            21,
            1,
        )
        .encode(&mut frag2[..RPC_HEADER_BYTES])
        .unwrap();
        fb.write_guest_mem(MSG_GPA, &frag2[..frag2_len]).unwrap();
        fb.fail_write_gpa = Some(MSG_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert_eq!(fb.ctrl_calls, 1);

        // Retry 1: msgBuf succeeds, responseId fails.
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert_eq!(fb.ctrl_calls, 1);

        // Retry 2: even if msgBuf was clobbered while responseId was pending, retry rewrites
        // the saved reply frame before publishing responseId, keeping output past 4096 intact.
        fb.fail_write_gpa = None;
        fb.write_guest_mem(MSG_GPA, &[0xeeu8; 64]).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.ctrl_calls, 1);
        assert_eq!(session.stats.last_rpc_result, rpc_result::SUCCESS);
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 83);
        let mut out_reply = [0u8; 6144];
        fb.read_guest_mem(MSG_GPA, &mut out_reply[..total_len])
            .unwrap();
        let out_hdr = RpcHeader::decode(&out_reply[..RPC_HEADER_BYTES]).unwrap();
        assert_eq!(out_hdr.rpc_result, rpc_result::SUCCESS);
        assert_eq!(
            rd_u32(&out_reply, RPC_HEADER_BYTES + 0x28 + 4500),
            0x1357_9bdf
        );

        // 3. Retiring a session while an RPC reply is still unpublished notifies `on_session_retire`
        //    with `had_unpublished_reply = true` so the backend can reconcile host state.
        wr_u32(&mut req_id, 0, 84);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.write_guest_mem(MSG_GPA, &free_frame).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert!(session.has_pending_rpc_reply());
        fb.fail_write_gpa = None;
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_HI, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();
        assert!(!session.has_pending_rpc_reply());
        assert_eq!(fb.retire_count, 1);
        assert_eq!(fb.retire_events[0], (1, true));

        // 4. Re-setup session: test readback-verified retry when msgBuf becomes unwritable
        //    after the reply was written (succeeds when intact, fails when mutated), and
        //    test abandoned RPC completion reporting on retirement after a different requestId.
        fb.write_guest_mem(CTRL_GPA, &ctrl_buf).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_SCRATCH_GUEST_RPC_HI,
                (ctrl_raw >> 32) as u32,
                &mut fb,
            )
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, ctrl_raw as u32, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();

        // 4a. Attempt 1 writes reply to msgBuf, fails responseId. Guest mutates msgBuf while
        //     msgBuf writes also fail -> retry must reject ack and keep pending_rpc_reply.
        let prev_free_calls = fb.free_calls;
        wr_u32(&mut req_id, 0, 85);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.write_guest_mem(MSG_GPA, &free_frame).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert_eq!(fb.free_calls, prev_free_calls + 1);
        let mut saved_reply = [0u8; RPC_HEADER_BYTES + 16];
        fb.read_guest_mem(MSG_GPA, &mut saved_reply).unwrap();
        // Corrupt a byte in msgBuf and fail writes to MSG_GPA -> readback mismatch blocks ack.
        fb.fail_write_gpa = None;
        fb.write_guest_mem(MSG_GPA, &[0x99u8; 4]).unwrap();
        fb.fail_write_gpa = Some(MSG_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert!(session.has_pending_rpc_reply());
        // Restore exact saved reply bytes in msgBuf while keeping MSG_GPA unwritable ->
        // bounded readback confirms intact reply and publishes responseId without redispatch.
        fb.fail_write_gpa = None;
        fb.write_guest_mem(MSG_GPA, &saved_reply).unwrap();
        fb.fail_write_gpa = Some(MSG_GPA);
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.free_calls, prev_free_calls + 1);
        assert!(!session.has_pending_rpc_reply());
        fb.read_guest_mem(RESP_GPA, &mut resp_id_out).unwrap();
        assert_eq!(rd_u32(&resp_id_out, 0), 85);

        // 4b. Abandon an unpublished reply by issuing a different requestId that completes
        //     cleanly, then retire session -> `on_session_retire` must still receive `true`.
        wr_u32(&mut req_id, 0, 86);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.fail_write_gpa = None;
        fb.write_guest_mem(MSG_GPA, &free_frame).unwrap();
        fb.fail_write_gpa = Some(RESP_GPA);
        assert_eq!(
            session.bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            ),
            Err(-5)
        );
        assert!(session.has_pending_rpc_reply());
        // New requestId 87 abandons 86's pending reply and completes normally.
        fb.fail_write_gpa = None;
        wr_u32(&mut req_id, 0, 87);
        fb.write_guest_mem(CTRL_GPA + 4, &req_id).unwrap();
        fb.write_guest_mem(MSG_GPA, &free_frame).unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_MESSAGE,
                &mut fb,
            )
            .unwrap();
        assert!(!session.has_pending_rpc_reply());
        // Teardown must still report `had_unpublished_reply = true` due to abandoned req 86.
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_HI, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(bar0_reg::VF_SCRATCH_GUEST_RPC_LO, 0, &mut fb)
            .unwrap();
        session
            .bar0_write32(
                bar0_reg::VF_DOORBELL,
                doorbell_handle::VF_RPC_SETUP,
                &mut fb,
            )
            .unwrap();
        assert_eq!(fb.retire_count, 2);
        assert_eq!(fb.retire_events[1], (1, true));
    }
}
