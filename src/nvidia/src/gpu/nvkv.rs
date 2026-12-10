//! NVKV, the key/value encoding GSP-RM 615.71.09 uses for GMCAPI payloads (system info and registry to GSP,
//! static info back).
//!
//! Follows `inc/libraries/nvkv/nvkv.h` (encoder helpers) and `src/libraries/nvkv/nvkv.c` (`nvkvDecode`) of
//! NVIDIA's open kernel modules at tag 615.71.09, including their bounds behaviour: an encoder call that does not
//! fit writes nothing but still advances the index (so the caller can size a buffer with a first pass), and the
//! decoder stops with `OutOfRange` when an instruction's values would reach past the buffer. Checked word for word
//! against the compiled reference by `tools/oracle_nvkv_615.py` (`nvkv_vectors.rs`).
//!
//! Buffers are little-endian byte slices; one NVKV word is 8 bytes. Instruction word:
//! `key[15:0] | index[27:16] | opcode[31:28] | count or imm32[63:32]`.

pub const OPCODE_IMM32: u64 = 0x0;
pub const OPCODE_SEQ32: u64 = 0x1;
pub const OPCODE_SEQ64: u64 = 0x2;
pub const OPCODE_ARRAY8: u64 = 0x3;
pub const OPCODE_ARRAY32: u64 = 0x4;
pub const OPCODE_ARRAY64: u64 = 0x5;

/// `NVKV_KEY_COUNT` / `NVKV_KEY_IMM32`: the fields are masked to their widths as `REF_NUM64` does.
pub const fn instruction(opcode: u64, index: u64, key: u64, count_or_imm: u64) -> u64 {
    (key & 0xffff)
        | ((index & 0xfff) << 16)
        | ((opcode & 0xf) << 28)
        | ((count_or_imm & 0xffff_ffff) << 32)
}

const fn words_for_bytes(bytes: u64) -> u64 {
    bytes.div_ceil(8)
}

/// `NVKVContext` over a byte buffer of `limit` words (`buf.len() / 8`).
pub struct Encoder<'a> {
    buf: &'a mut [u8],
    index: u64,
}

impl<'a> Encoder<'a> {
    /// `nvkvBegin(ptr64, kvIndex, kvLimit)` with the limit taken from the buffer length.
    pub fn new(buf: &'a mut [u8], start_index: u64) -> Self {
        Self {
            buf,
            index: start_index,
        }
    }

    /// Words used so far (`kvIndex`); larger than `limit()` after an overflow.
    pub const fn index(&self) -> u64 {
        self.index
    }

    pub fn limit(&self) -> u64 {
        (self.buf.len() / 8) as u64
    }

    /// Whether every call so far fitted.
    pub fn fits(&self) -> bool {
        self.index <= self.limit()
    }

    fn room(&self, words: u64) -> bool {
        self.index
            .checked_add(words)
            .is_some_and(|end| end <= self.limit())
    }

