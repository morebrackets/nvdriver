//! GSP-RM RPC message header (`_nv054965rm` / `_nv054967rm`) and message queue
//! element framing (`GSP_MSG_QUEUE_ELEMENT`) for Turing/Ampere/Ada/Hopper/Blackwell.
//!
//! Zero-allocation, `no_std`, bounds-checked wire encoding/decoding matching
//! `nv-kernel.o_binary` (580.178.04).
use crate::le::idx;
use nv_rs_abi::NvStatus;

/// `rpc_message_header_v` byte size (`0x20`).
pub const RPC_HEADER_BYTES: usize = 0x20;
/// `header_version` written by `_nv054965rm` (`3 << 24`).
pub const RPC_HEADER_VERSION: u32 = 0x0300_0000;
/// `signature` written by `_nv054965rm` (`"VRPC"` little-endian).
pub const RPC_SIGNATURE: u32 = 0x4350_5256;
/// Sentinel stored in `rpc_result` and `rpc_result_private` before dispatch.
pub const RPC_RESULT_SENTINEL: u32 = 0xffff_ffff;

/// `GSP_MSG_QUEUE_ELEMENT` header size (`0x30` bytes: 16B `authTagBuffer`, 16B `aadBuffer`,
/// 4B `checkSum`, 4B `seqNum`, 4B `elemCount`, 4B `reserved`; verified in `_nv000343rm`
/// and `_nv000342rm` `[A]`).
pub const MSG_ELEM_HEADER_BYTES: usize = 0x30;
/// Maximum `rpc_message_header_v.length` accepted by `_nv000343rm` / `_nv000342rm` (`0xffd0`,
/// so `MSG_ELEM_HEADER_BYTES + rpc.length <= 0x10000` = 64 KiB = 16 pages `[A]`).
pub const RPC_MAX_LENGTH: usize = 0xffd0;
/// GSP-RM queue element page stride (`4 KiB`).
pub const MSG_PAGE_BYTES: usize = 0x1000;
/// `NV_PGSP_QUEUE_HEAD(0)` BAR0 doorbell register (`_nv034199rm`/`_nv041429rm`, stride 8, count 8 `[A]`).
pub const NV_PGSP_QUEUE_HEAD_0: u32 = 0x0011_0c00;
/// `NV_PGSP_QUEUE_TAIL(0)` BAR0 command-queue tail register (`_nv034199rm`, stride 8, count 8 `[A]`).
pub const NV_PGSP_CMDQ_TAIL_0: u32 = 0x0011_0c04;
/// `NV_PGSP_MSGQ_HEAD(0)` BAR0 status-queue head register (`_nv034199rm`, stride 8, count 8 `[A]`).
pub const NV_PGSP_QUEUE_TAIL_0: u32 = 0x0011_0c80;
/// Canonical alias for `NV_PGSP_MSGQ_HEAD(0)` (`0x110c80`).
pub const NV_PGSP_MSGQ_HEAD_0: u32 = 0x0011_0c80;
/// `NV_PGSP_MSGQ_TAIL(0)` BAR0 status-queue tail register (`_nv034199rm`, stride 8, count 8 `[A]`).
pub const NV_PGSP_MSGQ_TAIL_0: u32 = 0x0011_0c84;
/// Maximum GSP queue count verified in `_nv041429rm` (`queue_id < 8`).
pub const GSP_QUEUE_COUNT: u32 = 8;

/// Computes `NV_PGSP_QUEUE_HEAD(queue_id)` matching `_nv041429rm` (`0x110c00 + queue_id * 8`).
pub const fn cmdq_head_reg(queue_id: u32) -> Option<u32> {
    if queue_id < GSP_QUEUE_COUNT {
        Some(NV_PGSP_QUEUE_HEAD_0 + queue_id * 8)
    } else {
        None
    }
}

/// Computes `NV_PGSP_MSGQ_HEAD(queue_id)` matching `_nv034199rm` (`0x110c80 + queue_id * 8`).
pub const fn msgq_head_reg(queue_id: u32) -> Option<u32> {
    if queue_id < GSP_QUEUE_COUNT {
        Some(NV_PGSP_QUEUE_TAIL_0 + queue_id * 8)
    } else {
        None
    }
}

/// GSP-RM wire protocol ABI version (`R580` = 580.178.04 legacy 0x30 XOR-checksum framing;
/// `R620` = 620.70.06 MCTP + NVDM + GMCAPI framing from `message_queue_priv.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GspAbiVersion {
    /// NVIDIA 580.178.04 (`0x30`-byte `GSP_MSG_QUEUE_ELEMENT` with XOR-fold checksum).
    R580,
    /// NVIDIA 620.70.06 (MCTP + NVDM transport header, optional 16B CC AEAD tag, GMCAPI + vGPU RPC).
    R620,
}

/// Default GSP-RM ABI for Turing–Blackwell–Rubin (`620.70.06`).
pub const DEFAULT_GSP_ABI: GspAbiVersion = GspAbiVersion::R620;

impl GspAbiVersion {
    /// Parses the `gsp_abi` module parameter, which takes only `580` or `620`.
    ///
    /// Anything else is rejected rather than coerced: the value selects how bytes
    /// are framed on the GSP queues, so a typo must not silently switch protocols.
    pub const fn from_module_param(value: u32) -> Option<Self> {
        match value {
            580 => Some(Self::R580),
            620 => Some(Self::R620),
            _ => None,
        }
    }
}

/// 620.70.06 MCTP/NVDM framing constants (`mctp_format.h`, `nvdm_format.h`, `message_queue_priv.h`).
pub const MCTP_MAGIC: u32 = 0x4d43_5450; // "MCTP"
pub const MCTP_MAGIC_SEEN: u32 = 0x5345_454e; // "SEEN"
pub const MCTP_HEADER_VERSION_1: u32 = 0x1;
pub const MCTP_MSG_HEADER_TYPE_VENDOR_PCI: u32 = 0x7e;
pub const MCTP_MSG_HEADER_VENDOR_ID_NV: u32 = 0x10de;
pub const NVDM_TYPE_RM_RPC: u8 = 0x25;
pub const NVDM_TYPE_GMCAPI: u8 = 0x26;
/// `GSP_MSG_QUEUE_ELEMENT_SIZE_NO_ENCRYPTION` (`16B MCTP/NVDM + 8B nvdmPayloadSize/reserved = 24B`).
pub const MSG_ELEM_HDR_620_NO_ENC: usize = 0x18;
/// `GSP_MSG_QUEUE_ELEMENT_SIZE_WITH_ENCRYPTION` (`24B + 16B authTag = 40B`).
pub const MSG_ELEM_HDR_620_WITH_ENC: usize = 0x28;
/// `GSP_MSG_QUEUE_ELEMENT_ENCRYPTION_OFFSET` (`+0x20`, start of encrypted region).
pub const MSG_ELEM_620_ENC_OFFSET: usize = 0x20;
/// `queueElementSizeMax` (`RM_PAGE_SIZE * 16`, `gspMsgQueueInit` in `message_queue_cpu.c`): one queue
/// element is at most 64 KiB.
pub const MSG_ELEM_MAX_BYTES: usize = 0x1_0000;
/// Largest `rpc_message_header_v.length` a plaintext 620 element carries: `gspMsgQueueGetMaxRpcSize`
/// with `GSP_MSG_QUEUE_ELEMENT_SIZE_NO_ENCRYPTION` (`0x10000 - 0x18 = 0xffe8`).
pub const RPC_MAX_LENGTH_620: usize = MSG_ELEM_MAX_BYTES - MSG_ELEM_HDR_620_NO_ENC;
/// Largest RPC an encrypted 620 element carries (`0x10000 - 0x28 = 0xffd8`): `GspMsgQueueSendCommand`
/// compares `queueElementHdrSize + size` against `queueElementSizeMax` for the header size in use.
pub const RPC_MAX_LENGTH_620_ENCRYPTED: usize = MSG_ELEM_MAX_BYTES - MSG_ELEM_HDR_620_WITH_ENC;
/// `sizeof(GMCAPI_HEADER)` (`0x28` = 40 bytes: `command`, `size`, `sequence`, `union`, `reserved[5]`).
pub const GMCAPI_HEADER_BYTES: usize = 0x28;
pub const GMCAPI_HEADER_COMMAND_ID_MASK: u32 = 0x00ff_ffff;
pub const GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE: u32 = 0x0100_0000;

/// Exact 615/620 `GMCAPI_COMMANDS` IDs (`gmcapi_table.h`).
pub mod gmcapi_cmd {
    // Category 0x01: GSP_MGMT
    pub const GSP_INIT: u32 = 0x0001_0001;
    pub const EXEC_GENERIC_BOOTLOADER: u32 = 0x0001_0002;
    pub const EXEC_HS_BINARY: u32 = 0x0001_0003;
    pub const GSP_SUSPEND: u32 = 0x0001_0004;
    pub const GSP_RESUME_DONE: u32 = 0x0001_0005;
    // Category 0x03: SCHED
    pub const SCHED_CONTROL: u32 = 0x0003_0001;
    pub const SCHED_RC_DONE: u32 = 0x0003_0002;
    pub const SCHED_RC_RECOVER_RUNLIST: u32 = 0x0003_0003;
    // Category 0x04: MEMORY_MGMT
    pub const MMU_FAULT_QUEUED: u32 = 0x0004_0001;
    // Category 0x05: GR (620+)
    pub const GR_GET_GOLDEN_CTX_IMAGE_INFO: u32 = 0x0005_0001;
    pub const GR_COPY_GOLDEN_CTX_IMAGE: u32 = 0x0005_0002;
}

/// Exact `mctpCreateTransportHeader(som, eom, seid, deid, seq)` (`mctp_format.h:82`).
#[inline]
pub const fn mctp_create_transport_header(som: u8, eom: u8, seid: u8, deid: u8, seq: u8) -> u32 {
    (MCTP_HEADER_VERSION_1 & 0xf)
        | (((deid as u32) & 0xff) << 8)
        | (((seid as u32) & 0xff) << 16)
        | (((seq as u32) & 0x3) << 28)
        | (((eom as u32) & 0x1) << 30)
        | (((som as u32) & 0x1) << 31)
}

/// Exact `mctpCreateNvdmHeader(nvdmType)` (`mctp_format.h:112`).
#[inline]
pub const fn mctp_create_nvdm_header(nvdm_type: u8) -> u32 {
    (MCTP_MSG_HEADER_TYPE_VENDOR_PCI & 0x7f)
        | ((MCTP_MSG_HEADER_VENDOR_ID_NV & 0xffff) << 8)
        | ((nvdm_type as u32) << 24)
}

/// Extracts `MCTP_HEADER_VERSION` (bits `3:0`).
#[inline]
pub const fn mctp_header_version(hdr: u32) -> u8 {
    (hdr & 0xf) as u8
}

/// Extracts `MCTP_MSG_HEADER_VENDOR_ID` (bits `23:8`).
#[inline]
pub const fn nvdm_header_vendor_id(hdr: u32) -> u16 {
    ((hdr >> 8) & 0xffff) as u16
}

/// Extracts `MCTP_MSG_HEADER_NVDM_TYPE` (bits `31:24`).
#[inline]
pub const fn nvdm_header_type(hdr: u32) -> u8 {
    ((hdr >> 24) & 0xff) as u8
}

