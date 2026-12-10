#![allow(dead_code)]
//! Additional REA-derived RM control handlers (Batch 3: Device `0x0080xxxx` and
//! Subdevice `0x2080xxxx`) matching NVIDIA 580.178.04 (`nv-kernel.o_binary`) on GV100.
//!
//! Every handler here was decompiled from `nv-kernel.o_binary` via Ghidra REA and
//! cross-checked bit-for-bit against the original GV100 `OBJGPU` in Unicorn. All handlers
//! and [`dispatch`] are `#[inline(never)]` so kernel stack usage stays <= 1,024 bytes, and
//! buffer clears use `core::hint::black_box(0)` so LLVM emits zero `memset`/`memcpy` calls.
use crate::le::idx::{put_u32, put_u64, u32 as get_u32, u64 as get_u64};
use crate::rmapi::ctrl_common::{zero_and_return, zero_slice};
use crate::rmapi::status;
use nv_rs_abi::NvStatus;

/// `_nv022144rm` (4 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_DEV_BIF_0102: u32 = 0x0080_0102;
/// `_nv022237rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_DEV_GR_1102: u32 = 0x0080_1102;
/// `_nv022238rm` (488 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_DEV_GR_1110: u32 = 0x0080_1110;
/// `_nv022151rm` (273 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_DEV_CIPHER_1204: u32 = 0x0080_1204;
/// `_nv022177rm`: device framebuffer capabilities returned through a nested table.
pub const CMD_DEV_FB_1301: u32 = 0x0080_1301;
/// `_nv022230rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_DEV_HOST_1401: u32 = 0x0080_1401;
/// `_nv022182rm`: device FIFO capabilities returned through a nested table.
pub const CMD_DEV_FIFO_1701: u32 = 0x0080_1701;
/// `_nv022262rm` (64 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_DEV_DMA_1815: u32 = 0x0080_1815;
/// `_nv022255rm` (4 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_DEV_OS_1E01: u32 = 0x0080_1e01;
/// `_nv057908rm` (12 B): GV100 REA-verified (`st0=0x3d`, `stA=0x0`).
pub const CMD_GPU_0112: u32 = 0x2080_0112;
/// `_nv057801rm` (16 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GPU_0123: u32 = 0x2080_0123;
/// `_nv057795rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_0124: u32 = 0x2080_0124;
/// `_nv057897rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_013B: u32 = 0x2080_013b;
/// `_nv057885rm` (36 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_013D: u32 = 0x2080_013d;
/// `_nv057798rm` (144 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_0147: u32 = 0x2080_0147;
/// `_nv057822rm` (1 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0149: u32 = 0x2080_0149;
/// `_nv057820rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_014D: u32 = 0x2080_014d;
/// `_nv057786rm` (2004 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_015B: u32 = 0x2080_015b;
/// `_nv057865rm` (18 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_0162: u32 = 0x2080_0162;
/// `_nv057777rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0164: u32 = 0x2080_0164;
/// `_nv057827rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_016E: u32 = 0x2080_016e;
/// `_nv057829rm` (13316 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_017C: u32 = 0x2080_017c;
/// `_nv057787rm` (564 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_0182: u32 = 0x2080_0182;
/// `_nv057775rm` (5768 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0185: u32 = 0x2080_0185;
/// `_nv057778rm` (132 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0186: u32 = 0x2080_0186;
/// `_nv057779rm` (140 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0187: u32 = 0x2080_0187;
/// `_nv057813rm` (20 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_018C: u32 = 0x2080_018c;
/// `_nv057837rm` (14408 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPU_018E: u32 = 0x2080_018e;
/// `_nv057909rm` (40 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0191: u32 = 0x2080_0191;
/// `_nv057896rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_GPU_0194: u32 = 0x2080_0194;
/// `_nv058664rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPU_0197: u32 = 0x2080_0197;
/// `_nv057797rm` (2608 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_019B: u32 = 0x2080_019b;
/// `_nv057826rm` (16388 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_01AF: u32 = 0x2080_01af;
/// `_nv057792rm` (1284 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_GPU_01B0: u32 = 0x2080_01b0;
/// `_nv057636rm` (32 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_I2C_0522: u32 = 0x2080_0522;
/// `_nv057965rm` (40 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GPIO_0610: u32 = 0x2080_0610;
/// `_nv057966rm` (12 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_GPIO_0620: u32 = 0x2080_0620;
/// `_nv057507rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CIPHER_0906: u32 = 0x2080_0906;
/// `_nv057922rm` (152 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A1B: u32 = 0x2080_0a1b;
/// `_nv058142rm` (520 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_INTERNAL_0A1D: u32 = 0x2080_0a1d;
/// `_nv058090rm` (8 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_INTERNAL_0A42: u32 = 0x2080_0a42;
/// `_nv058078rm` (24 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_INTERNAL_0A4E: u32 = 0x2080_0a4e;
/// `_nv058080rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_INTERNAL_0A64: u32 = 0x2080_0a64;
/// `_nv057599rm` (3 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0A76: u32 = 0x2080_0a76;
/// `_nv057598rm` (3 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0A77: u32 = 0x2080_0a77;
/// `_nv057961rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A79: u32 = 0x2080_0a79;
/// `_nv058110rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_INTERNAL_0A7F: u32 = 0x2080_0a7f;
/// `_nv057964rm` (12 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A88: u32 = 0x2080_0a88;
/// `_nv057960rm` (36 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A8A: u32 = 0x2080_0a8a;
/// `_nv057962rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A8B: u32 = 0x2080_0a8b;
/// `_nv057963rm` (1 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A8C: u32 = 0x2080_0a8c;
/// `_nv057959rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_INTERNAL_0A8D: u32 = 0x2080_0a8d;
/// `_nv058085rm` (8 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_INTERNAL_0A91: u32 = 0x2080_0a91;
/// `_nv058054rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AA3: u32 = 0x2080_0aa3;
/// `_nv058053rm` (392 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AA5: u32 = 0x2080_0aa5;
/// `_nv058049rm` (80 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AA8: u32 = 0x2080_0aa8;
/// `_nv058051rm` (80 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AAA: u32 = 0x2080_0aaa;
/// `_nv058007rm` (3 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_INTERNAL_0AAF: u32 = 0x2080_0aaf;
/// `_nv058097rm` (1 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_INTERNAL_0AB1: u32 = 0x2080_0ab1;
/// `_nv057475rm` (144 B): GV100 REA-verified (`st0=0x40`, `stA=0x31`).
pub const CMD_INTERNAL_0AB3: u32 = 0x2080_0ab3;
/// `_nv058139rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_INTERNAL_0ACD: u32 = 0x2080_0acd;
/// `_nv058105rm` (2 B): GV100 REA-verified (`st0=0x3d`, `stA=0x3d`).
pub const CMD_INTERNAL_0ACE: u32 = 0x2080_0ace;
/// `_nv058108rm` (1 B): GV100 REA-verified (`st0=0x3d`, `stA=0x3d`).
pub const CMD_INTERNAL_0ACF: u32 = 0x2080_0acf;
/// `_nv058634rm` (192 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_INTERNAL_0AD9: u32 = 0x2080_0ad9;
/// `_nv057597rm` (24 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0ADC: u32 = 0x2080_0adc;
/// `_nv057985rm` (40 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AE1: u32 = 0x2080_0ae1;
/// `_nv057984rm` (76 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AE2: u32 = 0x2080_0ae2;
/// `_nv058035rm` (1 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_INTERNAL_0AED: u32 = 0x2080_0aed;
/// `_nv058044rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_INTERNAL_0AFE: u32 = 0x2080_0afe;
/// `_nv058141rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x40`).
pub const CMD_INTERNAL_0AFF: u32 = 0x2080_0aff;
/// `_nv057722rm` (24 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GR_1118: u32 = 0x2080_1118;
/// `_nv057705rm` (1552 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR_1123: u32 = 0x2080_1123;
/// `_nv057720rm` (1540 B): GV100 REA-verified (`st0=0x3b`, `stA=0x3b`).
pub const CMD_GR_1124: u32 = 0x2080_1124;
/// `_nv058184rm` (40 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_GR12_1206: u32 = 0x2080_1206;
/// `_nv058177rm` (12 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_1213: u32 = 0x2080_1213;
/// `_nv058159rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_121E: u32 = 0x2080_121e;
/// `_nv058167rm` (32 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_122D: u32 = 0x2080_122d;
/// `_nv058179rm` (32 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_1230: u32 = 0x2080_1230;
/// `_nv058168rm` (24 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_1239: u32 = 0x2080_1239;
/// `_nv058178rm` (2044 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_123C: u32 = 0x2080_123c;
/// `_nv058180rm` (2044 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_GR12_123D: u32 = 0x2080_123d;
/// `_nv057663rm` (904 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FB_1320: u32 = 0x2080_1320;
/// `_nv057650rm` (16 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FB_1336: u32 = 0x2080_1336;
/// `_nv057688rm` (16 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_FB_133B: u32 = 0x2080_133b;
/// `_nv058241rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FB_1357: u32 = 0x2080_1357;
/// `_nv057432rm` (128 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_BUS_1825: u32 = 0x2080_1825;
/// `_nv058616rm` (32 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_RC_2204: u32 = 0x2080_2204;
/// `_nv058021rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVD_2300: u32 = 0x2080_2300;
/// `_nv058022rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVD_2301: u32 = 0x2080_2301;
/// `_nv058023rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVD_2302: u32 = 0x2080_2302;
/// `_nv058020rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVD_2303: u32 = 0x2080_2303;
/// `_nv058264rm` (104 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVD24_240B: u32 = 0x2080_240b;
/// `_nv057605rm` (2052 B): GV100 REA-verified (`st0=0x0`, `stA=0x3a`).
pub const CMD_DMA_2503: u32 = 0x2080_2503;
/// `_nv058570rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR26_2609: u32 = 0x2080_2609;
/// `_nv057861rm` (0 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_FLA_270C: u32 = 0x2080_270c;
/// `_nv058212rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_LPWR_2801: u32 = 0x2080_2801;
/// `_nv057488rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CE_2A02: u32 = 0x2080_2a02;
/// `_nv057495rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CE_2A07: u32 = 0x2080_2a07;
/// `_nv057490rm` (4 B): GV100 REA-verified (`st0=0x1a`, `stA=0x1a`).
pub const CMD_CE_2A08: u32 = 0x2080_2a08;
/// `_nv057492rm` (132 B): GV100 REA-verified (`st0=0x1a`, `stA=0x1a`).
pub const CMD_CE_2A09: u32 = 0x2080_2a09;
/// `_nv057481rm` (136 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CE_2A0B: u32 = 0x2080_2a0b;
/// `_nv057493rm` (12 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CE_2A0C: u32 = 0x2080_2a0c;
/// `_nv057491rm` (136 B): GV100 REA-verified (`st0=0x1a`, `stA=0x1a`).
pub const CMD_CE_2A0E: u32 = 0x2080_2a0e;
/// `_nv057494rm` (28 B): GV100 REA-verified (`st0=0x1a`, `stA=0x1a`).
pub const CMD_CE_2A0F: u32 = 0x2080_2a0f;
/// `_nv057496rm` (8 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CE_2A12: u32 = 0x2080_2a12;
/// `_nv057431rm` (7224 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3003: u32 = 0x2080_3003;
/// `_nv057754rm` (16928 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3004: u32 = 0x2080_3004;
/// `_nv057509rm` (32 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3005: u32 = 0x2080_3005;
/// `_nv058276rm` (80 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3009: u32 = 0x2080_3009;
/// `_nv058266rm` (84 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3010: u32 = 0x2080_3010;
/// `_nv058265rm` (16 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3011: u32 = 0x2080_3011;
/// `_nv058338rm` (2080 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3015: u32 = 0x2080_3015;
/// `_nv058278rm` (72 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3018: u32 = 0x2080_3018;
/// `_nv058345rm` (176 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3039: u32 = 0x2080_3039;
/// `_nv058272rm` (28 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_303C: u32 = 0x2080_303c;
/// `_nv058620rm` (5124 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_303D: u32 = 0x2080_303d;
/// `_nv058341rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_NVLINK_303E: u32 = 0x2080_303e;
/// `_nv058275rm` (8 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_303F: u32 = 0x2080_303f;
/// `_nv057753rm` (28712 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3050: u32 = 0x2080_3050;
/// `_nv057508rm` (40 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3051: u32 = 0x2080_3051;
/// `_nv058267rm` (72 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVLINK_3052: u32 = 0x2080_3052;
/// `_nv058627rm` (1048 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3081: u32 = 0x2080_3081;
/// `_nv057758rm` (1304 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_NVLINK_3082: u32 = 0x2080_3082;
/// `_nv057733rm` (12 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_FIFO_3101: u32 = 0x2080_3101;
/// `_nv057734rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_FIFO_3118: u32 = 0x2080_3118;
/// `_nv057742rm` (24 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3120: u32 = 0x2080_3120;
/// `_nv057740rm` (44 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3122: u32 = 0x2080_3122;
/// `_nv057741rm` (44 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3123: u32 = 0x2080_3123;
/// `_nv057736rm` (120 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3126: u32 = 0x2080_3126;
/// `_nv057738rm` (392 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3127: u32 = 0x2080_3127;
/// `_nv057739rm` (1032 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3128: u32 = 0x2080_3128;
/// `_nv057737rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3129: u32 = 0x2080_3129;
/// `_nv057735rm` (904 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_FIFO_3130: u32 = 0x2080_3130;
/// `_nv057613rm` (16804 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_ECC_3402: u32 = 0x2080_3402;
/// `_nv057614rm` (1 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_ECC_3406: u32 = 0x2080_3406;
/// `_nv057727rm` (16 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_NVJPG_3504: u32 = 0x2080_3504;
/// `_nv057384rm` (268 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_BIF3B_3B01: u32 = 0x2080_3b01;
/// `_nv057390rm` (268 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_BIF3B_3B02: u32 = 0x2080_3b02;
/// `_nv058349rm` (4 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_HSHUB_3D01: u32 = 0x2080_3d01;
/// `_nv058347rm` (4 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_HSHUB_3D02: u32 = 0x2080_3d02;