    fn put(&mut self, word_index: u64, value: u64) {
        let at = (word_index * 8) as usize;
        self.buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// Copies `bytes` to word `word_index` onward and zero-fills the rest of `words` words.
    fn put_bytes(&mut self, word_index: u64, bytes: &[u8], words: u64) {
        let at = (word_index * 8) as usize;
        let end = at + (words * 8) as usize;
        let dst = &mut self.buf[at..end];
        // byte loops, not memcpy/memset: this code runs in the kernel object
        crate::gpu::ga10x_gsp::copy(&mut dst[..bytes.len()], bytes);
        crate::gpu::ga10x_gsp::zero(&mut dst[bytes.len()..]);
    }

    /// `nvkvSetData`
    pub fn data(&mut self, value: u64) {
        if self.room(1) {
            self.put(self.index, value);
        }
        self.index += 1;
    }

    /// `nvkvSetImm32` (`NVKV_SET_SEQ32_1U`)
    pub fn imm32(&mut self, index: u64, key: u64, value: u32) {
        if self.room(1) {
            self.put(
                self.index,
                instruction(OPCODE_IMM32, index, key, u64::from(value)),
            );
        }
        self.index += 1;
    }

    /// `nvkvSetSeq32_2U` / `nvkvSetSeq32_4U` (`NVKV_SET_SEQ32_2U..4U`): `values` belong to the consecutive keys
    /// `key, key + 1, ...`; 2 to 4 values, packed two per word (a third value is padded with 0 as the macro does).
    pub fn seq32(&mut self, index: u64, key: u64, values: &[u32]) {
        let words = 1 + if values.len() > 2 { 2 } else { 1 };
        if self.room(words) {
            self.put(
                self.index,
                instruction(OPCODE_SEQ32, index, key, values.len() as u64),
            );
            let v = |i: usize| u64::from(values.get(i).copied().unwrap_or(0));
            self.put(self.index + 1, v(0) | (v(1) << 32));
            if words == 3 {
                self.put(self.index + 2, v(2) | (v(3) << 32));
            }
        }
        self.index += words;
    }

    /// `nvkvSetSeq64_1U..4U` (`NVKV_SET_SEQ64_*`): one word per value, consecutive keys.
    pub fn seq64(&mut self, index: u64, key: u64, values: &[u64]) {
        self.list64(OPCODE_SEQ64, index, key, values);
    }

    /// `nvkvSetArray64` (`NVKV_SET_ARRAY64`)
    pub fn array64(&mut self, index: u64, key: u64, values: &[u64]) {
        self.list64(OPCODE_ARRAY64, index, key, values);
    }

    /// An instruction with `opcode` and `values.len()` 64-bit words after it (`seq64`, `array64`); counted
    /// even when the buffer has no room for it.
    fn list64(&mut self, opcode: u64, index: u64, key: u64, values: &[u64]) {
        let n = values.len() as u64;
        if self.room(1 + n) {
            self.put(self.index, instruction(opcode, index, key, n));
            for (i, &v) in values.iter().enumerate() {
                self.put(self.index + 1 + i as u64, v);
            }
        }
        self.index += 1 + n;
    }

    /// `nvkvSetArray32` (`NVKV_SET_ARRAY32`): packed, zero padded to a word.
    pub fn array32(&mut self, index: u64, key: u64, values: &[u32]) {
        let n = values.len() as u64;
        let words = words_for_bytes(n * 4);
        if self.room(1 + words) {
            self.put(self.index, instruction(OPCODE_ARRAY32, index, key, n));
            let at = ((self.index + 1) * 8) as usize;
            for (i, &v) in values.iter().enumerate() {
                self.buf[at + i * 4..at + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            for b in &mut self.buf[at + values.len() * 4..at + (words * 8) as usize] {
                *b = 0;
            }
        }
        self.index += 1 + words;
    }

    /// `nvkvSetArray8` (`NVKV_SET_ARRAY8`, `NVKV_SET_VALUE`): zero padded to a word.
    pub fn array8(&mut self, index: u64, key: u64, bytes: &[u8]) {
        let n = bytes.len() as u64;
        let words = words_for_bytes(n);
        if self.room(1 + words) {
            self.put(self.index, instruction(OPCODE_ARRAY8, index, key, n));
            self.put_bytes(self.index + 1, bytes, words);
        }
        self.index += 1 + words;
    }

    /// `nvkvSetString8` (`NVKV_SET_STRING8_LEN`): the string up to its first NUL within `max_len` bytes
    /// (`portStringLengthSafe`), always sent with one NUL, the count including it.
    pub fn string8(&mut self, index: u64, key: u64, s: &[u8], max_len: usize) {
        let window = &s[..s.len().min(max_len)];
        let len = window.iter().position(|&b| b == 0).unwrap_or(window.len());
        let size = len as u64 + 1;
        let words = words_for_bytes(size);
        if self.room(1 + words) {
            self.put(self.index, instruction(OPCODE_ARRAY8, index, key, size));
            self.put_bytes(self.index + 1, &window[..len], words);
        }
        self.index += 1 + words;
    }
}

/// One `keyHandler` call of `nvkvDecode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item<'a> {
    /// Word index of the instruction (`decodeIndex`).
    pub decode_index: u64,
    pub index: u64,
    pub key: u64,
    pub value: Value<'a>,
}

/// `NVKVValue`: scalars of IMM32/SEQ32 (`U32`) and SEQ64 (`U64`) come one call per key; arrays in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value<'a> {
    U32(u32),
    U64(u64),
    /// `count` bytes.
    Array8(&'a [u8]),
    /// `count` little-endian `u32`s (`bytes.len() == 4 * count`).
    Array32(&'a [u8]),
    /// `count` little-endian `u64`s (`bytes.len() == 8 * count`).
    Array64(&'a [u8]),
}

impl Value<'_> {
    /// `valueCount`
    pub fn count(&self) -> usize {
        match *self {
            Value::U32(_) | Value::U64(_) => 1,
            Value::Array8(b) => b.len(),
            Value::Array32(b) => b.len() / 4,
            Value::Array64(b) => b.len() / 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// `NV_ERR_OUT_OF_RANGE`: an instruction's values reach past `max_words`.
    OutOfRange { decode_index: u64 },
    /// `NV_ERR_INVALID_COMMAND`: an opcode above 5.
    InvalidCommand { decode_index: u64, word: u64 },
}

fn word(kv: &[u8], i: u64) -> u64 {
    let at = (i * 8) as usize;
    let mut b = [0u8; 8];
    b.copy_from_slice(&kv[at..at + 8]);
    u64::from_le_bytes(b)
}

/// `nvkvDecode(keyHandler, pKV, maxKVCount, ctx)`: `max_words` is clamped to the buffer; `handler` returns
/// `false` to stop early (still `Ok`, as `NV_OK`).
pub fn decode<'a>(
    kv: &'a [u8],
    max_words: u64,
    mut handler: impl FnMut(Item<'a>) -> bool,
) -> Result<(), DecodeError> {
    let max = max_words.min((kv.len() / 8) as u64);
    let mut i = 0u64;
    while i < max {
        let decode_index = i;
        let w = word(kv, i);
        i += 1;
        let key = w & 0xffff;
        let index = (w >> 16) & 0xfff;
        let opcode = (w >> 28) & 0xf;
        let count = w >> 32;
        let call = |key: u64, value: Value<'a>| Item {
            decode_index,
            index,
            key,
            value,
        };
        match opcode {
            OPCODE_IMM32 => {
                if !handler(call(key, Value::U32(count as u32))) {
                    return Ok(());
                }
            }
            OPCODE_SEQ32 => {
                let words = words_for_bytes(count * 4);
                if i + words > max {
                    return Err(DecodeError::OutOfRange { decode_index });
                }
                let base = (i * 8) as usize;
                for v in 0..count {
                    let at = base + (v * 4) as usize;
                    let mut b = [0u8; 4];
                    b.copy_from_slice(&kv[at..at + 4]);
                    if !handler(call(key + v, Value::U32(u32::from_le_bytes(b)))) {
                        return Ok(());
                    }
                }
                i += words;
            }
            OPCODE_SEQ64 => {
                if i + count > max {
                    return Err(DecodeError::OutOfRange { decode_index });
                }
                for v in 0..count {
                    if !handler(call(key + v, Value::U64(word(kv, i + v)))) {
                        return Ok(());
                    }
                }
                i += count;
            }
            OPCODE_ARRAY8 | OPCODE_ARRAY32 | OPCODE_ARRAY64 => {
                let elem = match opcode {
                    OPCODE_ARRAY8 => 1,
                    OPCODE_ARRAY32 => 4,
                    _ => 8,
                };
                let words = words_for_bytes(count * elem);
                if i + words > max {
                    return Err(DecodeError::OutOfRange { decode_index });
                }
                let at = (i * 8) as usize;
                let bytes = &kv[at..at + (count * elem) as usize];
                let value = match opcode {
                    OPCODE_ARRAY8 => Value::Array8(bytes),
                    OPCODE_ARRAY32 => Value::Array32(bytes),
                    _ => Value::Array64(bytes),
                };
                if !handler(call(key, value)) {
                    return Ok(());
                }
                i += words;
            }
            _ => {
                return Err(DecodeError::InvalidCommand {
                    decode_index,
                    word: w,
                })
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "nvkv_tests.rs"]
mod tests;

// ============================================================================
// NVIDIA 620.73.04 GMCAPI header, NVKV codec, SystemInfo, and StaticConfig
// ============================================================================

use crate::le::idx;
use nv_rs_abi::NvStatus;

const NV_ERR_INVALID_DATA: NvStatus = NvStatus(0x25);
const NV_ERR_OUT_OF_RANGE: NvStatus = NvStatus(0x5b);

/// Exact 620.73.04 `GMCAPI_COMMANDS` (`gmcapi_table.h`).
pub mod cmd {
    pub const GSP_INIT: u32 = 0x0001_0001;
    pub const EXEC_GENERIC_BOOTLOADER: u32 = 0x0001_0002;
    pub const EXEC_HS_BINARY: u32 = 0x0001_0003;
    pub const GSP_SUSPEND: u32 = 0x0001_0004;
    pub const GSP_RESUME_DONE: u32 = 0x0001_0005;
    pub const BOOTLOAD_GSP_VGPU_PLUGIN_TASK: u32 = 0x0002_0020;
    pub const SHUTDOWN_GSP_VGPU_PLUGIN_TASK: u32 = 0x0002_0021;
    pub const CLEANUP_GSP_VGPU_PLUGIN_RESOURCES: u32 = 0x0002_0023;
}

/// `NVGMC_VGPU_BOOTLOAD_*` NVKV keys (`gmcapi_vgpu.h`).
pub mod vgpu_bootload_key {
    pub const DBDF: u16 = 0x0001;
    pub const GFID: u16 = 0x0002;
    pub const VGPU_TYPE: u16 = 0x0003;
    pub const VM_PID: u16 = 0x0004;
    pub const SWIZZ_ID: u16 = 0x0005;
    pub const NUM_CHANNELS: u16 = 0x0006;
    pub const NUM_PLUGIN_CHANNELS: u16 = 0x0007;
    pub const GUEST_FB_SEGMENT_COUNT: u16 = 0x0008;
    pub const OPTIONS: u16 = 0x1000;
    pub const CHANNEL_MAPPING: u16 = 0x1001;
    pub const GUEST_FB_SEGMENT_PHYS_ADDR_LIST: u16 = 0x1002;
    pub const GUEST_FB_SEGMENT_LENGTH_LIST: u16 = 0x1003;
    pub const PLUGIN_HEAP_MEMORY_PHYS_ADDR: u16 = 0x1004;
    pub const PLUGIN_HEAP_MEMORY_LENGTH: u16 = 0x1005;
    pub const CTRL_BUFF_OFFSET: u16 = 0x1006;
    pub const INIT_TASK_LOG_BUFF_OFFSET: u16 = 0x1007;
    pub const INIT_TASK_LOG_BUFF_SIZE: u16 = 0x1008;
    pub const VGPU_TASK_LOG_BUFF_OFFSET: u16 = 0x1009;
    pub const VGPU_TASK_LOG_BUFF_SIZE: u16 = 0x100a;
    pub const KERNEL_LOG_BUFF_OFFSET: u16 = 0x100b;
    pub const KERNEL_LOG_BUFF_SIZE: u16 = 0x100c;
    pub const MIG_RM_HEAP_MEMORY_PHYS_ADDR: u16 = 0x100d;
    pub const MIG_RM_HEAP_MEMORY_LENGTH: u16 = 0x100e;
}

/// Bit positions for `NVGMC_VGPU_BOOTLOAD_OPTIONS` (`gmcapi_vgpu.h`).
pub mod vgpu_bootload_options {
    pub const DEVICE_PROFILING_ENABLED: u64 = 1 << 0;
    pub const DISABLE_DEFAULT_SMC_EXEC_PART_RESTORE: u64 = 1 << 1;
}

/// `GmcApiGspSuspendParams.flags` (`gmcapi_gsp.h`).
pub mod suspend_flags {
    pub const PM_TRANSITION: u64 = 1 << 0;
    pub const GC6_ENTERING: u64 = 1 << 1;
    pub const HIBERNATE: u64 = 1 << 2;
    pub const FAST: u64 = 1 << 3;
    pub const FORCE: u64 = 1 << 4;
}

/// NVKV 4-bit opcodes (`nvkv.h`).
pub mod opcode {
    pub const IMM32: u8 = 0x0;
    pub const SEQ32: u8 = 0x1;
    pub const SEQ64: u8 = 0x2;
    pub const ARRAY8: u8 = 0x3;
    pub const ARRAY32: u8 = 0x4;
    pub const ARRAY64: u8 = 0x5;
}

/// `NVGMC_SI_*` system info keys (`gmcapi_system_info.h` & `gmcapi_system_info_unstable.h`).
pub mod si_key {
    pub const PCI_DEVICE_ID: u16 = 0x0001;
    pub const PCI_SUB_DEVICE_ID: u16 = 0x0002;
    pub const PCI_REVISION_ID: u16 = 0x0003;

    pub const PCI_CONFIG_MIRROR_BASE: u16 = 0x0010;
    pub const PCI_CONFIG_MIRROR_SIZE: u16 = 0x0011;

    pub const PCIE_ATOMICS_CPL_DEV_CAP_MASK: u16 = 0x0020;

    pub const CHIPSET: u16 = 0x0030;
    pub const CHIPSET_L1SS_ENABLE: u16 = 0x0031;

    pub const HYPERVISOR_TYPE: u16 = 0x0040;
    pub const VIRTUAL_CONFIG_BITS: u16 = 0x0041;

    pub const PCIE_POWER_CONTROL_VALUE: u16 = 0x0050;
    pub const PF0_DEVICE_CONTROL2_REG: u16 = 0x0051;
    pub const PCIE_LINK_CAP: u16 = 0x0052;

    pub const GRID_BUILD_CSP: u16 = 0x0060;

    pub const HOST_ARCH: u16 = 0x0070;
    pub const HOST_OS_TYPE: u16 = 0x0071;
    pub const HOST_PAGE_SIZE: u16 = 0x0078;

    pub const VF_TOTAL_VFS: u16 = 0x0080;
    pub const VF_FIRST_VF_OFFSET: u16 = 0x0081;

    pub const FHB_BUSINFO_REVISION_ID: u16 = 0x0090;
    pub const CHIPSET_BUSINFO_REVISION_ID: u16 = 0x0091;

    pub const DEFAULT_TIMEOUT_US_VGPU: u16 = 0x00a0;
    pub const DEFAULT_TIMEOUT_US_GRAPHICS_MODE: u16 = 0x00a1;
    pub const DEFAULT_TIMEOUT_US_COMPUTE_MODE: u16 = 0x00a2;

    pub const PCIE_FLAGS: u16 = 0x1000;
    pub const PLATFORM_FLAGS: u16 = 0x1001;
    pub const FEATURE_FLAGS: u16 = 0x1002;
    pub const VF_FLAGS: u16 = 0x1003;

    pub const GPU_PHYS_ADDR: u16 = 0x1010;
    pub const GPU_PHYS_FB_ADDR: u16 = 0x1011;
    pub const GPU_PHYS_INST_ADDR: u16 = 0x1012;
    pub const GPU_PHYS_IO_ADDR: u16 = 0x1013;

    pub const NV_DOMAIN_BUS_DEVICE_FUNC: u16 = 0x1020;
    pub const SIM_ACCESS_BUF_PHYS_ADDR: u16 = 0x1021;
    pub const NOTIFY_OP_SHARED_SURF_PHYS_ADDR: u16 = 0x1022;

    pub const PCIE_ATOMICS_OP_MASK: u16 = 0x1030;
    pub const CONSOLE_MEM_SIZE: u16 = 0x1031;
    pub const MAX_USER_VA: u16 = 0x1032;
    pub const CL_FLAGS: u16 = 0x1033;

    pub const SYS_TIMER_OFFSET_NS: u16 = 0x1040;

    pub const VF_FIRST_BAR0_ADDRESS: u16 = 0x1050;
    pub const VF_FIRST_BAR1_ADDRESS: u16 = 0x1051;
    pub const VF_FIRST_BAR2_ADDRESS: u16 = 0x1052;

    pub const FHB_BUSINFO: u16 = 0x1090;
    pub const CHIPSET_BUSINFO: u16 = 0x1091;

    pub const KERNEL_DRIVER_NAME: u16 = 0x1100;
    pub const KERNEL_DRIVER_VERSION_STRING: u16 = 0x1101;
    pub const KERNEL_DRIVER_CHANGELIST: u16 = 0x1102;

    pub const UNSTABLE_INTERFACE_SUPPORT: u16 = 0x1110;

    pub const REGKEY_NAME: u16 = 0x3070;
    pub const REGKEY_VALUE_U32: u16 = 0x3071;
    pub const REGKEY_VALUE_STRING: u16 = 0x3072;
    pub const REGKEY_VALUE_BINARY: u16 = 0x3073;
}

/// `NVGMC_SC_*` static config response keys (`gmcapi_gsp_config.h`).
pub mod sc_key {
    pub const SKU_BOARD_ID: u16 = 0x0001;
    pub const SKU_CONFIG_VERSION: u16 = 0x0002;
    pub const SKU_BUSINESS_CYCLE: u16 = 0x0003;
    pub const CHIP_SUB_REV: u16 = 0x0004;
    pub const EMULATION_REV1: u16 = 0x0005;

    pub const FB_REGION_COUNT: u16 = 0x0010;
    pub const FB_REGION_PERFORMANCE: u16 = 0x0011;
    pub const FB_REGION_FLAGS: u16 = 0x0012;
    pub const FB_REGION_TAG: u16 = 0x0013;

    pub const PDI: u16 = 0x0020;

    pub const GC6_RTD3_TOTAL_BOARD_POWER: u16 = 0x0030;
    pub const GC6_RTD3_PERST_DELAY: u16 = 0x0031;

    pub const VBIOS_SUB_VENDOR: u16 = 0x0050;
    pub const VBIOS_SUB_DEVICE: u16 = 0x0051;
    pub const VBIOS_REVISION: u16 = 0x0052;
    pub const VBIOS_OEM_REVISION: u16 = 0x0053;

    pub const SRIOV_MAX_GFID: u16 = 0x0200;
    pub const VGX_VERSION: u16 = 0x0210;

    pub const INTERNAL_CLIENT_HANDLE: u16 = 0x0ff0;
    pub const INTERNAL_DEVICE_HANDLE: u16 = 0x0ff1;
    pub const INTERNAL_SUBDEVICE_HANDLE: u16 = 0x0ff2;

    pub const BRANDING: u16 = 0x1000;
    pub const MISC_FEATURES: u16 = 0x1001;
    pub const POWER_FEATURES: u16 = 0x1002;

    pub const FB_LENGTH: u16 = 0x1010;
    pub const FB_REGION_BASE: u16 = 0x1011;
    pub const FB_REGION_LIMIT: u16 = 0x1012;
    pub const FB_REGION_RESERVED: u16 = 0x1013;

    pub const BAR1_PDE_BASE: u16 = 0x1020;
    pub const BAR2_PDE_BASE: u16 = 0x1021;

    pub const ECID_INFO: u16 = 0x1040;
    pub const VMMU_SEGMENT_SIZE: u16 = 0x1050;

    pub const WPR_LAYOUT_NON_WPR_HEAP_OFFSET: u16 = 0x1080;
    pub const WPR_LAYOUT_FRTS_OFFSET: u16 = 0x1081;

    pub const ENGINE_MASK: u16 = 0x1100;

    pub const SRIOV_BAR0_SIZE: u16 = 0x1200;
    pub const SRIOV_BAR1_SIZE: u16 = 0x1201;
    pub const SRIOV_BAR2_SIZE: u16 = 0x1202;

    pub const GPU_NAME_STRING: u16 = 0x2000;
    pub const GPU_SHORT_NAME_STRING: u16 = 0x2001;
    pub const GPU_GID_SHA1: u16 = 0x2002;
}

/// Zero-allocation NVKV encoder writing 64-bit little-endian instructions into a byte buffer.
pub struct NvkvWriter<'a> {
    buf: &'a mut [u8],
    byte_pos: usize,
}

impl<'a> NvkvWriter<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, byte_pos: 0 }
    }

    pub const fn bytes_written(&self) -> usize {
        self.byte_pos
    }

    fn push_u64(&mut self, word: u64) -> Result<(), NvStatus> {
        if self.byte_pos + 8 > self.buf.len() {
            return Err(NvStatus(0x02));
        }
        idx::put_u64(self.buf, self.byte_pos, word);
        self.byte_pos += 8;
        Ok(())
    }

    fn checked_hdr_word(op: u8, idx: u16, key: u16, count_or_imm: u32) -> Result<u64, NvStatus> {
        if idx > 0x0fff {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok((key as u64)
            | ((u64::from(idx)) << 16)
            | ((u64::from(op & 0x0f)) << 28)
            | (u64::from(count_or_imm) << 32))
    }

    fn require_capacity(&self, payload_bytes: usize) -> Result<(), NvStatus> {
        let total_bytes = 8usize.checked_add(payload_bytes).ok_or(NvStatus(0x02))?;
        let end = self
            .byte_pos
            .checked_add(total_bytes)
            .ok_or(NvStatus(0x02))?;
        if end > self.buf.len() {
            return Err(NvStatus(0x02));
        }
        Ok(())
    }

    pub fn set_imm32(&mut self, idx: u16, key: u16, val: u32) -> Result<(), NvStatus> {
        let hdr = Self::checked_hdr_word(opcode::IMM32, idx, key, val)?;
        self.push_u64(hdr)
    }

    fn require_seq_key_range(first_key: u16, count: usize) -> Result<(), NvStatus> {
        if count > 0
            && u32::from(first_key)
                .checked_add((count - 1) as u32)
                .is_none_or(|end| end > u32::from(u16::MAX))
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub fn set_seq32(&mut self, idx: u16, first_key: u16, vals: &[u32]) -> Result<(), NvStatus> {
        let count = u32::try_from(vals.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        Self::require_seq_key_range(first_key, vals.len())?;
        let hdr = Self::checked_hdr_word(opcode::SEQ32, idx, first_key, count)?;
        let needed = vals
            .len()
            .div_ceil(2)
            .checked_mul(8)
            .ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        let mut i = 0usize;
        while i < vals.len() {
            let lo = u64::from(vals[i]);
            let hi = if i + 1 < vals.len() {
                u64::from(vals[i + 1])
            } else {
                0
            };
            self.push_u64(lo | (hi << 32))?;
            i += 2;
        }
        Ok(())
    }

    pub fn set_seq64(&mut self, idx: u16, first_key: u16, vals: &[u64]) -> Result<(), NvStatus> {
        let count = u32::try_from(vals.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        Self::require_seq_key_range(first_key, vals.len())?;
        let hdr = Self::checked_hdr_word(opcode::SEQ64, idx, first_key, count)?;
        let needed = vals.len().checked_mul(8).ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        for &v in vals {
            self.push_u64(v)?;
        }
        Ok(())
    }

    pub fn set_array8(&mut self, idx: u16, key: u16, bytes: &[u8]) -> Result<(), NvStatus> {
        let count = u32::try_from(bytes.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let hdr = Self::checked_hdr_word(opcode::ARRAY8, idx, key, count)?;
        let count64 = bytes.len().div_ceil(8);
        let needed = count64.checked_mul(8).ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        let mut i = 0usize;
        while i < bytes.len() {
            self.buf[self.byte_pos + i] = core::hint::black_box(bytes[i]);
            i += 1;
        }
        while i < needed {
            self.buf[self.byte_pos + i] = core::hint::black_box(0);
            i += 1;
        }
        self.byte_pos += needed;
        Ok(())
    }

    /// Encodes a NUL-terminated ASCII string (`NVKV_SET_STRING8` includes trailing NUL in count).
    pub fn set_string8(&mut self, idx: u16, key: u16, s: &[u8]) -> Result<(), NvStatus> {
        let str_len = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        let total = str_len.checked_add(1).ok_or(NvStatus::INVALID_ARGUMENT)?;
        let count = u32::try_from(total).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let hdr = Self::checked_hdr_word(opcode::ARRAY8, idx, key, count)?;
        let count64 = total.div_ceil(8);
        let needed = count64.checked_mul(8).ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        let mut i = 0usize;
        while i < str_len {
            self.buf[self.byte_pos + i] = core::hint::black_box(s[i]);
            i += 1;
        }
        while i < needed {
            self.buf[self.byte_pos + i] = core::hint::black_box(0);
            i += 1;
        }
        self.byte_pos += needed;
        Ok(())
    }

    pub fn set_array32(&mut self, idx: u16, key: u16, vals: &[u32]) -> Result<(), NvStatus> {
        let count = u32::try_from(vals.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let hdr = Self::checked_hdr_word(opcode::ARRAY32, idx, key, count)?;
        let needed = vals
            .len()
            .div_ceil(2)
            .checked_mul(8)
            .ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        let mut i = 0usize;
        while i < vals.len() {
            let lo = u64::from(vals[i]);
            let hi = if i + 1 < vals.len() {
                u64::from(vals[i + 1])
            } else {
                0
            };
            self.push_u64(lo | (hi << 32))?;
            i += 2;
        }
        Ok(())
    }

    pub fn set_array64(&mut self, idx: u16, key: u16, vals: &[u64]) -> Result<(), NvStatus> {
        let count = u32::try_from(vals.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let hdr = Self::checked_hdr_word(opcode::ARRAY64, idx, key, count)?;
        let needed = vals.len().checked_mul(8).ok_or(NvStatus(0x02))?;
        self.require_capacity(needed)?;
        self.push_u64(hdr)?;
        for &v in vals {
            self.push_u64(v)?;
        }
        Ok(())
    }
}

/// Decoded NVKV item value passed to [`decode_nvkv`].
#[derive(Clone, Copy, Debug)]
pub enum NvkvItem<'a> {
    U32(u32),
    U64(u64),
    Array8(&'a [u8]),
    Array32(&'a [u8]),
    Array64(&'a [u8]),
}

/// Zero-allocation NVKV decoder matching `nvkvDecode` (`nvkv.c`).
pub fn decode_nvkv<'a, F>(bytes: &'a [u8], mut handler: F) -> Result<(), NvStatus>
where
    F: FnMut(u16, u16, NvkvItem<'a>) -> bool,
{
    if !(bytes.len() as u64).is_multiple_of(8) {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    let mut off = 0usize;
    while off + 8 <= bytes.len() {
        let word = idx::u64(bytes, off);
        off += 8;
        let key = (word & 0xffff) as u16;
        let idx = ((word >> 16) & 0x0fff) as u16;
        let op = ((word >> 28) & 0x0f) as u8;
        let count_or_imm = (word >> 32) as u32;

        match op {
            opcode::IMM32 => {
                if !handler(idx, key, NvkvItem::U32(count_or_imm)) {
                    return Ok(());
                }
            }
            opcode::SEQ32 => {
                let n = count_or_imm as usize;
                let count64 = n.div_ceil(2);
                let data_bytes = count64.checked_mul(8).ok_or(NV_ERR_OUT_OF_RANGE)?;
                if off + data_bytes > bytes.len() {
                    return Err(NV_ERR_OUT_OF_RANGE);
                }
                if n > 0
                    && u32::from(key)
                        .checked_add((n - 1) as u32)
                        .is_none_or(|end| end > u32::from(u16::MAX))
                {
                    return Err(NV_ERR_INVALID_DATA);
                }
                for i in 0..n {
                    let v = idx::u32(bytes, off + i * 4);
                    let cur_key = key + (i as u16);
                    if !handler(idx, cur_key, NvkvItem::U32(v)) {
                        return Ok(());
                    }
                }
                off += data_bytes;
            }
            opcode::SEQ64 => {
                let n = count_or_imm as usize;
                let data_bytes = n.checked_mul(8).ok_or(NV_ERR_OUT_OF_RANGE)?;
                if off + data_bytes > bytes.len() {
                    return Err(NV_ERR_OUT_OF_RANGE);
                }
                if n > 0
                    && u32::from(key)
                        .checked_add((n - 1) as u32)
                        .is_none_or(|end| end > u32::from(u16::MAX))
                {
                    return Err(NV_ERR_INVALID_DATA);
                }
                for i in 0..n {
                    let v = idx::u64(bytes, off + i * 8);
                    let cur_key = key + (i as u16);
                    if !handler(idx, cur_key, NvkvItem::U64(v)) {
                        return Ok(());
                    }
                }
                off += data_bytes;
            }
            opcode::ARRAY8 => {
                let n = count_or_imm as usize;
                let count64 = n.div_ceil(8);
                let data_bytes = count64.checked_mul(8).ok_or(NV_ERR_OUT_OF_RANGE)?;
                if off + data_bytes > bytes.len() {
                    return Err(NV_ERR_OUT_OF_RANGE);
                }
                if !handler(idx, key, NvkvItem::Array8(&bytes[off..off + n])) {
                    return Ok(());
                }
                off += data_bytes;
            }
            opcode::ARRAY32 => {
                let n = count_or_imm as usize;
                let raw_bytes = n.checked_mul(4).ok_or(NV_ERR_OUT_OF_RANGE)?;
                let count64 = raw_bytes.div_ceil(8);
                let data_bytes = count64.checked_mul(8).ok_or(NV_ERR_OUT_OF_RANGE)?;
                if off + data_bytes > bytes.len() {
                    return Err(NV_ERR_OUT_OF_RANGE);
                }
                if !handler(idx, key, NvkvItem::Array32(&bytes[off..off + raw_bytes])) {
                    return Ok(());
                }
                off += data_bytes;
            }
            opcode::ARRAY64 => {
                let n = count_or_imm as usize;
                let data_bytes = n.checked_mul(8).ok_or(NV_ERR_OUT_OF_RANGE)?;
                if off + data_bytes > bytes.len() {
                    return Err(NV_ERR_OUT_OF_RANGE);
                }
                if !handler(idx, key, NvkvItem::Array64(&bytes[off..off + data_bytes])) {
                    return Ok(());
                }
                off += data_bytes;
            }
            _ => return Err(NvStatus(0x24)),
        }
    }
    Ok(())
}

/// `NVGMC_SI_HOST_ARCH_*` values matching `gmcapi.h`.
pub mod host_arch {
    pub const X86_64: u32 = 1;
    pub const AARCH64: u32 = 4;
}

/// R620 `GMCAPI_CMD_GSP_INIT` system-info parameters (`_kgspEncodeSystemInfo` in `kernel_gsp.c`).
#[derive(Clone, Copy, Debug)]
pub struct R620SystemInfo {
    pub gpu_phys_addr: u64,
    pub gpu_phys_fb_addr: u64,
    pub gpu_phys_inst_addr: u64,
    pub gpu_phys_io_addr: u64,
    pub domain: u32,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub subvendor_id: u16,
    pub subdevice_id: u16,
    pub revision_id: u8,
    /// `NVGMC_SI_HOST_ARCH_*`; the caller supplies the host architecture.
    pub host_arch: u32,
    /// PCI config mirror base and size (`(0, 0)` on chips without a mirror, e.g. Blackwell+).
    pub pci_config_mirror_base: u32,
    pub pci_config_mirror_size: u32,
    /// `NVGMC_SI_PCIE_FLAGS_FLR_SUPPORTED` (derived from PCIe DevCap / KBIF state).
    pub flr_supported: bool,
    /// `NVGMC_SI_PCIE_FLAGS_64B_BAR0_SUPPORTED` (derived from BAR0 type / KBIF state).
    pub bar0_64b_supported: bool,
    pub is_primary: bool,
    pub console_mem_size: u64,
    pub max_user_va: u64,
    pub host_page_size: u64,
    pub notify_op_shared_surface_phys_addr: u64,
    pub enable_resizable_bar: bool,
    pub enable_dyn_bar1_p2p: bool,
    pub unpriv_profiling: bool,
    pub disable_ecc: bool,
    /// `OS_HYPERVISOR_*` (e.g. `3` = KVM, `4` = UNKNOWN), independent of VF count.
    pub hypervisor_type: u32,
    /// `NVGMC_SI_PLATFORM_FLAGS_IS_GRID_BUILD`, sourced independently of `sriov_total_vfs`.
    pub is_grid_build: bool,
    pub sriov_total_vfs: u32,
    pub sriov_first_vf_offset: u32,
    pub sriov_vf_flags: u64,
    pub vf_first_bar0: u64,
    pub vf_first_bar1: u64,
    pub vf_first_bar2: u64,
    pub driver_version: &'static str,
    pub driver_changelist: u32,
}

impl R620SystemInfo {
    pub const fn domain_bus_dev_fn(&self) -> u64 {
        ((self.domain as u64) << 32)
            | ((self.bus as u64) << 8)
            | (((self.device & 0x1f) as u64) << 3)
            | ((self.function & 0x7) as u64)
    }

    /// Encodes the NVKV payload for `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`).
    pub fn encode_nvkv(&self, out: &mut [u8]) -> Result<usize, NvStatus> {
        let mut w = NvkvWriter::new(out);
        let pci_dev = (u32::from(self.device_id) << 16) | u32::from(self.vendor_id);
        let pci_sub = (u32::from(self.subdevice_id) << 16) | u32::from(self.subvendor_id);
        w.set_seq32(
            0,
            si_key::PCI_DEVICE_ID,
            &[pci_dev, pci_sub, u32::from(self.revision_id)],
        )?;
        w.set_seq64(
            0,
            si_key::GPU_PHYS_ADDR,
            &[
                self.gpu_phys_addr,
                self.gpu_phys_fb_addr,
                self.gpu_phys_inst_addr,
                self.gpu_phys_io_addr,
            ],
        )?;
        w.set_seq64(
            0,
            si_key::NV_DOMAIN_BUS_DEVICE_FUNC,
            &[self.domain_bus_dev_fn()],
        )?;
        w.set_imm32(0, si_key::HOST_ARCH, self.host_arch)?;
        w.set_imm32(0, si_key::HOST_OS_TYPE, 1)?; // NVGMC_SI_HOST_OS_TYPE_UNIX
        w.set_seq32(
            0,
            si_key::PCI_CONFIG_MIRROR_BASE,
            &[self.pci_config_mirror_base, self.pci_config_mirror_size],
        )?;
        if self.notify_op_shared_surface_phys_addr != 0 {
            w.set_seq64(
                0,
                si_key::NOTIFY_OP_SHARED_SURF_PHYS_ADDR,
                &[self.notify_op_shared_surface_phys_addr],
            )?;
        }
        w.set_seq64(
            0,
            si_key::CONSOLE_MEM_SIZE,
            &[self.console_mem_size, self.max_user_va],
        )?;
        w.set_imm32(0, si_key::HOST_PAGE_SIZE, self.host_page_size as u32)?;
        w.set_seq32(
            0,
            si_key::DEFAULT_TIMEOUT_US_VGPU,
            &[1_800_000, 4_000_000, 30_000_000],
        )?;
        w.set_seq32(0, si_key::HYPERVISOR_TYPE, &[self.hypervisor_type, 0])?;
        w.set_seq32(
            0,
            si_key::VF_TOTAL_VFS,
            &[self.sriov_total_vfs, self.sriov_first_vf_offset],
        )?;
        w.set_seq64(
            0,
            si_key::VF_FIRST_BAR0_ADDRESS,
            &[self.vf_first_bar0, self.vf_first_bar1, self.vf_first_bar2],
        )?;
        w.set_seq64(0, si_key::SYS_TIMER_OFFSET_NS, &[0])?;
        w.set_imm32(0, si_key::GRID_BUILD_CSP, 0)?;

        let pcie_flags = (if self.flr_supported { 1u64 << 1 } else { 0 })
            | (if self.bar0_64b_supported {
                1u64 << 2
            } else {
                0
            });
        let platform_flags = (if self.is_primary { 1u64 << 2 } else { 0 })
            | (if self.is_grid_build {
                1u64 << 3 // NVGMC_SI_PLATFORM_FLAGS_IS_GRID_BUILD
            } else {
                0
            });
        let feature_flags = (1u64 << 8) | (1u64 << 4); // DEFAULT_CHANNEL_INTERLEAVED_SCHED | CLOCK_BOOST_SUPPORTED
        let vf_flags = self.sriov_vf_flags;
        w.set_seq64(
            0,
            si_key::PCIE_FLAGS,
            &[pcie_flags, platform_flags, feature_flags, vf_flags],
        )?;

        let drv_ver = if self.driver_version.is_empty() {
            "620.73.04"
        } else {
            self.driver_version
        };
        let drv_cl = if self.driver_changelist == 0 {
            39357056
        } else {
            self.driver_changelist
        };
        w.set_string8(0, si_key::KERNEL_DRIVER_NAME, b"NVRM")?;
        w.set_string8(0, si_key::KERNEL_DRIVER_VERSION_STRING, drv_ver.as_bytes())?;
        w.set_imm32(0, si_key::KERNEL_DRIVER_CHANGELIST, drv_cl)?;
        w.set_imm32(0, si_key::UNSTABLE_INTERFACE_SUPPORT, 0x3)?; // RPC | EVENTS

        // Registry overrides encoded via NVGMC_SI_REGKEY_NAME + NVGMC_SI_REGKEY_VALUE_U32
        let mut emit_dword = |name: &[u8], val: u32| -> Result<(), NvStatus> {
            w.set_string8(0, si_key::REGKEY_NAME, name)?;
            w.set_imm32(0, si_key::REGKEY_VALUE_U32, val)
        };
        if self.enable_resizable_bar {
            emit_dword(b"RMResizableBar", 1)?;
        }
        if self.enable_dyn_bar1_p2p {
            emit_dword(b"RmDynamicBar1P2P", 1)?;
        }
        if self.unpriv_profiling {
            emit_dword(b"RmProfilingAdminOnly", 0)?;
        }
        if self.disable_ecc {
            emit_dword(b"RMEnableEcc", 0)?;
        }
        // Let GSP-RM allocate and promote GR global and per-context buffers itself
        // instead of requiring CPU-RM NV2080_CTRL_CMD_GPU_PROMOTE_CTX before GR object alloc.
        emit_dword(b"RMSetClientRMAllocatedCtxBuffer", 0)?;
        if self.sriov_total_vfs > 0 {
            emit_dword(b"RMSetSriovMode", 1)?;
            emit_dword(b"RmEnableVgpuGspSingleVmMode", 1)?;
        }

        Ok(w.bytes_written())
    }
}

/// One FB region reported in `NVGMC_SC_FB_REGION_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvgmcFbRegion {
    pub base: u64,
    pub limit: u64,
    pub reserved: u64,
    pub performance: u32,
    pub flags: u32,
    pub tag: u32,
}

impl NvgmcFbRegion {
    pub const fn empty() -> Self {
        Self {
            base: 0,
            limit: 0,
            reserved: 0,
            performance: 0,
            flags: 0,
            tag: 0,
        }
    }
}

pub const MAX_NVGMC_FB_REGIONS: usize = 16;

/// Presence bits recorded in `R620GspStaticConfig::present_fields` so callers can distinguish
/// an explicit wire zero from an omitted key before installing a decoded static config.
pub mod sc_present {
    pub const GPU_UUID: u32 = 1 << 0;
    pub const GPU_NAME: u32 = 1 << 1;
    pub const GPU_SHORT_NAME: u32 = 1 << 2;
    pub const CHIP_SUB_REV: u32 = 1 << 3;
    pub const FB_LENGTH: u32 = 1 << 4;
    pub const NON_WPR_HEAP_OFFSET: u32 = 1 << 5;
    pub const FRTS_OFFSET: u32 = 1 << 6;
    pub const BAR1_PDE_BASE: u32 = 1 << 7;
    pub const BAR2_PDE_BASE: u32 = 1 << 8;
    pub const SRIOV_MAX_GFID: u32 = 1 << 9;
    pub const SRIOV_BAR0_SIZE: u32 = 1 << 10;
    pub const SRIOV_BAR1_SIZE: u32 = 1 << 11;
    pub const SRIOV_BAR2_SIZE: u32 = 1 << 12;
    pub const VMMU_SEGMENT_SIZE: u32 = 1 << 13;
    pub const INTERNAL_CLIENT: u32 = 1 << 14;
    pub const INTERNAL_DEVICE: u32 = 1 << 15;
    pub const INTERNAL_SUBDEVICE: u32 = 1 << 16;
    pub const FB_REGION_COUNT: u32 = 1 << 17;

    /// Minimum fields required before boot state installs a decoded static config.
    pub const REQUIRED_FOR_INSTALL: u32 =
        FB_LENGTH | INTERNAL_CLIENT | INTERNAL_DEVICE | INTERNAL_SUBDEVICE | FB_REGION_COUNT;
}

/// Per-region field presence bits recorded in `R620GspStaticConfig::fb_region_present`.
pub mod fb_region_present {
    pub const BASE: u8 = 1 << 0;
    pub const LIMIT: u8 = 1 << 1;
    pub const RESERVED: u8 = 1 << 2;
    pub const PERFORMANCE: u8 = 1 << 3;
    pub const FLAGS: u8 = 1 << 4;
    pub const TAG: u8 = 1 << 5;
    pub const REQUIRED_BOUNDS: u8 = BASE | LIMIT;
}

/// Decoded `NVGMC_SC_*` static config response from `GMCAPI_CMD_GSP_INIT` (`0x0001_0001`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct R620GspStaticConfig {
    pub gpu_uuid: [u8; 16],
    pub gpu_name: [u8; 64],
    pub gpu_short_name: [u8; 64],
    pub chip_sub_rev: u8,
    pub fb_length: u64,
    pub non_wpr_heap_offset: u64,
    pub frts_offset: u64,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    pub sriov_max_gfid: u32,
    pub sriov_bar0_size: u64,
    pub sriov_bar1_size: u64,
    pub sriov_bar2_size: u64,
    pub vmmu_segment_size: u64,
    pub internal_client: u32,
    pub internal_device: u32,
    pub internal_subdevice: u32,
    pub fb_region_count: u32,
    pub fb_regions: [NvgmcFbRegion; MAX_NVGMC_FB_REGIONS],
    /// Bitmask of `sc_present::*` keys observed on the wire during `decode_into`.
    pub present_fields: u32,
    /// Per-region `fb_region_present::*` bits observed during `decode_into`.
    pub fb_region_present: [u8; MAX_NVGMC_FB_REGIONS],
}

impl R620GspStaticConfig {
    pub const fn empty() -> Self {
        Self {
            gpu_uuid: [0; 16],
            gpu_name: [0; 64],
            gpu_short_name: [0; 64],
            chip_sub_rev: 0,
            fb_length: 0,
            non_wpr_heap_offset: 0,
            frts_offset: 0,
            bar1_pde_base: 0,
            bar2_pde_base: 0,
            sriov_max_gfid: 0,
            sriov_bar0_size: 0,
            sriov_bar1_size: 0,
            sriov_bar2_size: 0,
            vmmu_segment_size: 0,
            internal_client: 0,
            internal_device: 0,
            internal_subdevice: 0,
            fb_region_count: 0,
            fb_regions: [NvgmcFbRegion::empty(); MAX_NVGMC_FB_REGIONS],
            present_fields: 0,
            fb_region_present: [0; MAX_NVGMC_FB_REGIONS],
        }
    }

    /// Returns `true` when all bits in `mask` (`sc_present::*`) were explicitly present in the
    /// decoded NVKV payload (distinguishing an explicit wire zero from an omitted key).
    #[inline]
    pub const fn has_fields(&self, mask: u32) -> bool {
        (self.present_fields & mask) == mask
    }

    /// Validates that a sparsely decoded static configuration is complete enough to install
    /// into live boot state without replacing an active configuration with
    /// omitted zero defaults or missing declared framebuffer region bounds.
    pub fn validate_for_install(&self) -> Result<(), NvStatus> {
        if !self.has_fields(sc_present::REQUIRED_FOR_INSTALL) {
            return Err(NV_ERR_INVALID_DATA);
        }
        if self.fb_length == 0
            || self.internal_client == 0
            || self.internal_device == 0
            || self.internal_subdevice == 0
        {
            return Err(NV_ERR_INVALID_DATA);
        }
        let count = self.fb_region_count as usize;
        if count > MAX_NVGMC_FB_REGIONS {
            return Err(NV_ERR_INVALID_DATA);
        }
        let mut i = 0usize;
        while i < count {
            if (self.fb_region_present[i] & fb_region_present::REQUIRED_BOUNDS)
                != fb_region_present::REQUIRED_BOUNDS
            {
                return Err(NV_ERR_INVALID_DATA);
            }
            if self.fb_regions[i].base > self.fb_regions[i].limit {
                return Err(NV_ERR_INVALID_DATA);
            }
            i += 1;
        }
        while i < MAX_NVGMC_FB_REGIONS {
            if self.fb_region_present[i] != 0 {
                return Err(NV_ERR_INVALID_DATA);
            }
            i += 1;
        }
        Ok(())
    }

    pub fn decode_into(bytes: &[u8], out: &mut Self) -> Result<(), NvStatus> {
        let mut i = 0usize;
        while i < 16 {
            out.gpu_uuid[i] = core::hint::black_box(0);
            i += 1;
        }
        i = 0;
        while i < 64 {
            out.gpu_name[i] = core::hint::black_box(0);
            out.gpu_short_name[i] = core::hint::black_box(0);
            i += 1;
        }
        out.chip_sub_rev = 0;
        out.fb_length = 0;
        out.non_wpr_heap_offset = 0;
        out.frts_offset = 0;
        out.bar1_pde_base = 0;
        out.bar2_pde_base = 0;
        out.sriov_max_gfid = 0;
        out.sriov_bar0_size = 0;
        out.sriov_bar1_size = 0;
        out.sriov_bar2_size = 0;
        out.vmmu_segment_size = 0;
        out.internal_client = 0;
        out.internal_device = 0;
        out.internal_subdevice = 0;
        out.fb_region_count = 0;
        out.present_fields = 0;
        for r in out.fb_regions.iter_mut() {
            *r = NvgmcFbRegion::empty();
        }
        i = 0;
        while i < MAX_NVGMC_FB_REGIONS {
            out.fb_region_present[i] = 0;
            i += 1;
        }

        let mut shape_err: Option<NvStatus> = None;
        let mut seen_fb_region_count = false;
        let mut max_seen_fb_region_idx: Option<usize> = None;
        decode_nvkv(bytes, |idx, key, item| {
            let reg_idx = idx as usize;
            let region_idx_ok = |seen_count: bool, declared: u32, r_idx: usize| -> bool {
                r_idx < MAX_NVGMC_FB_REGIONS && (!seen_count || r_idx < declared as usize)
            };
            let ok = match key {
                sc_key::GPU_GID_SHA1 => match (idx, item) {
                    (0, NvkvItem::Array8(b)) if b.len() == 16 => {
                        idx::copy(&mut out.gpu_uuid, b);
                        out.present_fields |= sc_present::GPU_UUID;
                        true
                    }
                    _ => false,
                },
                sc_key::GPU_NAME_STRING => match (idx, item) {
                    (0, NvkvItem::Array8(b)) => {
                        let copied = copy_cstr_novec(&mut out.gpu_name, b);
                        if copied {
                            out.present_fields |= sc_present::GPU_NAME;
                        }
                        copied
                    }
                    _ => false,
                },
                sc_key::GPU_SHORT_NAME_STRING => match (idx, item) {
                    (0, NvkvItem::Array8(b)) => {
                        let copied = copy_cstr_novec(&mut out.gpu_short_name, b);
                        if copied {
                            out.present_fields |= sc_present::GPU_SHORT_NAME;
                        }
                        copied
                    }
                    _ => false,
                },
                sc_key::CHIP_SUB_REV => match (idx, item_as_u32(item)) {
                    (0, Some(v)) => {
                        out.chip_sub_rev = v as u8;
                        out.present_fields |= sc_present::CHIP_SUB_REV;
                        true
                    }
                    _ => false,
                },
                sc_key::FB_LENGTH => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.fb_length = v;
                        out.present_fields |= sc_present::FB_LENGTH;
                        true
                    }
                    _ => false,
                },
                sc_key::WPR_LAYOUT_NON_WPR_HEAP_OFFSET => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.non_wpr_heap_offset = v;
                        out.present_fields |= sc_present::NON_WPR_HEAP_OFFSET;
                        true
                    }
                    _ => false,
                },
                sc_key::WPR_LAYOUT_FRTS_OFFSET => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.frts_offset = v;
                        out.present_fields |= sc_present::FRTS_OFFSET;
                        true
                    }
                    _ => false,
                },
                sc_key::BAR1_PDE_BASE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.bar1_pde_base = v;
                        out.present_fields |= sc_present::BAR1_PDE_BASE;
                        true
                    }
                    _ => false,
                },
                sc_key::BAR2_PDE_BASE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.bar2_pde_base = v;
                        out.present_fields |= sc_present::BAR2_PDE_BASE;
                        true
                    }
                    _ => false,
                },
                sc_key::SRIOV_MAX_GFID => match (idx, item_as_u32(item)) {
                    (0, Some(v)) => {
                        out.sriov_max_gfid = v;
                        out.present_fields |= sc_present::SRIOV_MAX_GFID;
                        true
                    }
                    _ => false,
                },
                sc_key::SRIOV_BAR0_SIZE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.sriov_bar0_size = v;
                        out.present_fields |= sc_present::SRIOV_BAR0_SIZE;
                        true
                    }
                    _ => false,
                },
                sc_key::SRIOV_BAR1_SIZE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.sriov_bar1_size = v;
                        out.present_fields |= sc_present::SRIOV_BAR1_SIZE;
                        true
                    }
                    _ => false,
                },
                sc_key::SRIOV_BAR2_SIZE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.sriov_bar2_size = v;
                        out.present_fields |= sc_present::SRIOV_BAR2_SIZE;
                        true
                    }
                    _ => false,
                },
                sc_key::VMMU_SEGMENT_SIZE => match (idx, item_as_u64(item)) {
                    (0, Some(v)) => {
                        out.vmmu_segment_size = v;
                        out.present_fields |= sc_present::VMMU_SEGMENT_SIZE;
                        true
                    }
                    _ => false,
                },
                sc_key::INTERNAL_CLIENT_HANDLE => match (idx, item_as_u32(item)) {
                    (0, Some(v)) => {
                        out.internal_client = v;
                        out.present_fields |= sc_present::INTERNAL_CLIENT;
                        true
                    }
                    _ => false,
                },
                sc_key::INTERNAL_DEVICE_HANDLE => match (idx, item_as_u32(item)) {
                    (0, Some(v)) => {
                        out.internal_device = v;
                        out.present_fields |= sc_present::INTERNAL_DEVICE;
                        true
                    }
                    _ => false,
                },
                sc_key::INTERNAL_SUBDEVICE_HANDLE => match (idx, item_as_u32(item)) {
                    (0, Some(v)) => {
                        out.internal_subdevice = v;
                        out.present_fields |= sc_present::INTERNAL_SUBDEVICE;
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_COUNT => match (idx, item_as_u32(item)) {
                    (0, Some(v)) if (v as usize) <= MAX_NVGMC_FB_REGIONS => {
                        out.fb_region_count = v;
                        out.present_fields |= sc_present::FB_REGION_COUNT;
                        seen_fb_region_count = true;
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_BASE => match item_as_u64(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].base = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::BASE;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_LIMIT => match item_as_u64(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].limit = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::LIMIT;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_RESERVED => match item_as_u64(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].reserved = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::RESERVED;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_PERFORMANCE => match item_as_u32(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].performance = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::PERFORMANCE;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_FLAGS => match item_as_u32(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].flags = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::FLAGS;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                sc_key::FB_REGION_TAG => match item_as_u32(item) {
                    Some(v)
                        if region_idx_ok(seen_fb_region_count, out.fb_region_count, reg_idx) =>
                    {
                        out.fb_regions[reg_idx].tag = v;
                        out.fb_region_present[reg_idx] |= fb_region_present::TAG;
                        max_seen_fb_region_idx =
                            Some(max_seen_fb_region_idx.map_or(reg_idx, |m| m.max(reg_idx)));
                        true
                    }
                    _ => false,
                },
                _ => true,
            };
            if !ok {
                shape_err = Some(NV_ERR_INVALID_DATA);
                return false;
            }
            true
        })?;
        if let Some(err) = shape_err {
            return Err(err);
        }
        if let Some(max_idx) = max_seen_fb_region_idx {
            if !seen_fb_region_count || max_idx >= out.fb_region_count as usize {
                return Err(NV_ERR_INVALID_DATA);
            }
        }
        Ok(())
    }
}