/// Exact 580.178.04 & 620.70.06 `NV_VGPU_MSG_FUNCTION_*` IDs (`rpc_global_enums.h`).
pub mod func {
    pub const NOP: u32 = 0x00;
    pub const SET_GUEST_SYSTEM_INFO: u32 = 0x01;
    pub const ALLOC_ROOT: u32 = 0x02;
    pub const ALLOC_DEVICE: u32 = 0x03;
    pub const ALLOC_MEMORY: u32 = 0x04;
    pub const ALLOC_CTX_DMA: u32 = 0x05;
    pub const ALLOC_CHANNEL_DMA: u32 = 0x06;
    pub const MAP_MEMORY: u32 = 0x07;
    pub const BIND_CTX_DMA: u32 = 0x08;
    pub const ALLOC_OBJECT: u32 = 0x09;
    pub const FREE: u32 = 0x0a;
    pub const LOG: u32 = 0x0b;
    pub const ALLOC_VIDMEM: u32 = 0x0c;
    pub const UNMAP_MEMORY: u32 = 0x0d;
    pub const MAP_MEMORY_DMA: u32 = 0x0e;
    pub const UNMAP_MEMORY_DMA: u32 = 0x0f;
    pub const ALLOC_SUBDEVICE: u32 = 0x13;
    pub const DUP_OBJECT: u32 = 0x15;
    pub const IDLE_CHANNELS: u32 = 0x16;
    pub const UNLOADING_GUEST_DRIVER: u32 = 0x2f;
    pub const GET_GSP_STATIC_INFO: u32 = 0x41;
    pub const UPDATE_BAR_PDE: u32 = 0x46;
    pub const CONTINUATION_RECORD: u32 = 0x47;
    pub const GSP_SET_SYSTEM_INFO: u32 = 0x48;
    pub const SET_REGISTRY: u32 = 0x49;
    pub const GSP_INIT_POST_OBJGPU: u32 = 0x4a;
    pub const SUBDEV_EVENT_SET_NOTIFICATION: u32 = 0x4b;
    pub const GSP_RM_CONTROL: u32 = 0x4c;
    pub const GSP_RM_ALLOC: u32 = 0x67;
    // 620.70.06 additions (`rpc_global_enums.h`):
    pub const INIT_GSP_TRACE_CRASH_BUFFER: u32 = 228;
    pub const CTRL_GPU_SET_MIGRATION_BLOCK: u32 = 229;
    pub const CTRL_FIFO_VGPU_SWRUNLIST_SUBMIT: u32 = 230;
    pub const CTRL_FIFO_VGPU_SWRUNLIST_CHANNEL_UPDATE: u32 = 231;
    pub const SEND_GUEST_STUN_COMPLETION: u32 = 232;
    pub const NUM_FUNCTIONS_620: u32 = 233;
}

/// Exact 580.178.04 & 620.70.06 `NV_VGPU_MSG_EVENT_*` IDs (`rpc_global_enums.h`).
pub mod event {
    pub const FIRST_EVENT: u32 = 0x1000;
    pub const GSP_INIT_DONE: u32 = 0x1001;
    pub const GSP_RUN_CPU_SEQUENCER: u32 = 0x1002;
    pub const POST_EVENT: u32 = 0x1003;
    pub const RC_TRIGGERED: u32 = 0x1004;
    pub const MMU_FAULT_QUEUED: u32 = 0x1005;
    pub const OS_ERROR_LOG: u32 = 0x1006;
    pub const UCODE_LIBOS_PRINT: u32 = 0x100c;
    pub const GSP_LOCKDOWN_NOTICE: u32 = 0x101c;
    pub const GSP_POST_NOCAT_RECORD: u32 = 0x1020;
    pub const FECS_ERROR: u32 = 0x1021;
    pub const RECOVERY_ACTION: u32 = 0x1022;
    pub const TRIGGER_BUGCHECK: u32 = 0x1023;
    pub const NUM_EVENTS: u32 = 0x1024;
    // 620.70.06 additions (`rpc_global_enums.h`):
    pub const BIND_BAR2: u32 = 0x1024;
    pub const FORCED_DRIVER_SHUTDOWN: u32 = 0x1025;
    pub const GSP_LOAD_EXEC_GENERIC_BOOTLOADER: u32 = 0x1026;
    pub const GSP_LOAD_EXEC_HS_BINARY: u32 = 0x1027;
    pub const UPDATE_GRID_DISPLAYLESS_PARAMS: u32 = 0x1028;
    pub const PMU_HALTED: u32 = 0x1029;
    pub const ECC_POSSIBLE_ERR_FAST_PATH: u32 = 0x102a;
    pub const NVLINK_TRAFFIC_QUIESCE_NOTIFY: u32 = 0x102b;
    pub const GPU_GFM_STATE_CHANGE: u32 = 0x102c;
    pub const NVLINK_ABM_FABRIC_HEALTH_MASK_UPDATE: u32 = 0x102d;
    pub const NUM_EVENTS_620: u32 = 0x102e;
}

/// GSP-RM boot RPC phase progression (`GSP_SET_SYSTEM_INFO` -> `SET_REGISTRY` ->
/// `GSP_INIT_DONE` -> `GET_GSP_STATIC_INFO` -> `GSP_INIT_POST_OBJGPU` -> `Ready`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootPhase {
    Reset,
    SystemInfoSent,
    RegistrySent,
    InitDoneReceived,
    StaticInfoReceived,
    Ready,
}

impl BootPhase {
    /// Returns the next outbound RPC function expected in this boot phase, if any.
    pub const fn next_outbound_rpc(self) -> Option<u32> {
        match self {
            Self::Reset => Some(func::GSP_SET_SYSTEM_INFO),
            Self::SystemInfoSent => Some(func::SET_REGISTRY),
            Self::RegistrySent => None, // waiting for GSP_INIT_DONE event
            Self::InitDoneReceived => Some(func::GET_GSP_STATIC_INFO),
            Self::StaticInfoReceived => Some(func::GSP_INIT_POST_OBJGPU),
            Self::Ready => None,
        }
    }

    /// Advances the boot phase after an outbound RPC completes or an inbound event arrives.
    pub const fn advance(self, msg_id: u32) -> Option<Self> {
        match (self, msg_id) {
            (Self::Reset, func::GSP_SET_SYSTEM_INFO) => Some(Self::SystemInfoSent),
            (Self::SystemInfoSent, func::SET_REGISTRY) => Some(Self::RegistrySent),
            (Self::RegistrySent, event::GSP_INIT_DONE) => Some(Self::InitDoneReceived),
            (Self::InitDoneReceived, func::GET_GSP_STATIC_INFO) => Some(Self::StaticInfoReceived),
            (Self::StaticInfoReceived, func::GSP_INIT_POST_OBJGPU) => Some(Self::Ready),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BufferTooSmall,
    BadVersion,
    BadSignature,
    BadLength,
    BadChecksum,
    QueueFull,
    StaleMessage,
}

/// Exact 32-byte `rpc_message_header_v` initialized by `_nv054965rm` / `_nv054967rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcHeader {
    pub header_version: u32,
    pub signature: u32,
    pub length: u32,
    pub function: u32,
    pub rpc_result: u32,
    pub rpc_result_private: u32,
    pub sequence: u32,
    pub cpu_rm_gfid: u32,
}

impl RpcHeader {
    /// Constructs a new outbound RPC header matching `_nv054965rm`.
    pub const fn request(function: u32, payload_bytes: u32, sequence: u32, gfid: u32) -> Self {
        Self {
            header_version: RPC_HEADER_VERSION,
            signature: RPC_SIGNATURE,
            length: payload_bytes.saturating_add(RPC_HEADER_BYTES as u32),
            function,
            rpc_result: RPC_RESULT_SENTINEL,
            rpc_result_private: RPC_RESULT_SENTINEL,
            sequence,
            cpu_rm_gfid: gfid,
        }
    }

    /// Constructs an outbound `CONTINUATION_RECORD` (`0x47`) header matching stock `rpc.c`
    /// `_issueRpcLarge` (`portMemSet(pVgpuRpcHeader, 0, sizeof(rpc_message_header_v))` followed
    /// by `header_version`, `signature`, `length`, `function = CONTINUATION_RECORD`, `sequence`).
    pub const fn continuation(payload_bytes: u32, sequence: u32) -> Self {
        Self {
            header_version: RPC_HEADER_VERSION,
            signature: RPC_SIGNATURE,
            length: payload_bytes.saturating_add(RPC_HEADER_BYTES as u32),
            function: func::CONTINUATION_RECORD,
            rpc_result: 0,
            rpc_result_private: 0,
            sequence,
            cpu_rm_gfid: 0,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() < RPC_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0..4].copy_from_slice(&self.header_version.to_le_bytes());
        out[4..8].copy_from_slice(&self.signature.to_le_bytes());
        out[8..12].copy_from_slice(&self.length.to_le_bytes());
        out[12..16].copy_from_slice(&self.function.to_le_bytes());
        out[16..20].copy_from_slice(&self.rpc_result.to_le_bytes());
        out[20..24].copy_from_slice(&self.rpc_result_private.to_le_bytes());
        out[24..28].copy_from_slice(&self.sequence.to_le_bytes());
        out[28..32].copy_from_slice(&self.cpu_rm_gfid.to_le_bytes());
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < RPC_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let hdr = Self {
            header_version: rd(0),
            signature: rd(4),
            length: rd(8),
            function: rd(12),
            rpc_result: rd(16),
            rpc_result_private: rd(20),
            sequence: rd(24),
            cpu_rm_gfid: rd(28),
        };
        if hdr.header_version != RPC_HEADER_VERSION {
            return Err(Error::BadVersion);
        }
        if hdr.signature != RPC_SIGNATURE {
            return Err(Error::BadSignature);
        }
        if (hdr.length as usize) < RPC_HEADER_BYTES {
            return Err(Error::BadLength);
        }
        Ok(hdr)
    }

    pub const fn status(&self) -> NvStatus {
        NvStatus(self.rpc_result)
    }
}

/// Computes the 32-bit folded 64-bit XOR checksum used by `GSP_MSG_QUEUE_ELEMENT`.
pub fn message_checksum(bytes: &[u8]) -> u32 {
    let mut acc = 0u64;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        acc ^= u64::from_le_bytes(*chunk);
    }
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= u64::from(b) << (i * 8);
        }
        acc ^= tail;
    }
    (acc as u32) ^ ((acc >> 32) as u32)
}

/// Writes a `GSP_MSG_QUEUE_ELEMENT` header (`0x30` bytes) + `RpcHeader` (`0x20` bytes) + `payload`
/// into `frame`, returning the total byte length (`0x30 + 0x20 + payload.len()`) and element count.
///
/// Exact layout and 64-bit XOR-fold checksum match `_nv000343rm` (`GspMsgQueueSendCommand` `[A]`).
pub fn pack_message(
    frame: &mut [u8],
    seq_num: u32,
    rpc: &RpcHeader,
    payload: &[u8],
) -> Result<(usize, u32), Error> {
    let rpc_len = rpc.length as usize;
    if !(RPC_HEADER_BYTES..=RPC_MAX_LENGTH).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    let total = MSG_ELEM_HEADER_BYTES
        .checked_add(RPC_HEADER_BYTES)
        .and_then(|n| n.checked_add(payload.len()))
        .ok_or(Error::BadLength)?;
    if frame.len() < total || rpc_len != RPC_HEADER_BYTES + payload.len() {
        return Err(Error::BufferTooSmall);
    }
    for b in &mut frame[..MSG_ELEM_HEADER_BYTES] {
        *b = core::hint::black_box(0);
    }
    let elem_count = total.div_ceil(MSG_PAGE_BYTES) as u32;
    // Offset +0x24 = seq_num, +0x28 = elem_count; +0x20 = checksum (filled after RPC+payload).
    frame[0x24..0x28].copy_from_slice(&seq_num.to_le_bytes());
    frame[0x28..0x2c].copy_from_slice(&elem_count.to_le_bytes());
    rpc.encode(&mut frame[MSG_ELEM_HEADER_BYTES..MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES])?;
    for (dst, &src) in frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES..total]
        .iter_mut()
        .zip(payload.iter())
    {
        *dst = core::hint::black_box(src);
    }
    // `_nv000343rm` zero-pads any trailing non-8-byte tail and XOR-folds from +0x00..total.
    let aligned_total = (total + 7) & !7;
    if frame.len() >= aligned_total {
        for b in &mut frame[total..aligned_total] {
            *b = core::hint::black_box(0);
        }
    }
    let csum = message_checksum(&frame[0..total]);
    frame[0x20..0x24].copy_from_slice(&csum.to_le_bytes());
    Ok((total, elem_count))
}