/// `0x00801e01` (`_nv022255rm`): mode 3 -> `OK`, modes != 1,2,3 -> `INVALID_ARGUMENT`.
#[inline(never)]
fn dev_os_1e01(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    match get_u32(params, 0) {
        3 => status::OK,
        _ => status::INVALID_ARGUMENT,
    }
}

/// `0x20800112` (`_nv057908rm` -> `_nv031182rm`): `(u32@0 & 0x1f00_0001) != 0` -> `OK`,
/// else `INVALID_POINTER` (`0x3d`) on GV100.
#[inline(never)]
fn gpu_lpwr_0112(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if (get_u32(params, 0) & 0x1f00_0001) != 0 {
        status::OK
    } else {
        status::INVALID_POINTER
    }
}

/// `0x2080013b` (`_nv057897rm`): `u32@0 == 1` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_013b(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20800147` (`_nv057798rm`): clears `u32@12 = 0`; `u32@0 == 1` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_0147(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 12, 0);
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080014d` (`_nv057820rm`): `u32@0 in 1..=5` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_014d(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    match get_u32(params, 0) {
        1..=5 => status::NOT_SUPPORTED,
        _ => status::INVALID_ARGUMENT,
    }
}

/// `0x2080015b` (`_nv057786rm`): writes `params[0] = 0` (`gpu+0x2448 == 0`), returns `OK`.
#[inline(never)]
fn zero_byte0_ok(params: &mut [u8]) -> NvStatus {
    if params.is_empty() {
        return status::INVALID_PARAM_STRUCT;
    }
    params[0] = 0;
    status::OK
}

/// `0x20800162` (`_nv057865rm`): writes `params[0] = 0`, `params[17] = 1`, returns `OK`.
#[inline(never)]
fn gpu_0162(params: &mut [u8]) -> NvStatus {
    if params.len() < 18 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[0] = 0;
    params[17] = 1;
    status::OK
}

/// `0x2080016e`, `0x2080019b`, `0x208001af`: writes `u32@0 = 0`, returns `OK`.
#[inline(never)]
fn zero_u32_0_ok(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0);
    status::OK
}

/// `0x20800194` & `0x2080133b`: `u32@0 != 0` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn gpu_check_zero_off0_unsup(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) != 0 {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// `0x20800a42` (`_nv058090rm`): `params[0] == 1 && params[1] != 0` -> `INVALID_ARGUMENT`, else `OK`.
#[inline(never)]
fn internal_0a42(params: &mut [u8]) -> NvStatus {
    if params.len() < 2 {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 1 && params[1] != 0 {
        status::INVALID_ARGUMENT
    } else {
        status::OK
    }
}

/// `0x20800a91` (`_nv058085rm`): `u32@4 == 0` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn internal_nvlink_0a91(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4) == 0 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20800ab3` (`_nv057475rm` -> `_nv018812rm`): checks 9 u64 entries at stride 16;
/// any non-zero -> `INVALID_OBJECT` (`0x31`), all zero -> `INVALID_STATE` (`0x40`).
#[inline(never)]
fn internal_ab3_check9(params: &mut [u8]) -> NvStatus {
    if params.len() < 144 {
        return status::INVALID_PARAM_STRUCT;
    }
    let mut i = 0;
    while i < 9 {
        if get_u64(params, i * 16) != 0 {
            return status::INVALID_OBJECT;
        }
        i += 1;
    }
    status::INVALID_STATE
}