#[inline]
fn item_as_u64(item: NvkvItem<'_>) -> Option<u64> {
    match item {
        NvkvItem::U64(v) => Some(v),
        NvkvItem::Array64(b) if b.len() == 8 => Some(idx::u64(b, 0)),
        _ => None,
    }
}

#[inline]
fn item_as_u32(item: NvkvItem<'_>) -> Option<u32> {
    match item {
        NvkvItem::U32(v) => Some(v),
        NvkvItem::Array32(b) if b.len() == 4 => Some(idx::u32(b, 0)),
        _ => None,
    }
}

/// Bounded C-string copy matching R620 static-config name handling: rejects empty
/// records, stops at the first NUL byte, and always writes a trailing NUL.
#[inline]
fn copy_cstr_novec(dst: &mut [u8], src: &[u8]) -> bool {
    if src.is_empty() || dst.is_empty() {
        return false;
    }
    let max_copy = dst.len() - 1;
    let mut i = 0usize;
    while i < src.len() && i < max_copy {
        let b = src[i];
        if b == 0 {
            break;
        }
        dst[i] = core::hint::black_box(b);
        i += 1;
    }
    while i < dst.len() {
        dst[i] = core::hint::black_box(0);
        i += 1;
    }
    true
}

#[cfg(test)]
mod r620_tests {
    use super::*;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn nvkv_all_opcodes_roundtrip_exact() {
        let mut buf = vec![0u8; 512];
        let mut w = NvkvWriter::new(&mut buf);
        w.set_imm32(0, 0x0070, 1).unwrap();
        w.set_seq32(2, 0x0001, &[0x1111_2222, 0x3333_4444, 0x5555_6666])
            .unwrap();
        w.set_seq64(0, 0x1010, &[0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00])
            .unwrap();
        w.set_string8(0, 0x2000, b"RTX 3060").unwrap();
        w.set_array32(1, 0x0210, &[10, 20, 30]).unwrap();
        w.set_array64(3, 0x1100, &[0xaa, 0xbb]).unwrap();
        let len = w.bytes_written();
        assert_eq!(len % 8, 0);

        let mut seen: Vec<(u16, u16, u64)> = Vec::new();
        let mut seen_str = Vec::new();
        let mut seen_arr32 = Vec::new();
        let mut seen_arr64 = Vec::new();
        decode_nvkv(&buf[..len], |idx, key, item| {
            match item {
                NvkvItem::U32(v) => seen.push((idx, key, u64::from(v))),
                NvkvItem::U64(v) => seen.push((idx, key, v)),
                NvkvItem::Array8(b) => seen_str = b.to_vec(),
                NvkvItem::Array32(b) => seen_arr32 = b.to_vec(),
                NvkvItem::Array64(b) => seen_arr64 = b.to_vec(),
            }
            true
        })
        .unwrap();

        assert_eq!(
            seen,
            vec![
                (0, 0x0070, 1),
                (2, 0x0001, 0x1111_2222),
                (2, 0x0002, 0x3333_4444),
                (2, 0x0003, 0x5555_6666),
                (0, 0x1010, 0x1122_3344_5566_7788),
                (0, 0x1011, 0x99aa_bbcc_ddee_ff00),
            ]
        );
        assert_eq!(seen_str, b"RTX 3060\0");
        assert_eq!(seen_arr32.len(), 12);
        assert_eq!(seen_arr64.len(), 16);
    }