/// Verifies checksum and decodes a `GSP_MSG_QUEUE_ELEMENT` frame into `(seq_num, RpcHeader, payload)`.
///
/// Exact validation order and checksum range match `_nv000342rm` (`GspMsgQueueReceiveStatusMessage` `[A]`).
pub fn unpack_message(frame: &[u8]) -> Result<(u32, RpcHeader, &[u8]), Error> {
    if frame.len() < MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES {
        return Err(Error::BufferTooSmall);
    }
    let rpc = RpcHeader::decode(&frame[MSG_ELEM_HEADER_BYTES..])?;
    let rpc_len = rpc.length as usize;
    if !(RPC_HEADER_BYTES..=RPC_MAX_LENGTH).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    let total = MSG_ELEM_HEADER_BYTES
        .checked_add(rpc_len)
        .ok_or(Error::BadLength)?;
    if total > frame.len() {
        return Err(Error::BadLength);
    }
    // XORing the entire region from +0x00..total including the stored checksum must yield 0.
    if message_checksum(&frame[0..total]) != 0 {
        return Err(Error::BadChecksum);
    }
    let seq_num = u32::from_le_bytes([frame[0x24], frame[0x25], frame[0x26], frame[0x27]]);
    Ok((
        seq_num,
        rpc,
        &frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES..total],
    ))
}

/// 40-byte `GMCAPI_HEADER` (`gmcapi_base.h`, 620.70.06).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GmcApiHeader {
    pub command: u32,
    pub size: u32,
    pub sequence: u64,
    /// `max_response_size` on requests; `NV_STATUS` on responses.
    pub param: u32,
}

impl GmcApiHeader {
    pub const fn request(command: u32, size: u32, sequence: u64, max_response_size: u32) -> Self {
        Self {
            command: command & GMCAPI_HEADER_COMMAND_ID_MASK,
            size,
            sequence,
            param: max_response_size,
        }
    }

    pub const fn response(command: u32, size: u32, sequence: u64, status: u32) -> Self {
        Self {
            command: (command & GMCAPI_HEADER_COMMAND_ID_MASK)
                | GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE,
            size,
            sequence,
            param: status,
        }
    }

    pub const fn is_response(&self) -> bool {
        (self.command & GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE) != 0
    }

    pub const fn command_id(&self) -> u32 {
        self.command & GMCAPI_HEADER_COMMAND_ID_MASK
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0x00..0x04].copy_from_slice(&self.command.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.size.to_le_bytes());
        out[0x08..0x10].copy_from_slice(&self.sequence.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.param.to_le_bytes());
        for b in &mut out[0x14..GMCAPI_HEADER_BYTES] {
            *b = core::hint::black_box(0);
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GMCAPI_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            command: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            size: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            sequence: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            param: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        })
    }
}

/// Packs a 620.70.06 MCTP+NVDM `GSP_MSG_QUEUE_ELEMENT` frame carrying a vGPU RPC
/// (`NVDM_TYPE_RM_RPC = 0x25`), matching `GspMsgQueueSendCommand` (`message_queue_cpu.c:483`).
pub fn pack_message_620(
    frame: &mut [u8],
    nvdm_type: u8,
    rpc: &RpcHeader,
    payload: &[u8],
    encrypted: bool,
    auth_tag: Option<&[u8; 16]>,
) -> Result<(usize, u32), Error> {
    let hdr_bytes = if encrypted {
        MSG_ELEM_HDR_620_WITH_ENC
    } else {
        MSG_ELEM_HDR_620_NO_ENC
    };
    let rpc_len = rpc.length as usize;
    let rpc_max = if encrypted {
        RPC_MAX_LENGTH_620_ENCRYPTED
    } else {
        RPC_MAX_LENGTH_620
    };
    if !(RPC_HEADER_BYTES..=rpc_max).contains(&rpc_len) {
        return Err(Error::BadLength);
    }
    if rpc_len != RPC_HEADER_BYTES + payload.len() {
        return Err(Error::BufferTooSmall);
    }
    let total = hdr_bytes.checked_add(rpc_len).ok_or(Error::BadLength)?;
    let elem_count = total.div_ceil(MSG_PAGE_BYTES) as u32;
    let mctp_payload_size = if encrypted {
        (elem_count as usize) * MSG_PAGE_BYTES
    } else {
        total
    };
    if frame.len() < total {
        return Err(Error::BufferTooSmall);
    }
    for b in &mut frame[..hdr_bytes] {
        *b = core::hint::black_box(0);
    }
    frame[0x00..0x04].copy_from_slice(&MCTP_MAGIC.to_le_bytes());
    frame[0x04..0x08].copy_from_slice(&(mctp_payload_size as u32).to_le_bytes());
    frame[0x08..0x0c].copy_from_slice(&mctp_create_transport_header(1, 1, 0, 0, 0).to_le_bytes());
    frame[0x0c..0x10].copy_from_slice(&mctp_create_nvdm_header(nvdm_type).to_le_bytes());
    if encrypted {
        if let Some(tag) = auth_tag {
            for (dst, &src) in frame[0x10..0x20].iter_mut().zip(tag.iter()) {
                *dst = core::hint::black_box(src);
            }
        }
        frame[0x20..0x24].copy_from_slice(&(rpc_len as u32).to_le_bytes());
        frame[0x24..0x28].copy_from_slice(&0u32.to_le_bytes());
    } else {
        frame[0x10..0x14].copy_from_slice(&(rpc_len as u32).to_le_bytes());
        frame[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
    }
    rpc.encode(&mut frame[hdr_bytes..hdr_bytes + RPC_HEADER_BYTES])?;
    for (dst, &src) in frame[hdr_bytes + RPC_HEADER_BYTES..total]
        .iter_mut()
        .zip(payload.iter())
    {
        *dst = core::hint::black_box(src);
    }
    Ok((total, elem_count))
}

/// Validates and unpacks a 620.70.06 MCTP+NVDM `GSP_MSG_QUEUE_ELEMENT` frame carrying
/// a vGPU RPC (`NVDM_TYPE_RM_RPC`), matching `GspMsgQueueReceiveStatus` (`message_queue_cpu.c:634`).
pub fn unpack_message_620(frame: &[u8], encrypted: bool) -> Result<(u8, RpcHeader, &[u8]), Error> {
    let hdr_bytes = if encrypted {
        MSG_ELEM_HDR_620_WITH_ENC
    } else {
        MSG_ELEM_HDR_620_NO_ENC
    };
    if frame.len() < hdr_bytes + RPC_HEADER_BYTES {
        return Err(Error::BufferTooSmall);
    }
    let magic = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    if magic == MCTP_MAGIC_SEEN {
        return Err(Error::StaleMessage);
    }
    if magic != MCTP_MAGIC {
        return Err(Error::BadSignature);
    }
    let mctp_payload_size = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
    let mctp_hdr = u32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
    let nvdm_hdr = u32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]);
    if mctp_header_version(mctp_hdr) != MCTP_HEADER_VERSION_1 as u8 {
        return Err(Error::BadVersion);
    }
    if nvdm_header_vendor_id(nvdm_hdr) != MCTP_MSG_HEADER_VENDOR_ID_NV as u16 {
        return Err(Error::BadSignature);
    }
    if mctp_payload_size < hdr_bytes || mctp_payload_size > frame.len() {
        return Err(Error::BadLength);
    }
    let nvdm_size_off = if encrypted { 0x20 } else { 0x10 };
    let nvdm_size = u32::from_le_bytes([
        frame[nvdm_size_off],
        frame[nvdm_size_off + 1],
        frame[nvdm_size_off + 2],
        frame[nvdm_size_off + 3],
    ]) as usize;
    let rpc = RpcHeader::decode(&frame[hdr_bytes..])?;
    let rpc_len = rpc.length as usize;
    let rpc_max = if encrypted {
        RPC_MAX_LENGTH_620_ENCRYPTED
    } else {
        RPC_MAX_LENGTH_620
    };
    if !(RPC_HEADER_BYTES..=rpc_max).contains(&rpc_len) || rpc_len > nvdm_size {
        return Err(Error::BadLength);
    }
    let total = hdr_bytes.checked_add(rpc_len).ok_or(Error::BadLength)?;
    if total > frame.len() {
        return Err(Error::BadLength);
    }
    Ok((
        nvdm_header_type(nvdm_hdr),
        rpc,
        &frame[hdr_bytes + RPC_HEADER_BYTES..total],
    ))
}

/// Ring-buffer page arithmetic for one GSP-RM command or status queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueRing {
    pub pages: u32,
    pub read_ptr: u32,
    pub write_ptr: u32,
}

impl QueueRing {
    pub const fn new(pages: u32) -> Self {
        Self {
            pages,
            read_ptr: 0,
            write_ptr: 0,
        }
    }

    /// Number of free 4 KiB pages available (one sentinel page reserved so full != empty).
    pub const fn free_pages(&self) -> u32 {
        if self.pages <= 1 {
            return 0;
        }
        let w = self.write_ptr % self.pages;
        let r = self.read_ptr % self.pages;
        let used = if w >= r { w - r } else { self.pages - r + w };
        self.pages - 1 - used
    }

    /// Advances `write_ptr` by `elem_pages` if space is available, returning the start page index.
    pub fn reserve(&mut self, elem_pages: u32) -> Result<u32, Error> {
        if elem_pages == 0 || elem_pages > self.free_pages() {
            return Err(Error::QueueFull);
        }
        let start = self.write_ptr % self.pages;
        self.write_ptr = ((start as u64 + elem_pages as u64) % self.pages as u64) as u32;
        Ok(start)
    }

    /// Advances `read_ptr` by `elem_pages` after consuming a message.
    pub fn consume(&mut self, elem_pages: u32) {
        if self.pages != 0 {
            let r = self.read_ptr % self.pages;
            self.read_ptr = ((r as u64 + elem_pages as u64) % self.pages as u64) as u32;
        }
    }
}

/// Fixed header byte size of `GSP_RM_CONTROL` (`func::GSP_RM_CONTROL = 0x4c`, `_nv054869rm`).
pub const RM_CONTROL_HEADER_BYTES: usize = 0x28;
/// Fixed header byte size of `GSP_RM_ALLOC` (`func::GSP_RM_ALLOC = 0x67`, `_nv054866rm`).
pub const RM_ALLOC_HEADER_BYTES: usize = 0x20;
/// Fixed payload byte size of `FREE` (`func::FREE = 0x0a`, `_nv054889rm`).
pub const FREE_PAYLOAD_BYTES: usize = 0x10;
/// Fixed payload byte size of `DUP_OBJECT` (`func::DUP_OBJECT = 0x15`, `_nv054887rm`).
pub const DUP_OBJECT_PAYLOAD_BYTES: usize = 0x1c;