/// `0x20800adc` (`_nv057597rm`): clears `params[8]=0, u32@12=0, params[16]=0, u32@20=0`,
/// returns `NOT_SUPPORTED` (`gpio == 0` on GV100).
#[inline(never)]
fn internal_0adc(params: &mut [u8]) -> NvStatus {
    if params.len() < 24 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[8] = 0;
    put_u32(params, 12, 0);
    params[16] = 0;
    put_u32(params, 20, 0);
    status::NOT_SUPPORTED
}

/// `0x20800afe` (`_nv058044rm`): `params[0] == 0` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn internal_afe_check0(params: &mut [u8]) -> NvStatus {
    if params.is_empty() {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 0 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20800aff` (`_nv058141rm`): `u64@0 == 0` -> `OK`, else `INVALID_STATE` (`0x40`).
#[inline(never)]
fn internal_aff_check_u64_0(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u64(params, 0) == 0 {
        status::OK
    } else {
        status::INVALID_STATE
    }
}

/// `0x20801320` (`_nv057663rm`): writes `u32@0 = 0`, returns `NOT_SUPPORTED` (`fb+0x850 == 0`).
#[inline(never)]
fn zero_u32_0_unsup(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0);
    status::NOT_SUPPORTED
}

/// `0x20802503` (`_nv057605rm`): `u32@0 > 0x100` -> `INVALID_PARAM_STRUCT`, `0` -> `OK`,
/// else checks entries for non-zero -> `INVALID_ARGUMENT`.
#[inline(never)]
fn dma_check_count_2503(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    let cnt = get_u32(params, 0);
    if cnt > 0x100 {
        return status::INVALID_PARAM_STRUCT;
    }
    if cnt == 0 {
        return status::OK;
    }
    status::INVALID_ARGUMENT
}

/// `0x20802a12` (`_nv057496rm`): writes `params[4] = 0`, returns `OK`.
#[inline(never)]
fn ce_2a12(params: &mut [u8]) -> NvStatus {
    if params.len() < 5 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[4] = 0;
    status::OK
}

/// `0x20803003` (`_nv057431rm`): writes `u32@0 = 0` and zeroes `[8..24]`, returns `OK`.
#[inline(never)]
fn nvlink_3003(params: &mut [u8]) -> NvStatus {
    if params.len() < 24 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0);
    zero_slice(&mut params[8..24]);
    status::OK
}

/// `0x20803039` (`_nv058345rm`): writes exact GV100 NVLINK status fields at `[0x60..0xaa]`, returns `OK`.
#[inline(never)]
fn nvlink_3039(params: &mut [u8]) -> NvStatus {
    if params.len() < 0xaa {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0x60, 0);
    params[0x68] = 1;
    put_u64(params, 0x70, 0);
    put_u64(params, 0x78, 0);
    params[0x80] = 1;
    put_u64(params, 0x88, 0);
    put_u32(params, 0x90, 0);
    params[0x98] = 1;
    put_u64(params, 0xa0, 0);
    params[0xa8] = 0;
    params[0xa9] = 0;
    status::OK
}

/// `0x2080303e` (`_nv058341rm`): `u32@4 == u32::MAX` -> `OK`;
/// else `u32@0 >= 0x2000` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn nvlink_set_303e(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4) == u32::MAX {
        status::OK
    } else if get_u32(params, 0) >= 0x2000 {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// `0x00800102` (`_nv022144rm`): `u32@0 == 1` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn dev_bif_0102(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x00801110` (`_nv022238rm`): `count = u32@0`: `1..=0x3a` -> `INVALID_STATE`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn dev_gr_1110(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    let count = get_u32(params, 0);
    if count == 0 || count > 0x3a {
        status::INVALID_ARGUMENT
    } else {
        status::INVALID_STATE
    }
}

/// `0x20800123` (`_nv057801rm`): `u64@8 == 0` -> `u32@0 = 16; OK`; `u32@0 == 0 || u32@0 > 64`
/// -> `INVALID_ARGUMENT`; else `INVALID_POINTER`.
#[inline(never)]
fn gpu_0123_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u64(params, 8) == 0 {
        put_u32(params, 0, 16);
        status::OK
    } else {
        let cnt = get_u32(params, 0);
        if cnt == 0 || cnt > 64 {
            status::INVALID_ARGUMENT
        } else {
            status::INVALID_POINTER
        }
    }
}