    #[test]
    fn gmcapi_header_and_gsp_init_roundtrip() {
        // The 40-byte header is defined once by the GSP-RM wire module; the
        // NVKV 620 codec only needs to agree with that layout.
        use crate::gpu::gsp_rpc::{GmcApiHeader, GMCAPI_HEADER_BYTES};
        let hdr = GmcApiHeader::request(cmd::GSP_INIT, 256, 7, 49152);
        let mut hbuf = [0u8; GMCAPI_HEADER_BYTES];
        hdr.encode(&mut hbuf).unwrap();
        let dec = GmcApiHeader::decode(&hbuf).unwrap();
        assert_eq!(dec, hdr);
        assert!(!dec.is_response());
        assert_eq!(dec.command_id(), cmd::GSP_INIT);

        let si = R620SystemInfo {
            gpu_phys_addr: 0xf600_0000,
            gpu_phys_fb_addr: 0x40_0000_0000,
            gpu_phys_inst_addr: 0x44_0000_0000,
            gpu_phys_io_addr: 0x1000,
            domain: 0,
            bus: 1,
            device: 0,
            function: 0,
            vendor_id: 0x10de,
            device_id: 0x2504,
            subvendor_id: 0x1462,
            subdevice_id: 0x397d,
            revision_id: 0xa1,
            host_arch: host_arch::X86_64,
            pci_config_mirror_base: 0x0008_8000,
            pci_config_mirror_size: 0x0000_1000,
            flr_supported: false,
            bar0_64b_supported: true,
            is_primary: true,
            console_mem_size: 0x10_0000,
            max_user_va: 0x7fff_ffff_f000,
            host_page_size: 4096,
            notify_op_shared_surface_phys_addr: 0x1_0000_0000,
            enable_resizable_bar: true,
            enable_dyn_bar1_p2p: true,
            unpriv_profiling: true,
            disable_ecc: false,
            hypervisor_type: 3,
            is_grid_build: true,
            sriov_total_vfs: 0,
            sriov_first_vf_offset: 0,
            sriov_vf_flags: 0,
            vf_first_bar0: 0,
            vf_first_bar1: 0,
            vf_first_bar2: 0,
            driver_version: "620.73.04",
            driver_changelist: 39357056,
        };
        let mut tx = vec![0u8; 4096];
        let n = si.encode_nvkv(&mut tx).unwrap();
        let mut found_driver_ver = Vec::new();
        let mut found_dev_id = 0u32;
        let mut found_io_addr = 0u64;
        let mut found_host_arch = 0u32;
        let mut found_console_mem = 0u64;
        let mut found_hyp = 0u32;
        let mut found_pcie_flags = 0u64;
        let mut found_plat_flags = 0u64;
        decode_nvkv(&tx[..n], |_, key, item| {
            match (key, item) {
                (si_key::PCI_DEVICE_ID, NvkvItem::U32(v)) => found_dev_id = v,
                (si_key::GPU_PHYS_IO_ADDR, NvkvItem::U64(v)) => found_io_addr = v,
                (si_key::HOST_ARCH, NvkvItem::U32(v)) => found_host_arch = v,
                (si_key::CONSOLE_MEM_SIZE, NvkvItem::U64(v)) => found_console_mem = v,
                (si_key::HYPERVISOR_TYPE, NvkvItem::U32(v)) => found_hyp = v,
                (si_key::PCIE_FLAGS, NvkvItem::U64(v)) => found_pcie_flags = v,
                (si_key::PLATFORM_FLAGS, NvkvItem::U64(v)) => found_plat_flags = v,
                (si_key::KERNEL_DRIVER_VERSION_STRING, NvkvItem::Array8(b)) => {
                    found_driver_ver = b.to_vec();
                }
                _ => {}
            }
            true
        })
        .unwrap();
        assert_eq!(found_dev_id, 0x2504_10de);
        assert_eq!(found_io_addr, 0x1000);
        assert_eq!(found_host_arch, host_arch::X86_64);
        assert_eq!(found_console_mem, 0x10_0000);
        assert_eq!(found_hyp, 3);
        assert_eq!(found_pcie_flags, 1u64 << 2); // bar0_64b_supported=true, flr_supported=false
        assert_ne!(found_plat_flags & (1u64 << 3), 0);
        assert_eq!(found_driver_ver, b"620.73.04\0");

        // Build synthetic NVGMC_SC response and decode into R620GspStaticConfig
        let mut rx = vec![0u8; 1024];
        let mut rw = NvkvWriter::new(&mut rx);
        let uuid: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        rw.set_array8(0, sc_key::GPU_GID_SHA1, &uuid).unwrap();
        rw.set_string8(0, sc_key::GPU_NAME_STRING, b"NVIDIA GeForce RTX 3060")
            .unwrap();
        rw.set_seq64(0, sc_key::FB_LENGTH, &[12u64 << 30]).unwrap();
        rw.set_seq64(0, sc_key::WPR_LAYOUT_NON_WPR_HEAP_OFFSET, &[0x2_f000_0000])
            .unwrap();
        rw.set_seq64(0, sc_key::BAR1_PDE_BASE, &[0x2_efe0_0000])
            .unwrap();
        rw.set_seq64(0, sc_key::BAR2_PDE_BASE, &[0x2_efc0_0000])
            .unwrap();
        rw.set_imm32(0, sc_key::FB_REGION_COUNT, 1).unwrap();
        rw.set_seq64(0, sc_key::FB_REGION_BASE, &[0, 0x2_efff_ffff, 0])
            .unwrap();
        rw.set_imm32(0, sc_key::SRIOV_MAX_GFID, 8).unwrap();
        let rx_len = rw.bytes_written();

        let mut cfg = R620GspStaticConfig::empty();
        R620GspStaticConfig::decode_into(&rx[..rx_len], &mut cfg).unwrap();
        assert_eq!(cfg.gpu_uuid, uuid);
        assert_eq!(&cfg.gpu_name[..24], b"NVIDIA GeForce RTX 3060\0");
        assert_eq!(cfg.fb_length, 12u64 << 30);
        assert_eq!(cfg.non_wpr_heap_offset, 0x2_f000_0000);
        assert_eq!(cfg.bar1_pde_base, 0x2_efe0_0000);
        assert_eq!(cfg.bar2_pde_base, 0x2_efc0_0000);
        assert_eq!(cfg.fb_region_count, 1);
        assert_eq!(cfg.fb_regions[0].base, 0);
        assert_eq!(cfg.fb_regions[0].limit, 0x2_efff_ffff);
        assert_eq!(cfg.sriov_max_gfid, 8);
    }