/// Encodes a fixed header of little-endian `u32` fields followed by `params`.
/// The last field is the header's `params_size`. Byte loops keep the kernel
/// object free of `memcpy`/`memset`.
fn encode_header(
    fields: &[u32],
    params: &[u8],
    out: &mut [u8],
    header_bytes: usize,
) -> Result<usize, Error> {
    let total = header_bytes
        .checked_add(params.len())
        .ok_or(Error::BadLength)?;
    if out.len() < total || fields.last().copied().unwrap_or(0) as usize != params.len() {
        return Err(Error::BufferTooSmall);
    }
    idx::zero(&mut out[..header_bytes]);
    for (i, &field) in fields.iter().enumerate() {
        idx::put_u32(out, i * 4, field);
    }
    idx::copy(&mut out[header_bytes..total], params);
    Ok(total)
}

/// Decodes a fixed header and returns its fields and the bounded body. The last
/// field is the header's `params_size`.
fn decode_header<'a, const N: usize>(
    bytes: &'a [u8],
    header_bytes: usize,
    fields: &mut [u32; N],
) -> Result<&'a [u8], Error> {
    if bytes.len() < header_bytes {
        return Err(Error::BufferTooSmall);
    }
    for (i, field) in fields.iter_mut().enumerate() {
        let o = i * 4;
        *field = u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    }
    let total = header_bytes
        .checked_add(fields[N - 1] as usize)
        .ok_or(Error::BadLength)?;
    if total > bytes.len() {
        return Err(Error::BadLength);
    }
    Ok(&bytes[header_bytes..total])
}

/// Exact 40-byte `rpc_gsp_rm_control_v03_00` header (`_nv054869rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmControlHeader {
    pub client: u32,      // +0x00 (RPC +0x20)
    pub object: u32,      // +0x04 (RPC +0x24)
    pub cmd: u32,         // +0x08 (RPC +0x28)
    pub status: u32,      // +0x0c (RPC +0x2c)
    pub params_size: u32, // +0x10 (RPC +0x30)
}

impl RmControlHeader {
    pub fn encode(&self, params: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        encode_header(
            &[
                self.client,
                self.object,
                self.cmd,
                self.status,
                self.params_size,
            ],
            params,
            out,
            RM_CONTROL_HEADER_BYTES,
        )
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let mut f = [0u32; 5];
        let body = decode_header(bytes, RM_CONTROL_HEADER_BYTES, &mut f)?;
        Ok((
            Self {
                client: f[0],
                object: f[1],
                cmd: f[2],
                status: f[3],
                params_size: f[4],
            },
            body,
        ))
    }
}

/// Exact 32-byte `rpc_gsp_rm_alloc_v03_00` header (`_nv054866rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmAllocHeader {
    pub client: u32,      // +0x00 (RPC +0x20)
    pub parent: u32,      // +0x04 (RPC +0x24)
    pub object: u32,      // +0x08 (RPC +0x28)
    pub class: u32,       // +0x0c (RPC +0x2c)
    pub status: u32,      // +0x10 (RPC +0x30)
    pub params_size: u32, // +0x14 (RPC +0x34)
}

impl RmAllocHeader {
    pub fn encode(&self, params: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        encode_header(
            &[
                self.client,
                self.parent,
                self.object,
                self.class,
                self.status,
                self.params_size,
            ],
            params,
            out,
            RM_ALLOC_HEADER_BYTES,
        )
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let mut f = [0u32; 6];
        let body = decode_header(bytes, RM_ALLOC_HEADER_BYTES, &mut f)?;
        Ok((
            Self {
                client: f[0],
                parent: f[1],
                object: f[2],
                class: f[3],
                status: f[4],
                params_size: f[5],
            },
            body,
        ))
    }
}

/// Exact 16-byte `FREE` payload (`_nv054889rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreePayload {
    pub client: u32, // +0x00
    pub parent: u32, // +0x04 (always 0 in _nv054889rm)
    pub object: u32, // +0x08
    pub status: u32, // +0x0c
}

impl FreePayload {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < FREE_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0x00..0x04].copy_from_slice(&self.client.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.parent.to_le_bytes());
        out[0x08..0x0c].copy_from_slice(&self.object.to_le_bytes());
        out[0x0c..0x10].copy_from_slice(&self.status.to_le_bytes());
        Ok(FREE_PAYLOAD_BYTES)
    }
}

/// Exact 28-byte `DUP_OBJECT` payload (`_nv054887rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DupObjectPayload {
    pub client: u32,     // +0x00
    pub parent: u32,     // +0x04
    pub object: u32,     // +0x08
    pub client_src: u32, // +0x0c
    pub object_src: u32, // +0x10
    pub flags: u32,      // +0x14
    pub status: u32,     // +0x18
}

impl DupObjectPayload {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < DUP_OBJECT_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        out[0x00..0x04].copy_from_slice(&self.client.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.parent.to_le_bytes());
        out[0x08..0x0c].copy_from_slice(&self.object.to_le_bytes());
        out[0x0c..0x10].copy_from_slice(&self.client_src.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.object_src.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.flags.to_le_bytes());
        out[0x18..0x1c].copy_from_slice(&self.status.to_le_bytes());
        Ok(DUP_OBJECT_PAYLOAD_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < DUP_OBJECT_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        Ok(Self {
            client: rd(0x00),
            parent: rd(0x04),
            object: rd(0x08),
            client_src: rd(0x0c),
            object_src: rd(0x10),
            flags: rd(0x14),
            status: rd(0x18),
        })
    }
}

/// Fixed payload byte size of `ALLOC_ROOT` (`func::ALLOC_ROOT = 0x02`, `_nv054434rm`).
pub const ALLOC_ROOT_PAYLOAD_BYTES: usize = 0x6c;
/// Fixed header byte size of `ALLOC_MEMORY` (`func::ALLOC_MEMORY = 0x04`, `_nv054409rm`).
pub const ALLOC_MEMORY_HEADER_BYTES: usize = 0x38;
/// Fixed payload byte size of `MAP_MEMORY_DMA` (`func::MAP_MEMORY_DMA = 0x0e`, `_nv054844rm`).
pub const MAP_MEMORY_DMA_PAYLOAD_BYTES: usize = 0x38;
/// Extended payload byte size of `UNLOADING_GUEST_DRIVER` (`func::UNLOADING_GUEST_DRIVER = 0x2f`, `_nv054924rm`).
pub const UNLOADING_GUEST_DRIVER_V1_BYTES: usize = 0x08;
/// Fixed payload byte size of `GSP_SET_SYSTEM_INFO` (`func::GSP_SET_SYSTEM_INFO = 0x48`, `_nv054780rm`).
pub const GSP_SET_SYSTEM_INFO_BYTES: usize = 0x3a8;
/// Minimum payload byte size of `GSP_POST_NOCAT_RECORD` (`event::GSP_POST_NOCAT_RECORD = 0x1020`, `_nv013982rm`).
pub const GSP_POST_NOCAT_RECORD_MIN_BYTES: usize = 0xb4;

/// Exact 108-byte `ALLOC_ROOT` payload (`func::ALLOC_ROOT = 0x02`, `_nv054434rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocRootPayload {
    pub client: u32,             // +0x00 (RPC +0x20)
    pub process_id: u32,         // +0x04 (RPC +0x24)
    pub process_name: [u8; 100], // +0x08..+0x6c (RPC +0x28..+0x8c)
}

impl AllocRootPayload {
    pub fn new(client: u32, process_id: u32, name: &[u8]) -> Self {
        let mut process_name = [0u8; 100];
        let copy_len = name.len().min(99);
        idx::copy(&mut process_name[..copy_len], &name[..copy_len]);
        Self {
            client,
            process_id,
            process_name,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < ALLOC_ROOT_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        idx::put_u32(out, 0x00, self.client);
        idx::put_u32(out, 0x04, self.process_id);
        idx::copy(&mut out[0x08..0x6c], &self.process_name);
        Ok(ALLOC_ROOT_PAYLOAD_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < ALLOC_ROOT_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let mut process_name = [0u8; 100];
        idx::copy(&mut process_name, &bytes[0x08..0x6c]);
        Ok(Self {
            client: idx::u32(bytes, 0x00),
            process_id: idx::u32(bytes, 0x04),
            process_name,
        })
    }
}

/// Exact `ALLOC_MEMORY` (`func::ALLOC_MEMORY = 0x04`) header matching `_nv054409rm` + `_nv013889rm` `[A]`.
///
/// Wire layout (payload after `0x20` RPC header):
/// - `+0x00`: `client`, `+0x04`: `device`, `+0x08`: `memory`, `+0x0c`: `class`
/// - `+0x10`: `flags`, `+0x14`: `pte_adjust`, `+0x18`: `format`, `+0x20`: `length` (u64)
/// - `+0x28`: `page_count` (u32)
/// - `+0x30`: `pte_desc` (`+0x30`: `idr_flags & 0xfc`, `+0x32`: `num_ptes: u16`, `+0x38..`: `[u64; page_count]` PFNs `pa >> 12`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocMemoryHeader {
    pub client: u32,
    pub device: u32,
    pub memory: u32,
    pub class: u32,
    pub flags: u32,
    pub pte_adjust: u32,
    pub format: u32,
    pub length: u64,
    pub page_count: u32,
}

impl AllocMemoryHeader {
    /// Encodes header + PTE descriptor + `page_addrs` (physical addresses shifted right by 12,
    /// matching `_nv013889rm` `*(u64*)(pbVar5 + i*8 + 8) = pa[i] >> 12`).
    pub fn encode(&self, page_addrs: &[u64], out: &mut [u8]) -> Result<usize, Error> {
        if self.page_count as usize != page_addrs.len() || page_addrs.len() > u16::MAX as usize {
            return Err(Error::BadLength);
        }
        let pte_bytes = page_addrs.len().checked_mul(8).ok_or(Error::BadLength)?;
        let total = ALLOC_MEMORY_HEADER_BYTES
            .checked_add(pte_bytes)
            .ok_or(Error::BadLength)?;
        if out.len() < total {
            return Err(Error::BufferTooSmall);
        }
        idx::zero(&mut out[..ALLOC_MEMORY_HEADER_BYTES]);
        idx::put_u32(out, 0x00, self.client);
        idx::put_u32(out, 0x04, self.device);
        idx::put_u32(out, 0x08, self.memory);
        idx::put_u32(out, 0x0c, self.class);
        idx::put_u32(out, 0x10, self.flags);
        idx::put_u32(out, 0x14, self.pte_adjust);
        idx::put_u32(out, 0x18, self.format);
        idx::put_u64(out, 0x20, self.length);
        idx::put_u32(out, 0x28, self.page_count);
        // PTE descriptor at +0x30 (RPC +0x50): idr=0 (& 0xfc), numPtes at +0x32 (u16).
        let num_ptes = (page_addrs.len() as u16).to_le_bytes();
        out[0x32] = num_ptes[0];
        out[0x33] = num_ptes[1];
        for (i, &pa) in page_addrs.iter().enumerate() {
            idx::put_u64(out, ALLOC_MEMORY_HEADER_BYTES + i * 8, pa >> 12);
        }
        Ok(total)
    }

    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), Error> {
        if bytes.len() < ALLOC_MEMORY_HEADER_BYTES {
            return Err(Error::BufferTooSmall);
        }
        let hdr = Self {
            client: idx::u32(bytes, 0x00),
            device: idx::u32(bytes, 0x04),
            memory: idx::u32(bytes, 0x08),
            class: idx::u32(bytes, 0x0c),
            flags: idx::u32(bytes, 0x10),
            pte_adjust: idx::u32(bytes, 0x14),
            format: idx::u32(bytes, 0x18),
            length: idx::u64(bytes, 0x20),
            page_count: idx::u32(bytes, 0x28),
        };
        let num_ptes = u16::from_le_bytes([bytes[0x32], bytes[0x33]]) as usize;
        let total = ALLOC_MEMORY_HEADER_BYTES
            .checked_add(num_ptes.checked_mul(8).ok_or(Error::BadLength)?)
            .ok_or(Error::BadLength)?;
        if total > bytes.len() {
            return Err(Error::BadLength);
        }
        Ok((hdr, num_ptes))
    }
}