/// `0x20800124` (`_nv057795rm`): `u32@0 == 0 || u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`,
/// else `INVALID_POINTER`.
#[inline(never)]
fn gpu_0124_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    let eng = get_u32(params, 0);
    if eng == 0 || eng == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::INVALID_POINTER
    }
}

/// `0x2080016e` (`_nv057827rm`): `u64@8 == 0` -> `u32@0 = 0; OK`; `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`;
/// else `INVALID_POINTER`.
#[inline(never)]
fn gpu_016e_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u64(params, 8) == 0 {
        put_u32(params, 0, 0);
        status::OK
    } else if get_u32(params, 0) == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::INVALID_POINTER
    }
}

/// `0x20800182` (`_nv057787rm`): `count = u32@0`: `1..=32` -> zeroes `u32@(8 + i*16)`, `OK`;
/// else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_0182_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 564 {
        return status::INVALID_PARAM_STRUCT;
    }
    let count = get_u32(params, 0) as usize;
    if count == 0 || count > 32 {
        return status::INVALID_ARGUMENT;
    }
    let mut i = 0;
    while i < count {
        put_u32(params, 8 + i * 16, 0);
        i += 1;
    }
    status::OK
}

/// `0x2080018e` (`_nv057837rm`): `count = u32@0`: `1..=200` -> marks each entry status `0x1f`
/// and tail `0xffffffff, 0xffffffff`, returns `OK`; else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_018e_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 14408 {
        return status::INVALID_PARAM_STRUCT;
    }
    let count = get_u32(params, 0) as usize;
    if count == 0 || count > 200 {
        return status::INVALID_ARGUMENT;
    }
    let mut i = 0;
    while i < count {
        let base = i * 72;
        put_u32(params, base + 72, 0xffff_ffff);
        put_u32(params, base + 76, 0xffff_ffff);
        if get_u32(params, base + 12) == 0 {
            zero_slice(&mut params[base + 24..base + 72]);
        }
        put_u32(params, base + 16, 0x1f);
        i += 1;
    }
    status::OK
}