    #[test]
    fn nvkv_writer_rejects_short_buffers_and_out_of_range_indices_atomically() {
        let mut small = [0xeeu8; 16];
        let mut w = NvkvWriter::new(&mut small);
        w.set_imm32(0, 0x0070, 1).unwrap();
        assert_eq!(w.bytes_written(), 8);
        // Only 8 bytes left: a 2-word record (header + 8B) must fail without advancing bytes_written.
        assert_eq!(w.set_seq64(0, 0x1010, &[42]), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);
        assert_eq!(w.set_seq32(0, 0x0001, &[1]), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);
        assert_eq!(w.set_array8(0, 0x2000, b"hi"), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);
        assert_eq!(w.set_string8(0, 0x2000, b"hi"), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);
        assert_eq!(w.set_array32(0, 0x0210, &[1]), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);
        assert_eq!(w.set_array64(0, 0x1100, &[1]), Err(NvStatus(0x02)));
        assert_eq!(w.bytes_written(), 8);

        // Index > 0x0fff must be rejected rather than silently masked to 12 bits.
        let mut big = [0u8; 64];
        let mut wb = NvkvWriter::new(&mut big);
        assert_eq!(
            wb.set_imm32(4096, 0x0070, 1),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(wb.bytes_written(), 0);
    }

    #[test]
    fn nvkv_rejects_wrapping_sequences_and_malformed_static_config_shapes() {
        // 2-element SEQ32 starting at 0xffff would wrap key to 0 -> must reject with 0x25.
        let mut buf = [0u8; 16];
        let hdr32 = 0xffffu64 | ((u64::from(opcode::SEQ32)) << 28) | (2u64 << 32);
        buf[..8].copy_from_slice(&hdr32.to_le_bytes());
        assert_eq!(decode_nvkv(&buf, |_, _, _| true), Err(NvStatus(0x25)));

        // 2-element SEQ64 starting at 0xffff would wrap key to 0 -> must reject with 0x25.
        let mut buf64 = [0u8; 24];
        let hdr64 = 0xffffu64 | ((u64::from(opcode::SEQ64)) << 28) | (2u64 << 32);
        buf64[..8].copy_from_slice(&hdr64.to_le_bytes());
        assert_eq!(decode_nvkv(&buf64, |_, _, _| true), Err(NvStatus(0x25)));

        // Recognized static-config key with wrong width (U32 for FB_LENGTH) must fail.
        let mut bad_width = [0u8; 32];
        let mut w = NvkvWriter::new(&mut bad_width);
        w.set_imm32(0, sc_key::FB_LENGTH, 123).unwrap();
        let n = w.bytes_written();
        let mut cfg = R620GspStaticConfig::empty();
        assert_eq!(
            R620GspStaticConfig::decode_into(&bad_width[..n], &mut cfg),
            Err(NvStatus(0x25))
        );

        // Recognized scalar key at non-zero index must fail.
        let mut bad_idx = [0u8; 32];
        let mut w2 = NvkvWriter::new(&mut bad_idx);
        w2.set_seq64(1, sc_key::FB_LENGTH, &[123]).unwrap();
        let n2 = w2.bytes_written();
        assert_eq!(
            R620GspStaticConfig::decode_into(&bad_idx[..n2], &mut cfg),
            Err(NV_ERR_INVALID_DATA)
        );
    }

    #[test]
    fn nvkv_re_review_validation_cases() {
        // 1. Truncated payload must return NV_ERR_OUT_OF_RANGE (0x5b), not 0x25.
        let mut trunc_seq64 = [0u8; 8];
        let hdr_trunc = 0x1010u64 | ((u64::from(opcode::SEQ64)) << 28) | (1u64 << 32);
        trunc_seq64.copy_from_slice(&hdr_trunc.to_le_bytes());
        assert_eq!(
            decode_nvkv(&trunc_seq64, |_, _, _| true),
            Err(NV_ERR_OUT_OF_RANGE)
        );
        let mut trunc_arr8 = [0u8; 8];
        let hdr_arr8 = 0x2000u64 | ((u64::from(opcode::ARRAY8)) << 28) | (4u64 << 32);
        trunc_arr8.copy_from_slice(&hdr_arr8.to_le_bytes());
        assert_eq!(
            decode_nvkv(&trunc_arr8, |_, _, _| true),
            Err(NV_ERR_OUT_OF_RANGE)
        );

        // 2. Sequence writers must reject key wrap atomically before writing.
        let mut wbuf = [0u8; 64];
        let mut w = NvkvWriter::new(&mut wbuf);
        assert_eq!(
            w.set_seq32(0, 0xffff, &[1, 2]),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(w.bytes_written(), 0);
        assert_eq!(
            w.set_seq64(0, 0xffff, &[1, 2]),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(w.bytes_written(), 0);
        // Single-element sequence at 0xffff stays within u16::MAX and succeeds.
        w.set_seq64(0, 0xffff, &[42]).unwrap();
        assert_eq!(w.bytes_written(), 16);

        // 3. GPU_GID_SHA1 requires exact 16-byte length.
        let mut cfg = R620GspStaticConfig::empty();
        for bad_len in [1usize, 15, 17] {
            let mut b = [0u8; 64];
            let mut wb = NvkvWriter::new(&mut b);
            let data = vec![0xabu8; bad_len];
            wb.set_array8(0, sc_key::GPU_GID_SHA1, &data).unwrap();
            let n = wb.bytes_written();
            assert_eq!(
                R620GspStaticConfig::decode_into(&b[..n], &mut cfg),
                Err(NV_ERR_INVALID_DATA)
            );
        }

        // 4. GPU_NAME_STRING / GPU_SHORT_NAME_STRING reject empty & guarantee NUL termination.
        let mut empty_name = [0u8; 32];
        let mut we = NvkvWriter::new(&mut empty_name);
        we.set_array8(0, sc_key::GPU_NAME_STRING, &[]).unwrap();
        let ne = we.bytes_written();
        assert_eq!(
            R620GspStaticConfig::decode_into(&empty_name[..ne], &mut cfg),
            Err(NV_ERR_INVALID_DATA)
        );

        let mut long_name = [0u8; 256];
        let mut wl = NvkvWriter::new(&mut long_name);
        let mut raw65 = [b'A'; 65];
        raw65[64] = 0;
        wl.set_array8(0, sc_key::GPU_NAME_STRING, &raw65).unwrap();
        wl.set_array8(0, sc_key::GPU_SHORT_NAME_STRING, &raw65)
            .unwrap();
        let nl = wl.bytes_written();
        R620GspStaticConfig::decode_into(&long_name[..nl], &mut cfg).unwrap();
        assert_eq!(cfg.gpu_name[63], 0);
        assert_eq!(cfg.gpu_name[62], b'A');
        assert_eq!(cfg.gpu_short_name[63], 0);
        assert_eq!(cfg.gpu_short_name[62], b'A');

        // 5. One-element ARRAY64 for FB_LENGTH is accepted (matches gmcapi scalar_u64).
        let mut arr_fb = [0u8; 32];
        let mut wa = NvkvWriter::new(&mut arr_fb);
        wa.set_array64(0, sc_key::FB_LENGTH, &[16u64 << 30])
            .unwrap();
        let na = wa.bytes_written();
        R620GspStaticConfig::decode_into(&arr_fb[..na], &mut cfg).unwrap();
        assert_eq!(cfg.fb_length, 16u64 << 30);

        // 6. FB_REGION_COUNT > MAX_NVGMC_FB_REGIONS (16) is rejected.
        let mut bad_cnt = [0u8; 32];
        let mut wc = NvkvWriter::new(&mut bad_cnt);
        wc.set_imm32(0, sc_key::FB_REGION_COUNT, 17).unwrap();
        let nc = wc.bytes_written();
        assert_eq!(
            R620GspStaticConfig::decode_into(&bad_cnt[..nc], &mut cfg),
            Err(NV_ERR_INVALID_DATA)
        );

        // 7. Indexed FB_REGION_* >= declared FB_REGION_COUNT is rejected.
        let mut bad_reg = [0u8; 64];
        let mut wr = NvkvWriter::new(&mut bad_reg);
        wr.set_imm32(0, sc_key::FB_REGION_COUNT, 1).unwrap();
        wr.set_seq64(1, sc_key::FB_REGION_BASE, &[0x1000]).unwrap();
        let nr = wr.bytes_written();
        assert_eq!(
            R620GspStaticConfig::decode_into(&bad_reg[..nr], &mut cfg),
            Err(NV_ERR_INVALID_DATA)
        );

        // 8. Presence tracking distinguishes explicit zero from omitted keys and
        //    validate_for_install() rejects incomplete sparse responses before install.
        let mut sparse = [0u8; 256];
        let ns = {
            let mut ws = NvkvWriter::new(&mut sparse);
            ws.set_seq64(0, sc_key::FB_LENGTH, &[12u64 << 30]).unwrap();
            ws.set_imm32(0, sc_key::INTERNAL_CLIENT_HANDLE, 0xc1d0_0001)
                .unwrap();
            ws.set_imm32(0, sc_key::INTERNAL_DEVICE_HANDLE, 0x0080_0001)
                .unwrap();
            ws.set_imm32(0, sc_key::INTERNAL_SUBDEVICE_HANDLE, 0x2080_0001)
                .unwrap();
            ws.set_imm32(0, sc_key::CHIP_SUB_REV, 0).unwrap();
            ws.set_imm32(0, sc_key::FB_REGION_COUNT, 2).unwrap();
            ws.set_seq64(0, sc_key::FB_REGION_BASE, &[0]).unwrap();
            ws.set_seq64(0, sc_key::FB_REGION_LIMIT, &[(12u64 << 30) - 1])
                .unwrap();
            ws.bytes_written()
        };
        R620GspStaticConfig::decode_into(&sparse[..ns], &mut cfg).unwrap();
        assert!(cfg.has_fields(sc_present::CHIP_SUB_REV));
        assert!(!cfg.has_fields(sc_present::BAR1_PDE_BASE));
        // Region 1 is declared by FB_REGION_COUNT=2 but omitted -> rejected for install.
        assert_eq!(cfg.validate_for_install(), Err(NV_ERR_INVALID_DATA));

        // Adding region 1's BASE and LIMIT completes the installable configuration.
        let extra = {
            let mut ws2 = NvkvWriter::new(&mut sparse[ns..]);
            ws2.set_seq64(1, sc_key::FB_REGION_BASE, &[12u64 << 30])
                .unwrap();
            ws2.set_seq64(1, sc_key::FB_REGION_LIMIT, &[(12u64 << 30) + 0xffff])
                .unwrap();
            ws2.bytes_written()
        };
        R620GspStaticConfig::decode_into(&sparse[..ns + extra], &mut cfg).unwrap();
        assert_eq!(cfg.validate_for_install(), Ok(()));
    }
}