/// Exact 56-byte `MAP_MEMORY_DMA` payload (`func::MAP_MEMORY_DMA = 0x0e`, `_nv054844rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapMemoryDmaPayload {
    pub client: u32,     // +0x00 (RPC +0x20)
    pub device: u32,     // +0x04 (RPC +0x24)
    pub dma: u32,        // +0x08 (RPC +0x28)
    pub memory: u32,     // +0x0c (RPC +0x2c)
    pub offset: u64,     // +0x10 (RPC +0x30)
    pub length: u64,     // +0x18 (RPC +0x38)
    pub flags: u32,      // +0x20 (RPC +0x40)
    pub dma_offset: u64, // +0x28 (RPC +0x48, in/out)
}

impl MapMemoryDmaPayload {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < MAP_MEMORY_DMA_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        idx::zero(&mut out[..MAP_MEMORY_DMA_PAYLOAD_BYTES]);
        idx::put_u32(out, 0x00, self.client);
        idx::put_u32(out, 0x04, self.device);
        idx::put_u32(out, 0x08, self.dma);
        idx::put_u32(out, 0x0c, self.memory);
        idx::put_u64(out, 0x10, self.offset);
        idx::put_u64(out, 0x18, self.length);
        idx::put_u32(out, 0x20, self.flags);
        idx::put_u64(out, 0x28, self.dma_offset);
        Ok(MAP_MEMORY_DMA_PAYLOAD_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < MAP_MEMORY_DMA_PAYLOAD_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            client: idx::u32(bytes, 0x00),
            device: idx::u32(bytes, 0x04),
            dma: idx::u32(bytes, 0x08),
            memory: idx::u32(bytes, 0x0c),
            offset: idx::u64(bytes, 0x10),
            length: idx::u64(bytes, 0x18),
            flags: idx::u32(bytes, 0x20),
            dma_offset: idx::u64(bytes, 0x28),
        })
    }
}

/// Exact `UNLOADING_GUEST_DRIVER` payload (`func::UNLOADING_GUEST_DRIVER = 0x2f`):
/// - v0 (`_nv054923rm`): 0 bytes
/// - v1 (`_nv054924rm`): 8 bytes (`in_pm_transition`, `gc6_entering`, `new_level`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnloadingGuestDriverPayload {
    pub in_pm_transition: bool, // +0x00
    pub gc6_entering: bool,     // +0x01
    pub new_level: u32,         // +0x04
}

impl UnloadingGuestDriverPayload {
    pub fn encode_v1(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < UNLOADING_GUEST_DRIVER_V1_BYTES {
            return Err(Error::BufferTooSmall);
        }
        idx::zero(&mut out[..UNLOADING_GUEST_DRIVER_V1_BYTES]);
        out[0x00] = u8::from(self.in_pm_transition);
        out[0x01] = u8::from(self.gc6_entering);
        idx::put_u32(out, 0x04, self.new_level);
        Ok(UNLOADING_GUEST_DRIVER_V1_BYTES)
    }

    pub fn decode_v1(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < UNLOADING_GUEST_DRIVER_V1_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            in_pm_transition: bytes[0x00] != 0,
            gc6_entering: bytes[0x01] != 0,
            new_level: idx::u32(bytes, 0x04),
        })
    }
}

/// Compact representation of `GSP_SET_SYSTEM_INFO` (`func::GSP_SET_SYSTEM_INFO = 0x48`,
/// matching 580 `GspSystemInfo` in `open-gpu-kernel-modules` `gsp_static_config.h:172-226`
/// and `ga10x_gsp::write_system_info`, wire size `0x3a8` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GspSetSystemInfo {
    pub gpu_phys_addr: u64,                    // +0x00 (`gpuPhysAddr`)
    pub gpu_phys_fb_addr: u64,                 // +0x08 (`gpuPhysFbAddr`)
    pub gpu_phys_inst_addr: u64,               // +0x10 (`gpuPhysInstAddr`)
    pub gpu_phys_io_addr: u64,                 // +0x18 (`gpuPhysIoAddr`)
    pub nv_domain_bus_device_func: u64,        // +0x20 (`nvDomainBusDeviceFunc`)
    pub sim_access_buf_phys_addr: u64,         // +0x28 (`simAccessBufPhysAddr`)
    pub notify_op_shared_surf_addr: u64,       // +0x30 (`notifyOpSharedSurfacePhysAddr`)
    pub pcie_atomics_op_mask: u64,             // +0x38 (`pcieAtomicsOpMask`)
    pub console_mem_size: u64,                 // +0x40 (`consoleMemSize`)
    pub max_user_va: u64,                      // +0x48 (`maxUserVa`)
    pub pci_config_mirror_base: u32,           // +0x50 (`pciConfigMirrorBase`)
    pub pci_config_mirror_size: u32,           // +0x54 (`pciConfigMirrorSize`)
    pub pci_vendor_device_id: u32,             // +0x58 (`PCIDeviceID`)
    pub pci_sub_id: u32,                       // +0x5c (`PCISubDeviceID`)
    pub pci_rev_id: u32,                       // +0x60 (`PCIRevisionID`)
    pub pcie_atomics_cpl_device_cap_mask: u32, // +0x64 (`pcieAtomicsCplDeviceCapMask`)
    pub oor_arch: u8,                          // +0x68 (`oorArch`, 0 = X86_64)
    pub cl_pdb_properties: u64,                // +0x70 (`clPdbProperties`)
    pub hypervisor_type: u32,                  // +0x344 (`hypervisorType`, 4 = UNKNOWN)
    pub virtual_config_bits: u16,              // +0x348 (`virtualConfigBits`)
    pub is_passthru: bool,                     // +0x34a (`bIsPassthru`)
    pub sys_timer_offset_ns: u64,              // +0x350 (`sysTimerOffsetNs`)
    pub is_primary: bool,                      // +0x380 (`bIsPrimary`)
    pub host_page_size: u64,                   // +0x398 (`hostPageSize`)
}

impl GspSetSystemInfo {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        if out.len() < GSP_SET_SYSTEM_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        idx::zero(&mut out[..GSP_SET_SYSTEM_INFO_BYTES]);
        idx::put_u64(out, 0x00, self.gpu_phys_addr);
        idx::put_u64(out, 0x08, self.gpu_phys_fb_addr);
        idx::put_u64(out, 0x10, self.gpu_phys_inst_addr);
        idx::put_u64(out, 0x18, self.gpu_phys_io_addr);
        idx::put_u64(out, 0x20, self.nv_domain_bus_device_func);
        idx::put_u64(out, 0x28, self.sim_access_buf_phys_addr);
        idx::put_u64(out, 0x30, self.notify_op_shared_surf_addr);
        idx::put_u64(out, 0x38, self.pcie_atomics_op_mask);
        idx::put_u64(out, 0x40, self.console_mem_size);
        idx::put_u64(out, 0x48, self.max_user_va);
        idx::put_u32(out, 0x50, self.pci_config_mirror_base);
        idx::put_u32(out, 0x54, self.pci_config_mirror_size);
        idx::put_u32(out, 0x58, self.pci_vendor_device_id);
        idx::put_u32(out, 0x5c, self.pci_sub_id);
        idx::put_u32(out, 0x60, self.pci_rev_id);
        idx::put_u32(out, 0x64, self.pcie_atomics_cpl_device_cap_mask);
        out[0x68] = self.oor_arch;
        idx::put_u64(out, 0x70, self.cl_pdb_properties);
        idx::put_u32(out, 0x344, self.hypervisor_type);
        let vcb = self.virtual_config_bits.to_le_bytes();
        out[0x348] = vcb[0];
        out[0x349] = vcb[1];
        out[0x34a] = u8::from(self.is_passthru);
        idx::put_u64(out, 0x350, self.sys_timer_offset_ns);
        out[0x380] = u8::from(self.is_primary);
        idx::put_u64(out, 0x398, self.host_page_size);
        Ok(GSP_SET_SYSTEM_INFO_BYTES)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < GSP_SET_SYSTEM_INFO_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            gpu_phys_addr: idx::u64(bytes, 0x00),
            gpu_phys_fb_addr: idx::u64(bytes, 0x08),
            gpu_phys_inst_addr: idx::u64(bytes, 0x10),
            gpu_phys_io_addr: idx::u64(bytes, 0x18),
            nv_domain_bus_device_func: idx::u64(bytes, 0x20),
            sim_access_buf_phys_addr: idx::u64(bytes, 0x28),
            notify_op_shared_surf_addr: idx::u64(bytes, 0x30),
            pcie_atomics_op_mask: idx::u64(bytes, 0x38),
            console_mem_size: idx::u64(bytes, 0x40),
            max_user_va: idx::u64(bytes, 0x48),
            pci_config_mirror_base: idx::u32(bytes, 0x50),
            pci_config_mirror_size: idx::u32(bytes, 0x54),
            pci_vendor_device_id: idx::u32(bytes, 0x58),
            pci_sub_id: idx::u32(bytes, 0x5c),
            pci_rev_id: idx::u32(bytes, 0x60),
            pcie_atomics_cpl_device_cap_mask: idx::u32(bytes, 0x64),
            oor_arch: bytes[0x68],
            cl_pdb_properties: idx::u64(bytes, 0x70),
            hypervisor_type: idx::u32(bytes, 0x344),
            virtual_config_bits: u16::from_le_bytes([bytes[0x348], bytes[0x349]]),
            is_passthru: bytes[0x34a] != 0,
            sys_timer_offset_ns: idx::u64(bytes, 0x350),
            is_primary: bytes[0x380] != 0,
            host_page_size: idx::u64(bytes, 0x398),
        })
    }
}

/// `PACKED_REGISTRY_ENTRY` value type matching `_nv053902rm` (`1=DWORD, 2=BINARY, 3=STRING`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryEntryType {
    None = 0,
    Dword = 1,
    Binary = 2,
    String = 3,
}