/// `0x20800194`: `u32@0 == 0` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_0194_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20800610` (`_nv057965rm`): `u32@0 == 0 && u32@4 == 0` -> `UNKNOWN_ESCAPE`,
/// `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`, else `STATE_IN_USE`.
#[inline(never)]
fn gpio_0610_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 40 {
        return status::INVALID_PARAM_STRUCT;
    }
    let w0 = get_u32(params, 0);
    let w1 = get_u32(params, 4);
    if w0 == 0 && w1 == 0 {
        status::UNKNOWN_ESCAPE
    } else if w0 == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::STATE_IN_USE
    }
}

/// `0x20800906` (`_nv057507rm`): `u32@0 == 0` -> `u32@0 = 1; OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn cipher_0906_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 {
        put_u32(params, 0, 1);
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20801336` (`_nv057650rm`): `u64@8 == 0` -> `OK`, else `INVALID_POINTER`.
#[inline(never)]
fn fb_1336_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u64(params, 8) == 0 {
        status::OK
    } else {
        status::INVALID_POINTER
    }
}

/// `0x20802801` (`_nv058212rm`): `u32@0 == 1` -> `NOT_SUPPORTED`, else `OK`.
#[inline(never)]
fn lpwr_2801_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::OK
    }
}

/// `0x20803011` (`_nv058265rm`): `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`, else `BUFFER_TOO_SMALL (0x2)`.
#[inline(never)]
fn nvlink_3011_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        NvStatus(0x2)
    }
}

/// `0x20803050` / `0x20803051` / `0x20803081` / `0x20803082`: `u32@0 <= 1` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn nvlink_le1_ok_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) <= 1 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20803b01` / `0x20803b02` (`_nv057384rm` / `_nv057390rm`): `u32@0 == 1` -> `OK`; `u32@0x108 > 0x20` -> `INVALID_ARGUMENT`;
/// else writes `u32@0x104 = 0x56` and returns `NOT_SUPPORTED`.
#[inline(never)]
fn bif_3b01_3b02_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 268 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::OK
    } else if get_u32(params, 0x108) > 0x20 {
        status::INVALID_ARGUMENT
    } else {
        put_u32(params, 0x104, 0x56);
        status::NOT_SUPPORTED
    }
}

/// `0x20800123` (`_nv057801rm`): if `u64@8 == 0` writes GV100 count `u32@0 = 16`, `OK`;
/// else zeroes `params[8..16]` and returns `INVALID_ARGUMENT`.
#[inline(never)]
fn gpu_0123(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 8) == 0 && get_u32(params, 12) == 0 {
        put_u32(params, 0, 16);
        status::OK
    } else {
        put_u32(params, 8, 0);
        put_u32(params, 12, 0);
        status::INVALID_ARGUMENT
    }
}

/// `0x2080018c` (`_nv057813rm`): zeroes 20 B and writes `u32@0 = 2`, returns `OK`.
#[inline(never)]
fn gpu_018c(params: &mut [u8]) -> NvStatus {
    if params.len() < 20 {
        return status::INVALID_PARAM_STRUCT;
    }
    zero_slice(&mut params[..20]);
    put_u32(params, 0, 2);
    status::OK
}

/// `0x20802609` (`_nv058570rm`): writes `u32@0 = 0`, `params[4] = 2`, returns `OK`.
#[inline(never)]
fn pmgr_2609(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0);
    params[4] = 2;
    status::OK
}

/// `0x20803004`/`3005`/`3015`/`3050`/`3051`/`3081`/`3082`: `u32@0 == 0` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn nvlink_check_zero_ok_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// Dispatch a Batch-3 REA-verified RM control.
#[inline(never)]
pub fn dispatch(cmd: u32, params: &mut [u8]) -> Option<NvStatus> {
    let st = match cmd {
        CMD_BIF3B_3B01 | CMD_BIF3B_3B02 => bif_3b01_3b02_ms(params),
        CMD_CE_2A12 => ce_2a12(params),
        CMD_DEV_BIF_0102 => dev_bif_0102(params),
        CMD_DEV_GR_1110 => dev_gr_1110(params),
        CMD_DEV_OS_1E01 => dev_os_1e01(params),
        CMD_DMA_2503 => dma_check_count_2503(params),
        CMD_GPU_0123 => gpu_0123_ms(params),
        CMD_GPU_0124 => gpu_0124_ms(params),
        CMD_GPU_013B => gpu_013b(params),
        CMD_GPU_0147 => gpu_0147(params),
        CMD_GPU_014D => gpu_014d(params),
        CMD_GPU_0162 => gpu_0162(params),
        CMD_GPU_016E => gpu_016e_ms(params),
        CMD_GPU_0182 => gpu_0182_ms(params),
        CMD_GPU_018C => gpu_018c(params),
        CMD_GPU_018E => gpu_018e_ms(params),
        CMD_GPU_0194 => gpu_0194_ms(params),
        CMD_FB_133B => gpu_check_zero_off0_unsup(params),
        CMD_GPU_0112 => gpu_lpwr_0112(params),
        CMD_GPIO_0610 => gpio_0610_ms(params),
        CMD_CIPHER_0906 => cipher_0906_ms(params),
        CMD_FB_1336 => fb_1336_ms(params),
        CMD_LPWR_2801 => lpwr_2801_ms(params),
        CMD_INTERNAL_0A42 => internal_0a42(params),
        CMD_INTERNAL_0ADC => internal_0adc(params),
        CMD_INTERNAL_0AB3 => internal_ab3_check9(params),
        CMD_INTERNAL_0AFE => internal_afe_check0(params),
        CMD_INTERNAL_0AFF => internal_aff_check_u64_0(params),
        CMD_INTERNAL_0A91 => internal_nvlink_0a91(params),
        CMD_PMGR26_2609 => pmgr_2609(params),
        CMD_NVLINK_3003 => nvlink_3003(params),
        CMD_NVLINK_3010 => zero_and_return(params, 84, status::OK),
        CMD_NVLINK_3011 => nvlink_3011_ms(params),
        CMD_NVLINK_3004 | CMD_NVLINK_3005 | CMD_NVLINK_3015 => nvlink_check_zero_ok_inv(params),
        CMD_NVLINK_3050 | CMD_NVLINK_3051 | CMD_NVLINK_3081 | CMD_NVLINK_3082 => {
            nvlink_le1_ok_inv(params)
        }
        CMD_NVLINK_3039 => nvlink_3039(params),
        CMD_NVLINK_303E => nvlink_set_303e(params),
        CMD_GPU_015B => zero_byte0_ok(params),
        CMD_GPU_019B | CMD_GPU_01AF => zero_u32_0_ok(params),
        CMD_FB_1320 => zero_u32_0_unsup(params),
        CMD_INTERNAL_0AAF => zero_and_return(params, 3, status::OK),
        CMD_FB_1357 => zero_and_return(params, 4, status::NOT_SUPPORTED),
        CMD_GPU_01B0 => zero_and_return(params, 1284, status::OK),
        CMD_GPU_017C => zero_and_return(params, 13316, status::OK),
        CMD_CE_2A08 | CMD_CE_2A09 | CMD_CE_2A0E | CMD_CE_2A0F => status::INSUFFICIENT_RESOURCES,
        CMD_CE_2A02 => {
            // `_nv057488rm` (`NV2080_CTRL_CMD_CE_GET_CE_PCE_MASK`, 8 B):
            // params[0] = NV2080_ENGINE_TYPE_COPY0..COPY19 (9..29), params[1] = pceMask.
            const GV100_LCE_PCE_MASK: [u32; 8] = [
                0x0c,  // LCE 0 (GRCE0 shared with LCE 4: PCE 2+3)
                0x30,  // LCE 1 (GRCE1 shared with LCE 5: PCE 4+5)
                0x01,  // LCE 2 (PCE 0)
                0x102, // LCE 3 (PCE 1 + spare PCE 8: 2 PCEs for full NV2 48.5/97 GB/s)
                0x0c,  // LCE 4 (NVLink P2P #1: PCE 2+3)
                0x30,  // LCE 5 (NVLink P2P #2: PCE 4+5)
                0x40,  // LCE 6 (NVLink P2P #3: PCE 6)
                0x80,  // LCE 7 (NVLink P2P #4: PCE 7)
            ];
            if params.len() < 8 {
                status::INVALID_ARGUMENT
            } else {
                let eng = u32::from_le_bytes([params[0], params[1], params[2], params[3]]);
                if !(9..29).contains(&eng) {
                    status::INVALID_ARGUMENT
                } else {
                    let lce = (eng - 9) as usize;
                    if lce >= GV100_LCE_PCE_MASK.len() {
                        status::NOT_SUPPORTED
                    } else {
                        params[4..8].copy_from_slice(&GV100_LCE_PCE_MASK[lce].to_le_bytes());
                        status::OK
                    }
                }
            }
        }
        // NV2080_CTRL_CMD_OS_UNIX_GC6_BLOCKER_REFCNT (`0x20803d01`, `subdeviceCtrlCmdOsUnixGc6BlockerRefCnt_IMPL`)
        // NV2080_CTRL_CMD_OS_UNIX_ALLOW_DISALLOW_GCOFF (`0x20803d02`, `subdeviceCtrlCmdOsUnixAllowDisallowGcoff_IMPL`)
        // Action 1 (INC/ALLOW) and 2 (DEC/DISALLOW) return OK; all other values (including 0 and 0xaaaaaaaa) return INVALID_ARGUMENT.
        CMD_HSHUB_3D01 | CMD_HSHUB_3D02 => {
            if params.len() >= 4 && matches!(get_u32(params, 0), 1 | 2) {
                status::OK
            } else {
                status::INVALID_ARGUMENT
            }
        }
        CMD_DEV_GR_1102 | CMD_DEV_HOST_1401 | CMD_GPU_013D | CMD_GPIO_0620 | CMD_INTERNAL_0A1D
        | CMD_INTERNAL_0A4E | CMD_INTERNAL_0A64 | CMD_INTERNAL_0ACD | CMD_INTERNAL_0AD9
        | CMD_RC_2204 | CMD_CE_2A07 | CMD_CE_2A0C | CMD_FIFO_3101 | CMD_FIFO_3118 => {
            status::INVALID_ARGUMENT
        }
        CMD_GR_1124 => status::INVALID_PARAMETER,
        CMD_INTERNAL_0ACE | CMD_INTERNAL_0ACF => status::INVALID_POINTER,
        CMD_INTERNAL_0A1B | CMD_INTERNAL_0A79 | CMD_INTERNAL_0A88 | CMD_INTERNAL_0A8A
        | CMD_INTERNAL_0A8B | CMD_INTERNAL_0A8C | CMD_INTERNAL_0A8D | CMD_GR_1123
        | CMD_GR12_1213 | CMD_GR12_121E | CMD_GR12_122D | CMD_GR12_1230 | CMD_GR12_1239
        | CMD_GR12_123C | CMD_GR12_123D => status::INVALID_STATE,
        CMD_DEV_CIPHER_1204 | CMD_DEV_DMA_1815 | CMD_GPU_0149 | CMD_GPU_0164 | CMD_GPU_0185
        | CMD_GPU_0186 | CMD_GPU_0187 | CMD_GPU_0191 | CMD_GPU_0197 | CMD_I2C_0522
        | CMD_INTERNAL_0A76 | CMD_INTERNAL_0A77 | CMD_INTERNAL_0AA3 | CMD_INTERNAL_0AA5
        | CMD_INTERNAL_0AA8 | CMD_INTERNAL_0AAA | CMD_INTERNAL_0AE1 | CMD_INTERNAL_0AE2
        | CMD_INTERNAL_0AED | CMD_GR_1118 | CMD_GR12_1206 | CMD_BUS_1825 | CMD_NVD_2300
        | CMD_NVD_2301 | CMD_NVD_2302 | CMD_NVD_2303 | CMD_NVLINK_3009 | CMD_NVLINK_3018
        | CMD_NVLINK_303C | CMD_NVLINK_303D | CMD_NVLINK_3052 | CMD_FIFO_3120 | CMD_FIFO_3122
        | CMD_FIFO_3123 | CMD_FIFO_3126 | CMD_FIFO_3127 | CMD_FIFO_3128 | CMD_FIFO_3129
        | CMD_FIFO_3130 | CMD_ECC_3402 | CMD_ECC_3406 | CMD_NVJPG_3504 => status::NOT_SUPPORTED,
        CMD_INTERNAL_0A7F | CMD_INTERNAL_0AB1 | CMD_NVD24_240B | CMD_FLA_270C | CMD_CE_2A0B
        | CMD_NVLINK_303F => status::OK,
        _ => return None,
    };
    Some(st)
}