/// One registry key/value pair for `SET_REGISTRY` (`func::SET_REGISTRY = 0x49`,
/// `_nv054909rm` + `_nv000813rm` + `_nv053902rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryValue<'a> {
    Dword(u32),
    Binary(&'a [u8]),
    String(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryEntry<'a> {
    pub name: &'a str,
    pub value: RegistryValue<'a>,
}

/// Computes the exact `PACKED_REGISTRY_TABLE` byte size matching `_nv000813rm`.
pub fn packed_registry_size(entries: &[RegistryEntry<'_>]) -> Result<usize, Error> {
    let mut total = 8usize
        .checked_add(entries.len().checked_mul(16).ok_or(Error::BadLength)?)
        .ok_or(Error::BadLength)?;
    for entry in entries {
        total = total
            .checked_add(entry.name.len())
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::BadLength)?;
        match entry.value {
            RegistryValue::Dword(_) => {}
            RegistryValue::Binary(b) | RegistryValue::String(b) => {
                total = total.checked_add(b.len()).ok_or(Error::BadLength)?;
            }
        }
    }
    Ok(total)
}

/// Encodes `PACKED_REGISTRY_TABLE` for `SET_REGISTRY` (`0x49`) matching `_nv000813rm` + `_nv053902rm` `[A]`.
pub fn encode_packed_registry(
    entries: &[RegistryEntry<'_>],
    out: &mut [u8],
) -> Result<usize, Error> {
    let total = packed_registry_size(entries)?;
    if out.len() < total {
        return Err(Error::BufferTooSmall);
    }
    idx::zero(&mut out[..total]);
    idx::put_u32(out, 0x00, total as u32);
    idx::put_u32(out, 0x04, entries.len() as u32);
    let mut data_off = 8 + entries.len() * 16;
    for (idx, entry) in entries.iter().enumerate() {
        let eoff = 8 + idx * 16;
        let name_bytes = entry.name.as_bytes();
        idx::put_u32(out, eoff, data_off as u32);
        idx::copy(&mut out[data_off..data_off + name_bytes.len()], name_bytes);
        out[data_off + name_bytes.len()] = 0;
        data_off += name_bytes.len() + 1;
        match entry.value {
            RegistryValue::Dword(v) => {
                out[eoff + 4] = RegistryEntryType::Dword as u8;
                idx::put_u32(out, eoff + 8, v);
                idx::put_u32(out, eoff + 12, 4);
            }
            RegistryValue::Binary(b) => {
                out[eoff + 4] = RegistryEntryType::Binary as u8;
                if !b.is_empty() {
                    idx::put_u32(out, eoff + 8, data_off as u32);
                    idx::put_u32(out, eoff + 12, b.len() as u32);
                    idx::copy(&mut out[data_off..data_off + b.len()], b);
                    data_off += b.len();
                }
            }
            RegistryValue::String(s) => {
                out[eoff + 4] = RegistryEntryType::String as u8;
                if !s.is_empty() {
                    idx::put_u32(out, eoff + 8, data_off as u32);
                    idx::put_u32(out, eoff + 12, s.len() as u32);
                    idx::copy(&mut out[data_off..data_off + s.len()], s);
                    data_off += s.len();
                }
            }
        }
    }
    Ok(total)
}

/// Feature-unlock registry configuration sent to GSP-RM in `SET_REGISTRY` (`0x49`).
///
/// Matches community `geforce-dynbar1-p2p` / `tinygrad/open-gpu-kernel-modules` unlock keys:
/// - `EnableResizableBar = 1`
/// - `RMDynBar1P2PEnable = 1` (dynamic BAR1 P2P even when VRAM > BAR1 aperture)
/// - `RMDisableFeatureDisablement = 1`
/// - `RMForceP2PType = 2` (BAR1 P2P)
/// - `RMRestrictProfilingToAdminUsers = 0` (unprivileged CUPTI / `ncu` / `nsys`)
/// - `RMEnableEcc = 0` (when `disable_ecc = true`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspUnlockRegistryConfig {
    pub enable_resizable_bar: bool,
    pub enable_dyn_bar1_p2p: bool,
    pub unpriv_profiling: bool,
    pub disable_ecc: bool,
}

impl Default for GspUnlockRegistryConfig {
    fn default() -> Self {
        Self {
            enable_resizable_bar: true,
            enable_dyn_bar1_p2p: true,
            unpriv_profiling: true,
            disable_ecc: false,
        }
    }
}

/// Encodes the default `nvdriver` GSP-RM unlock registry table into `out`.
pub fn pack_unlock_registry(cfg: GspUnlockRegistryConfig, out: &mut [u8]) -> Result<usize, Error> {
    let mut entries = [RegistryEntry {
        name: "",
        value: RegistryValue::Dword(0),
    }; 6];
    let mut n = 0usize;
    if cfg.enable_resizable_bar {
        entries[n] = RegistryEntry {
            name: "EnableResizableBar",
            value: RegistryValue::Dword(1),
        };
        n += 1;
    }
    if cfg.enable_dyn_bar1_p2p {
        entries[n] = RegistryEntry {
            name: "RMDynBar1P2PEnable",
            value: RegistryValue::Dword(1),
        };
        n += 1;
        entries[n] = RegistryEntry {
            name: "RMDisableFeatureDisablement",
            value: RegistryValue::Dword(1),
        };
        n += 1;
        entries[n] = RegistryEntry {
            name: "RMForceP2PType",
            value: RegistryValue::Dword(2),
        };
        n += 1;
    }
    if cfg.unpriv_profiling {
        entries[n] = RegistryEntry {
            name: "RMRestrictProfilingToAdminUsers",
            value: RegistryValue::Dword(0),
        };
        n += 1;
    }
    if cfg.disable_ecc {
        entries[n] = RegistryEntry {
            name: "RMEnableEcc",
            value: RegistryValue::Dword(0),
        };
        n += 1;
    }
    encode_packed_registry(&entries[..n], out)
}

/// Decoded `GSP_POST_NOCAT_RECORD` (`event::GSP_POST_NOCAT_RECORD = 0x1020`, `_nv013982rm` `[A]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspPostNocatRecord {
    pub timestamp: u64,  // +0x08 (RPC +0x28)
    pub source: u8,      // +0x10 (RPC +0x30)
    pub error_code: u32, // +0x14 (RPC +0x34)
    pub pstate: u32,     // +0x5c (RPC +0x7c)
    pub error_id: u64,   // +0x60 (RPC +0x80)
    pub bugcheck: u32,   // +0xac (RPC +0xcc)
    pub flags: u32,      // +0xb0 (RPC +0xd0)
}

impl GspPostNocatRecord {
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        if payload.len() < GSP_POST_NOCAT_RECORD_MIN_BYTES {
            return Err(Error::BufferTooSmall);
        }
        Ok(Self {
            timestamp: idx::u64(payload, 0x08),
            source: payload[0x10],
            error_code: idx::u32(payload, 0x14),
            pstate: idx::u32(payload, 0x5c),
            error_id: idx::u64(payload, 0x60),
            bugcheck: idx::u32(payload, 0xac),
            flags: idx::u32(payload, 0xb0),
        })
    }
}

/// Exact multi-page `CONTINUATION_RECORD` (`func::CONTINUATION_RECORD = 0x47`) fragmentation
/// iterator matching `_nv013893rm` (`rpcSendMessageSplit` `[A]`).
///
/// Splits a complete RPC message (`[RpcHeader (0x20) | payload]`) into one primary packet
/// (`<= max_rpc_bytes`) followed by zero or more `CONTINUATION_RECORD` packets (each carrying
/// up to `max_rpc_bytes - 0x20` continuation payload bytes after a `0x20`-byte `RpcHeader`).
#[derive(Clone, Copy, Debug)]
pub struct ContinuationSplitter<'a> {
    function: u32,
    gfid: u32,
    next_seq: u32,
    max_rpc_bytes: usize,
    payload: &'a [u8],
    offset: usize,
    sent_primary: bool,
}

impl<'a> ContinuationSplitter<'a> {
    pub fn new(
        function: u32,
        payload: &'a [u8],
        start_seq: u32,
        gfid: u32,
        max_rpc_bytes: usize,
    ) -> Result<Self, Error> {
        if max_rpc_bytes <= RPC_HEADER_BYTES || max_rpc_bytes > RPC_MAX_LENGTH {
            return Err(Error::BadLength);
        }
        Ok(Self {
            function,
            gfid,
            next_seq: start_seq,
            max_rpc_bytes,
            payload,
            offset: 0,
            sent_primary: false,
        })
    }

    /// Number of RPC packets (1 primary + N continuation records) required to transmit `payload`.
    pub fn packet_count(&self) -> usize {
        let max_body = self.max_rpc_bytes - RPC_HEADER_BYTES;
        if self.payload.is_empty() {
            1
        } else {
            self.payload.len().div_ceil(max_body)
        }
    }

    /// Yields the next `(RpcHeader, payload_slice)` to pack and transmit on the command queue.
    pub fn next_chunk(&mut self) -> Option<(RpcHeader, &'a [u8])> {
        let max_body = self.max_rpc_bytes - RPC_HEADER_BYTES;
        if !self.sent_primary {
            self.sent_primary = true;
            let take = self.payload.len().min(max_body);
            let slice = &self.payload[..take];
            self.offset = take;
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            return Some((
                RpcHeader::request(self.function, take as u32, seq, self.gfid),
                slice,
            ));
        }
        if self.offset >= self.payload.len() {
            return None;
        }
        let rem = self.payload.len() - self.offset;
        let take = rem.min(max_body);
        let slice = &self.payload[self.offset..self.offset + take];
        self.offset += take;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        Some((
            RpcHeader::request(func::CONTINUATION_RECORD, take as u32, seq, self.gfid),
            slice,
        ))
    }
}

/// Exact `CONTINUATION_RECORD` (`0x47`) reassembler matching the receive loop in `_nv013893rm` `[A]`.
#[derive(Clone, Copy, Debug)]
pub struct ContinuationAssembler {
    expected_func: u32,
    expected_seq: u32,
    expected_payload_len: usize,
    received_bytes: usize,
    received_primary: bool,
    primary_status: u32,
}

impl ContinuationAssembler {
    pub const fn new(expected_func: u32, start_seq: u32, expected_payload_len: usize) -> Self {
        Self {
            expected_func,
            expected_seq: start_seq,
            expected_payload_len,
            received_bytes: 0,
            received_primary: false,
            primary_status: RPC_RESULT_SENTINEL,
        }
    }

    pub const fn is_complete(&self) -> bool {
        self.received_primary && self.received_bytes >= self.expected_payload_len
    }

    pub const fn received_bytes(&self) -> usize {
        self.received_bytes
    }

    pub const fn primary_status(&self) -> NvStatus {
        NvStatus(self.primary_status)
    }

    pub const fn expected_seq(&self) -> u32 {
        self.expected_seq
    }

    pub const fn received_primary(&self) -> bool {
        self.received_primary
    }

    /// Feeds one decoded `(RpcHeader, payload)` packet into `out`, validating function/sequence
    /// progression (`expected_func @ start_seq`, then `CONTINUATION_RECORD @ start_seq + k`).
    pub fn push(&mut self, hdr: &RpcHeader, payload: &[u8], out: &mut [u8]) -> Result<bool, Error> {
        if hdr.sequence != self.expected_seq {
            return Err(Error::BadLength);
        }
        if !self.received_primary {
            if hdr.function != self.expected_func {
                return Err(Error::BadSignature);
            }
            self.received_primary = true;
            self.primary_status = hdr.rpc_result;
        } else if hdr.function != func::CONTINUATION_RECORD {
            return Err(Error::BadSignature);
        }
        let rem = self
            .expected_payload_len
            .saturating_sub(self.received_bytes);
        let take = payload.len().min(rem);
        if self.received_bytes + take > out.len() {
            return Err(Error::BufferTooSmall);
        }
        idx::copy(
            &mut out[self.received_bytes..self.received_bytes + take],
            &payload[..take],
        );
        self.received_bytes += take;
        self.expected_seq = self.expected_seq.wrapping_add(1);
        Ok(self.is_complete())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_header_matches_nv054965rm_layout() {
        let hdr = RpcHeader::request(0xcc, 0x40, 7, 0);
        let mut buf = [0u8; RPC_HEADER_BYTES];
        hdr.encode(&mut buf).unwrap();
        assert_eq!(
            u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            0x0300_0000
        );
        assert_eq!(
            u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            0x4350_5256
        );
        assert_eq!(u32::from_le_bytes(buf[8..12].try_into().unwrap()), 0x60);
        assert_eq!(u32::from_le_bytes(buf[12..16].try_into().unwrap()), 0xcc);
        assert_eq!(
            u32::from_le_bytes(buf[16..20].try_into().unwrap()),
            0xffff_ffff
        );
        assert_eq!(
            u32::from_le_bytes(buf[20..24].try_into().unwrap()),
            0xffff_ffff
        );
        assert_eq!(RpcHeader::decode(&buf).unwrap(), hdr);
    }

    #[test]
    fn pack_and_unpack_roundtrip_and_checksum_detects_corruption() {
        let payload = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99];
        let rpc = RpcHeader::request(0x16, payload.len() as u32, 42, 0);
        let mut frame = [0u8; 256];
        let (total, elems) = pack_message(&mut frame, 9, &rpc, &payload).unwrap();
        assert_eq!(
            total,
            MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + payload.len()
        );
        assert_eq!(elems, 1);

        let (seq, decoded, body) = unpack_message(&frame[..total]).unwrap();
        assert_eq!(seq, 9);
        assert_eq!(decoded, rpc);
        assert_eq!(body, &payload);

        // Corrupt 1 bit in payload -> BadChecksum.
        frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES] ^= 1;
        assert_eq!(
            unpack_message(&frame[..total]).unwrap_err(),
            Error::BadChecksum
        );
        // Restore payload and corrupt 1 bit in authTagBuffer (+0x00) -> BadChecksum (`_nv000342rm` XORs from +0x00).
        frame[MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES] ^= 1;
        frame[0] ^= 1;
        assert_eq!(
            unpack_message(&frame[..total]).unwrap_err(),
            Error::BadChecksum
        );
        assert_eq!(MSG_ELEM_HEADER_BYTES, 0x30);
        // Oversized RPC (> 0xffd0) rejected matching `_nv000343rm`.
        let big_rpc = RpcHeader::request(0x16, RPC_MAX_LENGTH as u32, 1, 0);
        assert_eq!(
            pack_message(&mut frame, 1, &big_rpc, &[]).unwrap_err(),
            Error::BadLength
        );
    }

    #[test]
    fn queue_ring_wraparound_and_full_detection() {
        let mut q = QueueRing::new(8);
        assert_eq!(q.free_pages(), 7);
        assert_eq!(q.reserve(5).unwrap(), 0);
        assert_eq!(q.free_pages(), 2);
        assert_eq!(q.reserve(3).unwrap_err(), Error::QueueFull);
        q.consume(4);
        assert_eq!(q.free_pages(), 6);
        assert_eq!(q.reserve(5).unwrap(), 5); // wraps past 8 to write_ptr = 2
        assert_eq!(q.write_ptr, 2);
        assert_eq!(q.free_pages(), 1);
    }

    #[test]
    fn gsp_boot_rpc_state_machine_follows_580_sequence() {
        let mut phase = BootPhase::Reset;
        assert_eq!(phase.next_outbound_rpc(), Some(func::GSP_SET_SYSTEM_INFO));
        phase = phase.advance(func::GSP_SET_SYSTEM_INFO).unwrap();
        assert_eq!(phase, BootPhase::SystemInfoSent);
        assert_eq!(phase.next_outbound_rpc(), Some(func::SET_REGISTRY));
        phase = phase.advance(func::SET_REGISTRY).unwrap();
        assert_eq!(phase, BootPhase::RegistrySent);
        assert_eq!(phase.next_outbound_rpc(), None);
        // Out-of-order RPC rejected
        assert_eq!(phase.advance(func::GSP_RM_CONTROL), None);
        // GSP_INIT_DONE event arrives
        phase = phase.advance(event::GSP_INIT_DONE).unwrap();
        assert_eq!(phase, BootPhase::InitDoneReceived);
        phase = phase.advance(func::GET_GSP_STATIC_INFO).unwrap();
        assert_eq!(phase, BootPhase::StaticInfoReceived);
        phase = phase.advance(func::GSP_INIT_POST_OBJGPU).unwrap();
        assert_eq!(phase, BootPhase::Ready);
        assert_eq!(phase.next_outbound_rpc(), None);
    }

    #[test]
    fn gsp_rm_control_and_alloc_payload_codecs_match_580_offsets() {
        let ctrl = RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0002_0001,
            cmd: 0x2080_1701,
            status: 0,
            params_size: 4,
        };
        let mut buf = [0u8; 64];
        let n = ctrl.encode(&[0xaa, 0xbb, 0xcc, 0xdd], &mut buf).unwrap();
        assert_eq!(n, RM_CONTROL_HEADER_BYTES + 4);
        let (dec, body) = RmControlHeader::decode(&buf[..n]).unwrap();
        assert_eq!(dec, ctrl);
        assert_eq!(body, &[0xaa, 0xbb, 0xcc, 0xdd]);

        let alloc = RmAllocHeader {
            client: 0xc1d0_0001,
            parent: 0x0001_0001,
            object: 0x0002_0001,
            class: 0x2080,
            status: 0,
            params_size: 4,
        };
        let n2 = alloc.encode(&[1, 2, 3, 4], &mut buf).unwrap();
        assert_eq!(n2, RM_ALLOC_HEADER_BYTES + 4);
        let (dec2, body2) = RmAllocHeader::decode(&buf[..n2]).unwrap();
        assert_eq!(dec2, alloc);
        assert_eq!(body2, &[1, 2, 3, 4]);

        let free = FreePayload {
            client: 0xc1d0_0001,
            parent: 0,
            object: 0x0002_0001,
            status: 0,
        };
        assert_eq!(free.encode(&mut buf).unwrap(), FREE_PAYLOAD_BYTES);

        let dup = DupObjectPayload {
            client: 0xc1d0_0002,
            parent: 0x0001_0002,
            object: 0x0003_0001,
            client_src: 0xc1d0_0001,
            object_src: 0x0002_0001,
            flags: 0,
            status: 0,
        };
        assert_eq!(dup.encode(&mut buf).unwrap(), DUP_OBJECT_PAYLOAD_BYTES);
        assert_eq!(DupObjectPayload::decode(&buf).unwrap(), dup);
    }

    #[test]
    fn alloc_root_alloc_memory_map_dma_unload_sysinfo_registry_and_nocat_codecs() {
        let mut buf = [0u8; 1024];

        // 1. ALLOC_ROOT (0x02, 0x6c bytes, _nv054434rm)
        let root = AllocRootPayload::new(0xc1d0_0001, 4242, b"cuda-test");
        let n = root.encode(&mut buf).unwrap();
        assert_eq!(n, ALLOC_ROOT_PAYLOAD_BYTES);
        assert_eq!(AllocRootPayload::decode(&buf[..n]).unwrap(), root);

        // 2. ALLOC_MEMORY (0x04, 0x38 + N*8 bytes, _nv054409rm + _nv013889rm)
        let pages = [0x0000_0001_2345_6000u64, 0x0000_0001_2345_7000u64];
        let amem = AllocMemoryHeader {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            memory: 0x0002_0001,
            class: 0x003e,
            flags: 0x100,
            pte_adjust: 0,
            format: 0,
            length: 0x2000,
            page_count: 2,
        };
        let n = amem.encode(&pages, &mut buf).unwrap();
        assert_eq!(n, ALLOC_MEMORY_HEADER_BYTES + 16);
        let (dec_amem, num_ptes) = AllocMemoryHeader::decode(&buf[..n]).unwrap();
        assert_eq!(dec_amem, amem);
        assert_eq!(num_ptes, 2);
        assert_eq!(idx::u64(&buf, 0x38), 0x0012_3456);
        assert_eq!(idx::u64(&buf, 0x40), 0x0012_3457);

        // 3. MAP_MEMORY_DMA (0x0e, 0x38 bytes, _nv054844rm)
        let mdma = MapMemoryDmaPayload {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            dma: 0x0003_0001,
            memory: 0x0002_0001,
            offset: 0x1000,
            length: 0x20000,
            flags: 0x3,
            dma_offset: 0x0000_7f00_0000_0000,
        };
        let n = mdma.encode(&mut buf).unwrap();
        assert_eq!(n, MAP_MEMORY_DMA_PAYLOAD_BYTES);
        assert_eq!(MapMemoryDmaPayload::decode(&buf[..n]).unwrap(), mdma);

        // 4. UNLOADING_GUEST_DRIVER v1 (0x2f, 8 bytes, _nv054924rm)
        let unload = UnloadingGuestDriverPayload {
            in_pm_transition: true,
            gc6_entering: false,
            new_level: 3,
        };
        let n = unload.encode_v1(&mut buf).unwrap();
        assert_eq!(n, UNLOADING_GUEST_DRIVER_V1_BYTES);
        assert_eq!(
            UnloadingGuestDriverPayload::decode_v1(&buf[..n]).unwrap(),
            unload
        );

        // 5. GSP_SET_SYSTEM_INFO (0x48, 0x3a8 bytes, 580 GspSystemInfo)
        let si = GspSetSystemInfo {
            gpu_phys_addr: 0xfb00_0000,
            gpu_phys_fb_addr: 0x100_0000_0000,
            max_user_va: 0x0000_7fff_ffff_0000,
            pci_config_mirror_base: 0x0008_8000,
            pci_config_mirror_size: 0x0000_1000,
            pci_vendor_device_id: 0x2684_10de,
            oor_arch: 0,
            cl_pdb_properties: 1,
            hypervisor_type: 4,
            virtual_config_bits: 0x0001,
            is_passthru: true,
            sys_timer_offset_ns: 1_000_000_000,
            is_primary: true,
            host_page_size: 0x1000,
            ..GspSetSystemInfo::default()
        };
        let n = si.encode(&mut buf).unwrap();
        assert_eq!(n, GSP_SET_SYSTEM_INFO_BYTES);
        assert_eq!(idx::u64(&buf, 0x48), si.max_user_va);
        assert_eq!(idx::u32(&buf, 0x50), 0x0008_8000);
        assert_eq!(idx::u32(&buf, 0x54), 0x0000_1000);
        assert_eq!(buf[0x68], 0);
        assert_eq!(buf[0x34a], 1);
        assert_eq!(buf[0x380], 1);
        assert_eq!(idx::u64(&buf, 0x398), 0x1000);
        assert_eq!(GspSetSystemInfo::decode(&buf[..n]).unwrap(), si);

        // 6. SET_REGISTRY (0x49, _nv000813rm + _nv053902rm)
        let entries = [
            RegistryEntry {
                name: "EnableGpuFirmware",
                value: RegistryValue::Dword(1),
            },
            RegistryEntry {
                name: "RmMsg",
                value: RegistryValue::String(b"all\0"),
            },
        ];
        let n = encode_packed_registry(&entries, &mut buf).unwrap();
        assert_eq!(idx::u32(&buf, 0), n as u32);
        assert_eq!(idx::u32(&buf, 4), 2);
        assert_eq!(buf[8 + 4], RegistryEntryType::Dword as u8);
        assert_eq!(idx::u32(&buf, 8 + 8), 1);
        assert_eq!(idx::u32(&buf, 8 + 12), 4);
        assert_eq!(buf[24 + 4], RegistryEntryType::String as u8);
        assert_eq!(idx::u32(&buf, 24 + 12), 4);

        // 7. GSP_POST_NOCAT_RECORD (0x1020, _nv013982rm)
        let mut nocat = [0u8; GSP_POST_NOCAT_RECORD_MIN_BYTES];
        idx::put_u64(&mut nocat, 0x08, 0x1122_3344_5566_7788);
        nocat[0x10] = 2;
        idx::put_u32(&mut nocat, 0x14, 0x65);
        idx::put_u32(&mut nocat, 0x5c, 8);
        idx::put_u64(&mut nocat, 0x60, 0xabcd_ef01);
        idx::put_u32(&mut nocat, 0xac, 0x77);
        idx::put_u32(&mut nocat, 0xb0, 0x1);
        let dec = GspPostNocatRecord::decode(&nocat).unwrap();
        assert_eq!(dec.timestamp, 0x1122_3344_5566_7788);
        assert_eq!(dec.source, 2);
        assert_eq!(dec.error_code, 0x65);
        assert_eq!(dec.pstate, 8);
        assert_eq!(dec.bugcheck, 0x77);
    }

    #[test]
    fn continuation_record_splitter_and_assembler_roundtrip() {
        let mut payload = [0u8; 300];
        for (i, b) in payload.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        // max_rpc_bytes = 0x80 => 0x60 payload bytes per packet => 4 packets (96+96+96+12)
        let mut split =
            ContinuationSplitter::new(func::SET_REGISTRY, &payload, 10, 0, 0x80).unwrap();
        assert_eq!(split.packet_count(), 4);

        let mut asm = ContinuationAssembler::new(func::SET_REGISTRY, 10, payload.len());
        let mut out = [0u8; 300];
        let mut seen = 0usize;
        while let Some((mut hdr, chunk)) = split.next_chunk() {
            if seen == 0 {
                assert_eq!(hdr.function, func::SET_REGISTRY);
                assert_eq!(hdr.sequence, 10);
                hdr.rpc_result = 0;
            } else {
                assert_eq!(hdr.function, func::CONTINUATION_RECORD);
                assert_eq!(hdr.sequence, 10 + seen as u32);
            }
            let done = asm.push(&hdr, chunk, &mut out).unwrap();
            seen += 1;
            assert_eq!(done, seen == 4);
        }
        assert!(asm.is_complete());
        assert_eq!(asm.primary_status(), NvStatus::OK);
        assert_eq!(out, payload);
    }

    #[test]
    fn continuation_header_matches_stock_rpc_c() {
        let hdr = RpcHeader::continuation(0x1234, 99);
        let mut raw = [0xffu8; RPC_HEADER_BYTES];
        hdr.encode(&mut raw).unwrap();
        let dec = RpcHeader::decode(&raw).unwrap();
        assert_eq!(dec.header_version, RPC_HEADER_VERSION);
        assert_eq!(dec.signature, RPC_SIGNATURE);
        assert_eq!(dec.length, RPC_HEADER_BYTES as u32 + 0x1234);
        assert_eq!(dec.function, func::CONTINUATION_RECORD);
        assert_eq!(dec.rpc_result, 0);
        assert_eq!(dec.rpc_result_private, 0);
        assert_eq!(dec.sequence, 99);
        assert_eq!(dec.cpu_rm_gfid, 0);
    }

    #[test]
    fn gsp_abi_module_param_accepts_580_and_620_only() {
        assert_eq!(
            GspAbiVersion::from_module_param(580),
            Some(GspAbiVersion::R580)
        );
        assert_eq!(
            GspAbiVersion::from_module_param(620),
            Some(GspAbiVersion::R620)
        );
        // Everything that is not 580 used to select R620 silently.
        assert_eq!(GspAbiVersion::from_module_param(0), None);
        assert_eq!(GspAbiVersion::from_module_param(1), None);
        assert_eq!(GspAbiVersion::from_module_param(62_073), None);
        assert_eq!(GspAbiVersion::from_module_param(u32::MAX), None);
        // The module default stays 620.70.06 framing.
        assert_eq!(DEFAULT_GSP_ABI, GspAbiVersion::R620);
    }

    #[test]
    fn gsp_620_mctp_nvdm_gmcapi_wire_parity() {
        // Exact mctp_format.h + nvdm_format.h + message_queue_priv.h bitfields.
        let mctp_hdr = mctp_create_transport_header(1, 1, 0, 0, 0);
        assert_eq!(mctp_hdr, 0xc000_0001);
        assert_eq!(mctp_header_version(mctp_hdr), 1);

        let nvdm_rpc = mctp_create_nvdm_header(NVDM_TYPE_RM_RPC);
        assert_eq!(nvdm_rpc, 0x2510_de7e);
        assert_eq!(nvdm_header_vendor_id(nvdm_rpc), 0x10de);
        assert_eq!(nvdm_header_type(nvdm_rpc), 0x25);

        let nvdm_gmc = mctp_create_nvdm_header(NVDM_TYPE_GMCAPI);
        assert_eq!(nvdm_gmc, 0x2610_de7e);

        // Plaintext pack/unpack round-trip.
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 8, 7, 0);
        let body = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let mut frame = [0u8; 4096];
        let (total, elems) =
            pack_message_620(&mut frame, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        assert_eq!(total, MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES + 8);
        assert_eq!(elems, 1);
        let (ty, dec_rpc, dec_body) = unpack_message_620(&frame, false).unwrap();
        assert_eq!(ty, NVDM_TYPE_RM_RPC);
        assert_eq!(dec_rpc, rpc);
        assert_eq!(dec_body, &body);

        // Stale "SEEN" magic detection.
        frame[0..4].copy_from_slice(&MCTP_MAGIC_SEEN.to_le_bytes());
        assert_eq!(unpack_message_620(&frame, false), Err(Error::StaleMessage));

        // Encrypted (CC) pack/unpack round-trip with 16B authTag and 4 KiB mctpPayloadSize.
        let tag = [0xa5u8; 16];
        let mut enc_frame = [0u8; 4096];
        let (enc_total, enc_elems) = pack_message_620(
            &mut enc_frame,
            NVDM_TYPE_RM_RPC,
            &rpc,
            &body,
            true,
            Some(&tag),
        )
        .unwrap();
        assert_eq!(enc_total, MSG_ELEM_HDR_620_WITH_ENC + RPC_HEADER_BYTES + 8);
        assert_eq!(enc_elems, 1);
        assert_eq!(
            u32::from_le_bytes([enc_frame[4], enc_frame[5], enc_frame[6], enc_frame[7]]),
            4096
        );
        assert_eq!(&enc_frame[0x10..0x20], &tag);
        let (ty2, dec_rpc2, dec_body2) = unpack_message_620(&enc_frame, true).unwrap();
        assert_eq!(ty2, NVDM_TYPE_RM_RPC);
        assert_eq!(dec_rpc2, rpc);
        assert_eq!(dec_body2, &body);

        // GMCAPI_HEADER 40-byte encode/decode.
        let gmc_req = GmcApiHeader::request(gmcapi_cmd::GSP_INIT, 128, 0x1234_5678, 512);
        let mut gmc_buf = [0u8; GMCAPI_HEADER_BYTES];
        gmc_req.encode(&mut gmc_buf).unwrap();
        let gmc_dec = GmcApiHeader::decode(&gmc_buf).unwrap();
        assert_eq!(gmc_dec, gmc_req);
        assert!(!gmc_dec.is_response());
        assert_eq!(gmc_dec.command_id(), gmcapi_cmd::GSP_INIT);

        let gmc_rsp = GmcApiHeader::response(gmcapi_cmd::GSP_INIT, 64, 0x1234_5678, 0);
        assert!(gmc_rsp.is_response());
        assert_eq!(gmc_rsp.command_id(), gmcapi_cmd::GSP_INIT);
    }

    #[test]
    fn gsp_620_rpc_limit_fills_one_64k_element() {
        // `gspMsgQueueGetMaxRpcSize`: 0x10000 - 0x18 plaintext (0x10000 - 0x28 encrypted).
        assert_eq!(RPC_MAX_LENGTH_620, 0xffe8);
        assert_eq!(RPC_MAX_LENGTH_620_ENCRYPTED, 0xffd8);

        let payload_len = RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES;
        let body = [0x3cu8; RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES];
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, payload_len as u32, 1, 0);
        let mut frame = [0u8; MSG_ELEM_MAX_BYTES];
        let (total, elems) =
            pack_message_620(&mut frame, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        assert_eq!(total, MSG_ELEM_MAX_BYTES);
        assert_eq!(elems, 16);
        assert!(unpack_message_620(&frame, false).is_ok());

        let over = RpcHeader::request(func::GSP_RM_CONTROL, (payload_len + 1) as u32, 1, 0);
        let body = [0x3cu8; RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES + 1];
        let mut frame = [0u8; MSG_ELEM_MAX_BYTES + 1];
        assert_eq!(
            pack_message_620(&mut frame, NVDM_TYPE_RM_RPC, &over, &body, false, None),
            Err(Error::BadLength)
        );
    }

    #[test]
    fn unlock_registry_packs_dynbar1_p2p_unpriv_prof_and_ecc() {
        let mut buf = [0u8; 512];
        let default_len =
            pack_unlock_registry(GspUnlockRegistryConfig::default(), &mut buf).unwrap();
        assert!(default_len > 64);
        let default_bytes = &buf[..default_len];
        assert!(default_bytes
            .windows(b"RMDynBar1P2PEnable".len())
            .any(|w| w == b"RMDynBar1P2PEnable"));
        assert!(default_bytes
            .windows(b"RMDisableFeatureDisablement".len())
            .any(|w| w == b"RMDisableFeatureDisablement"));
        assert!(default_bytes
            .windows(b"RMRestrictProfilingToAdminUsers".len())
            .any(|w| w == b"RMRestrictProfilingToAdminUsers"));
        assert!(!default_bytes
            .windows(b"RMEnableEcc".len())
            .any(|w| w == b"RMEnableEcc"));

        let ecc_off = GspUnlockRegistryConfig {
            disable_ecc: true,
            ..GspUnlockRegistryConfig::default()
        };
        let ecc_len = pack_unlock_registry(ecc_off, &mut buf).unwrap();
        assert!(ecc_len > default_len);
        assert!(buf[..ecc_len]
            .windows(b"RMEnableEcc".len())
            .any(|w| w == b"RMEnableEcc"));
    }

    #[test]
    fn queue_ring_handles_unnormalized_pointers_without_underflow() {
        let ring = QueueRing {
            pages: 16,
            read_ptr: 40,  // normalized = 8
            write_ptr: 20, // normalized = 4 -> used = 12, free = 3
        };
        assert_eq!(ring.free_pages(), 3);
        let mut ring2 = ring;
        assert_eq!(ring2.reserve(3), Ok(4));
        assert_eq!(ring2.write_ptr, 7);
        assert_eq!(ring2.free_pages(), 0);
        ring2.consume(4);
        assert_eq!(ring2.read_ptr, 12);
        assert_eq!(ring2.free_pages(), 4);
    }
    #[test]
    fn gsp_rm_headers_reject_bad_sizes_and_short_bodies() {
        let ctrl = RmControlHeader {
            client: 1,
            object: 2,
            cmd: 3,
            status: 0,
            params_size: 4,
        };
        let mut buf = [0u8; 64];
        assert_eq!(
            ctrl.encode(&[1, 2, 3], &mut buf),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(
            ctrl.encode(&[1, 2, 3, 4], &mut [0u8; 8]),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(
            RmControlHeader::decode(&[0u8; 8]),
            Err(Error::BufferTooSmall)
        );
        let mut short_body = [0u8; RM_CONTROL_HEADER_BYTES];
        idx::put_u32(&mut short_body, 0x10, 16);
        assert_eq!(RmControlHeader::decode(&short_body), Err(Error::BadLength));

        let alloc = RmAllocHeader {
            client: 1,
            parent: 2,
            object: 3,
            class: 4,
            status: 0,
            params_size: 2,
        };
        assert_eq!(alloc.encode(&[1], &mut buf), Err(Error::BufferTooSmall));
        assert_eq!(RmAllocHeader::decode(&[0u8; 4]), Err(Error::BufferTooSmall));
        let mut short_body = [0u8; RM_ALLOC_HEADER_BYTES];
        idx::put_u32(&mut short_body, 0x14, 16);
        assert_eq!(RmAllocHeader::decode(&short_body), Err(Error::BadLength));
    }
}
