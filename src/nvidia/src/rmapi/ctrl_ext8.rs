//! Additional REA-derived RM control handlers (Batch 8: Subdevice BinaryApi `0x2081xxxx`, SubdeviceDiag `0x208fxxxx`, GSYNC `0x30f1xxxx`, VGPU `0xa081`/`0xa082`/`0xa084`, Profiler `0x90cc`, Display `0x5070`, Debugger `0x83de`, GR Context `0x0090`, TSG `0xa06c`) matching NVIDIA 580.178.04 (`nv-kernel.o_binary`) on GV100.
//!
//! Every handler here was decompiled from `nv-kernel.o_binary` via Ghidra REA and
//! cross-checked against the GV100 `OBJGPU` in Unicorn. All handlers and [`dispatch`]
//! are `#[inline(never)]` so kernel stack usage stays <= 1,024 bytes, and buffer clears
//! use `core::hint::black_box` so LLVM emits zero `memset`/`memcpy` calls.
use crate::le::idx::{put_u16, put_u32, u32 as get_u32};
use crate::rmapi::ctrl_common::zero_and_return;
use crate::rmapi::status;
use nv_rs_abi::NvStatus;

/// `_nv039904rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0101: u32 = 0x0090_0101;
/// `_nv033782rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0102: u32 = 0x0090_0102;
/// `_nv039901rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0103: u32 = 0x0090_0103;
/// `_nv033780rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_GRCTX_0104: u32 = 0x0090_0104;
/// `_nv039900rm` (1 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0105: u32 = 0x0090_0105;
/// `_nv033779rm` (1 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0106: u32 = 0x0090_0106;
/// `_nv039902rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0107: u32 = 0x0090_0107;
/// `_nv033781rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_0108: u32 = 0x0090_0108;
/// `_nv039903rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_010B: u32 = 0x0090_010b;
/// `_nv033778rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GRCTX_010C: u32 = 0x0090_010c;
/// `_nv017859rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0xffff`).
pub const CMD_SUBBIN_0101: u32 = 0x2081_0101;
/// `_nv017851rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_0102: u32 = 0x2081_0102;
/// `_nv017856rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_0103: u32 = 0x2081_0103;
/// `_nv017857rm` (48 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0105: u32 = 0x2081_0105;
/// `_nv017855rm` (520 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0106: u32 = 0x2081_0106;
/// `_nv017858rm` (2 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_0107: u32 = 0x2081_0107;
/// `_nv017853rm` (176 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0109: u32 = 0x2081_0109;
/// `_nv017848rm` (132 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_010A: u32 = 0x2081_010a;
/// `_nv017849rm` (152 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_010B: u32 = 0x2081_010b;
/// `_nv017847rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_010C: u32 = 0x2081_010c;
/// `_nv017846rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_010D: u32 = 0x2081_010d;
/// `_nv017852rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_010E: u32 = 0x2081_010e;
/// `_nv017860rm` (8204 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_SUBBIN_010F: u32 = 0x2081_010f;
/// `_nv017863rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0110: u32 = 0x2081_0110;
/// `_nv017864rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0111: u32 = 0x2081_0111;
/// `_nv017854rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0112: u32 = 0x2081_0112;
/// `_nv017862rm` (9220 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0113: u32 = 0x2081_0113;
/// `_nv017861rm` (8200 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_SUBBIN_0114: u32 = 0x2081_0114;
/// `_nv022583rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_0401: u32 = 0x208f_0401;
/// `_nv022585rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_0403: u32 = 0x208f_0403;
/// `_nv022578rm` (28 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_DIAG_0506: u32 = 0x208f_0506;
/// `_nv022580rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_050E: u32 = 0x208f_050e;
/// `_nv022579rm` (3 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_0510: u32 = 0x208f_0510;
/// `_nv022581rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_0511: u32 = 0x208f_0511;
/// `_nv022577rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_0515: u32 = 0x208f_0515;
/// `_nv022576rm` (12 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_DIAG_0701: u32 = 0x208f_0701;
/// `_nv022573rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x2c`).
pub const CMD_DIAG_0702: u32 = 0x208f_0702;
/// `_nv022574rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_DIAG_0703: u32 = 0x208f_0703;
/// `_nv022575rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_DIAG_0704: u32 = 0x208f_0704;
/// `_nv022587rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1101: u32 = 0x208f_1101;
/// `_nv022588rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1102: u32 = 0x208f_1102;
/// `_nv022589rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_DIAG_1105: u32 = 0x208f_1105;
/// `_nv022590rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1206: u32 = 0x208f_1206;
/// `_nv022593rm` (16 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_DIAG_1700: u32 = 0x208f_1700;
/// `_nv022591rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_DIAG_1702: u32 = 0x208f_1702;
/// `_nv022595rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1901: u32 = 0x208f_1901;
/// `_nv022596rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1902: u32 = 0x208f_1902;
/// `_nv022594rm` (65552 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DIAG_1903: u32 = 0x208f_1903;
/// `_nv034538rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_GSYNC_0101: u32 = 0x30f1_0101;
/// `_nv034535rm` (16 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0102: u32 = 0x30f1_0102;
/// `_nv034527rm` (36 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0103: u32 = 0x30f1_0103;
/// `_nv034541rm` (36 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0104: u32 = 0x30f1_0104;
/// `_nv034525rm` (52 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0105: u32 = 0x30f1_0105;
/// `_nv034523rm` (52 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_GSYNC_0106: u32 = 0x30f1_0106;
/// `_nv034531rm` (24 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0110: u32 = 0x30f1_0110;
/// `_nv034544rm` (24 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0111: u32 = 0x30f1_0111;
/// `_nv034546rm` (16 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0112: u32 = 0x30f1_0112;
/// `_nv034536rm` (16 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0113: u32 = 0x30f1_0113;
/// `_nv034537rm` (64 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0114: u32 = 0x30f1_0114;
/// `_nv034532rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0120: u32 = 0x30f1_0120;
/// `_nv034545rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0121: u32 = 0x30f1_0121;
/// `_nv034547rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0130: u32 = 0x30f1_0130;
/// `_nv034526rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0140: u32 = 0x30f1_0140;
/// `_nv034540rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0141: u32 = 0x30f1_0141;
/// `_nv034529rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x1f`).
pub const CMD_GSYNC_0150: u32 = 0x30f1_0150;
/// `_nv034543rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x1f`).
pub const CMD_GSYNC_0151: u32 = 0x30f1_0151;
/// `_nv034530rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0153: u32 = 0x30f1_0153;
/// `_nv034534rm` (96 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0160: u32 = 0x30f1_0160;
/// `_nv034548rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_GSYNC_0170: u32 = 0x30f1_0170;
/// `_nv034542rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0172: u32 = 0x30f1_0172;
/// `_nv034528rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0173: u32 = 0x30f1_0173;
/// `_nv034539rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0180: u32 = 0x30f1_0180;
/// `_nv034551rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0181: u32 = 0x30f1_0181;
/// `_nv034550rm` (32 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0185: u32 = 0x30f1_0185;
/// `_nv034524rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0186: u32 = 0x30f1_0186;
/// `_nv034533rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0187: u32 = 0x30f1_0187;
/// `_nv034549rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x26`).
pub const CMD_GSYNC_0188: u32 = 0x30f1_0188;
/// `_nv026890rm` (28 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0101: u32 = 0x5070_0101;
/// `_nv026905rm` (32 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0102: u32 = 0x5070_0102;
/// `_nv026898rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0105: u32 = 0x5070_0105;
/// `_nv026892rm` (1020 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0109: u32 = 0x5070_0109;
/// `_nv026888rm` (20 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_010B: u32 = 0x5070_010b;
/// `_nv026894rm` (20 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_010C: u32 = 0x5070_010c;
/// `_nv026884rm` (20 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_010D: u32 = 0x5070_010d;
/// `_nv026904rm` (32 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_010E: u32 = 0x5070_010e;
/// `_nv026886rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0120: u32 = 0x5070_0120;
/// `_nv026903rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_020F: u32 = 0x5070_020f;
/// `_nv026896rm` (44 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0404: u32 = 0x5070_0404;
/// `_nv026902rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0458: u32 = 0x5070_0458;
/// `_nv026900rm` (1608 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DISP50_0620: u32 = 0x5070_0620;
/// `_nv042314rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0301: u32 = 0x83de_0301;
/// `_nv042313rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0302: u32 = 0x83de_0302;
/// `_nv042299rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0307: u32 = 0x83de_0307;
/// `_nv042285rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0308: u32 = 0x83de_0308;
/// `_nv042295rm` (56 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_030B: u32 = 0x83de_030b;
/// `_nv042282rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_030F: u32 = 0x83de_030f;
/// `_nv042281rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0310: u32 = 0x83de_0310;
/// `_nv042301rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0313: u32 = 0x83de_0313;
/// `_nv042306rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0314: u32 = 0x83de_0314;
/// `_nv042294rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0315: u32 = 0x83de_0315;
/// `_nv042310rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0316: u32 = 0x83de_0316;
/// `_nv042307rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0317: u32 = 0x83de_0317;
/// `_nv042296rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0318: u32 = 0x83de_0318;
/// `_nv042312rm` (1544 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_031A: u32 = 0x83de_031a;
/// `_nv042315rm` (1544 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_031B: u32 = 0x83de_031b;
/// `_nv042311rm` (1048 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_031C: u32 = 0x83de_031c;
/// `_nv042283rm` (3208 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_031D: u32 = 0x83de_031d;
/// `_nv042298rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_031F: u32 = 0x83de_031f;
/// `_nv042284rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0320: u32 = 0x83de_0320;
/// `_nv042303rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0321: u32 = 0x83de_0321;
/// `_nv042305rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0322: u32 = 0x83de_0322;
/// `_nv042302rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0323: u32 = 0x83de_0323;
/// `_nv042304rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0324: u32 = 0x83de_0324;
/// `_nv042287rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0325: u32 = 0x83de_0325;
/// `_nv042289rm` (3616 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_DBG_0326: u32 = 0x83de_0326;
/// `_nv042308rm` (3616 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_DBG_0327: u32 = 0x83de_0327;
/// `_nv042291rm` (72 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0328: u32 = 0x83de_0328;
/// `_nv042300rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_032A: u32 = 0x83de_032a;
/// `_nv042286rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_032B: u32 = 0x83de_032b;
/// `_nv056733rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0401: u32 = 0x83de_0401;
/// `_nv056732rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0402: u32 = 0x83de_0402;
/// `_nv056723rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0403: u32 = 0x83de_0403;
/// `_nv056715rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0404: u32 = 0x83de_0404;
/// `_nv056721rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0405: u32 = 0x83de_0405;
/// `_nv056719rm` (56 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0407: u32 = 0x83de_0407;
/// `_nv056718rm` (4824 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_DBG_0408: u32 = 0x83de_0408;
/// `_nv056712rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0409: u32 = 0x83de_0409;
/// `_nv056711rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_040A: u32 = 0x83de_040a;
/// `_nv056725rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x1f`).
pub const CMD_DBG_040B: u32 = 0x83de_040b;
/// `_nv056730rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x1f`).
pub const CMD_DBG_040C: u32 = 0x83de_040c;
/// `_nv056731rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_040D: u32 = 0x83de_040d;
/// `_nv056720rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_040E: u32 = 0x83de_040e;
/// `_nv056713rm` (3208 B): GV100 REA-verified [T1_UNICORN] (`st0=0x3a`).
pub const CMD_DBG_040F: u32 = 0x83de_040f;
/// `_nv056722rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0410: u32 = 0x83de_0410;
/// `_nv056714rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0411: u32 = 0x83de_0411;
/// `_nv056727rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0412: u32 = 0x83de_0412;
/// `_nv056729rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0413: u32 = 0x83de_0413;
/// `_nv056726rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0414: u32 = 0x83de_0414;
/// `_nv056728rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0415: u32 = 0x83de_0415;
/// `_nv056717rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0416: u32 = 0x83de_0416;
/// `_nv056724rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0418: u32 = 0x83de_0418;
/// `_nv056716rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_DBG_0419: u32 = 0x83de_0419;
/// `_nv053163rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_PROF_0101: u32 = 0x90cc_0101;
/// `_nv053160rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_PROF_0102: u32 = 0x90cc_0102;
/// `_nv053157rm` (12 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_PROF_0103: u32 = 0x90cc_0103;
/// `_nv053147rm` (7176 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0104: u32 = 0x90cc_0104;
/// `_nv053154rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x40`).
pub const CMD_PROF_0201: u32 = 0x90cc_0201;
/// `_nv053153rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x3f`).
pub const CMD_PROF_0202: u32 = 0x90cc_0202;
/// `_nv053150rm` (8456 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0203: u32 = 0x90cc_0203;
/// `_nv053156rm` (516 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0204: u32 = 0x90cc_0204;
/// `_nv053152rm` (516 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0205: u32 = 0x90cc_0205;
/// `_nv053148rm` (132 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0206: u32 = 0x90cc_0206;
/// `_nv053155rm` (136 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0207: u32 = 0x90cc_0207;
/// `_nv053151rm` (32 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0208: u32 = 0x90cc_0208;
/// `_nv053149rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0209: u32 = 0x90cc_0209;
/// `_nv053161rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0301: u32 = 0x90cc_0301;
/// `_nv053158rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_PROF_0302: u32 = 0x90cc_0302;
/// `_nv039887rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0102: u32 = 0xa06c_0102;
/// `_nv039889rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x31`).
pub const CMD_TSG_0104: u32 = 0xa06c_0104;
/// `_nv039888rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x31`).
pub const CMD_TSG_0106: u32 = 0xa06c_0106;
/// `_nv039898rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0107: u32 = 0xa06c_0107;
/// `_nv039896rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0109: u32 = 0xa06c_0109;
/// `_nv039892rm` (88 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_TSG_010A: u32 = 0xa06c_010a;
/// `_nv039894rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x31`).
pub const CMD_TSG_0110: u32 = 0xa06c_0110;
/// `_nv039897rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0111: u32 = 0xa06c_0111;
/// `_nv039891rm` (3 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0201: u32 = 0xa06c_0201;
/// `_nv039893rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_TSG_0202: u32 = 0xa06c_0202;
/// `_nv060546rm` (5440 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0101: u32 = 0xa081_0101;
/// `_nv060530rm` (19592 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0102: u32 = 0xa081_0102;
/// `_nv060544rm` (5432 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0103: u32 = 0xa081_0103;
/// `_nv060541rm` (524 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_VGPUCFG_0104: u32 = 0xa081_0104;
/// `_nv060534rm` (524 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_VGPUCFG_0105: u32 = 0xa081_0105;
/// `_nv060531rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0106: u32 = 0xa081_0106;
/// `_nv060549rm` (0 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0109: u32 = 0xa081_0109;
/// `_nv060548rm` (20 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0110: u32 = 0xa081_0110;
/// `_nv060542rm` (1160 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0111: u32 = 0xa081_0111;
/// `_nv060539rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x3f`).
pub const CMD_VGPUCFG_0112: u32 = 0xa081_0112;
/// `_nv060537rm` (32 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0113: u32 = 0xa081_0113;
/// `_nv060540rm` (256 B): GV100 REA-verified [T1_UNICORN] (`st0=0x3f`).
pub const CMD_VGPUCFG_0114: u32 = 0xa081_0114;
/// `_nv060535rm` (1 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0115: u32 = 0xa081_0115;
/// `_nv060536rm` (12 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0116: u32 = 0xa081_0116;
/// `_nv060527rm` (12 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0117: u32 = 0xa081_0117;
/// `_nv060526rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0118: u32 = 0xa081_0118;
/// `_nv060547rm` (4 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0119: u32 = 0xa081_0119;
/// `_nv060551rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x38`).
pub const CMD_VGPUCFG_011A: u32 = 0xa081_011a;
/// `_nv060550rm` (56 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_VGPUCFG_011B: u32 = 0xa081_011b;
/// `_nv060533rm` (208 B): GV100 REA-verified [T1_UNICORN] (`st0=0x56`).
pub const CMD_VGPUCFG_011C: u32 = 0xa081_011c;
/// `_nv060528rm` (1 B): GV100 REA-verified [T1_UNICORN] (`st0=0x0`).
pub const CMD_VGPUCFG_011D: u32 = 0xa081_011d;
/// `_nv060545rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_011E: u32 = 0xa081_011e;
/// `_nv060532rm` (8 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_011F: u32 = 0xa081_011f;
/// `_nv060553rm` (152 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0120: u32 = 0xa081_0120;
/// `_nv060552rm` (1168 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0121: u32 = 0xa081_0121;
/// `_nv060538rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUCFG_0122: u32 = 0xa081_0122;
/// `_nv060529rm` (56 B): GV100 REA-verified [T1_UNICORN] (`st0=0x57`).
pub const CMD_VGPUCFG_0124: u32 = 0xa081_0124;
/// `_nv035601rm` (1880 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0102: u32 = 0xa082_0102;
/// `_nv035617rm` (80 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0103: u32 = 0xa082_0103;
/// `_nv035618rm` (20 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0104: u32 = 0xa082_0104;
/// `_nv035600rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_010D: u32 = 0xa082_010d;
/// `_nv035616rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0110: u32 = 0xa082_0110;
/// `_nv035599rm` (1028 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0111: u32 = 0xa082_0111;
/// `_nv035612rm` (1 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0118: u32 = 0xa082_0118;
/// `_nv035610rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0119: u32 = 0xa082_0119;
/// `_nv035607rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_011A: u32 = 0xa082_011a;
/// `_nv035609rm` (68 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_011B: u32 = 0xa082_011b;
/// `_nv035606rm` (68 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_011C: u32 = 0xa082_011c;
/// `_nv035595rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_011F: u32 = 0xa082_011f;
/// `_nv035611rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0123: u32 = 0xa082_0123;
/// `_nv035608rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0124: u32 = 0xa082_0124;
/// `_nv035597rm` (16388 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0126: u32 = 0xa082_0126;
/// `_nv035594rm` (216 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0127: u32 = 0xa082_0127;
/// `_nv035603rm` (2052 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0129: u32 = 0xa082_0129;
/// `_nv035604rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012A: u32 = 0xa082_012a;
/// `_nv035615rm` (1 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012B: u32 = 0xa082_012b;
/// `_nv035598rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012C: u32 = 0xa082_012c;
/// `_nv035621rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012D: u32 = 0xa082_012d;
/// `_nv035596rm` (4728 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012E: u32 = 0xa082_012e;
/// `_nv035613rm` (4728 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_012F: u32 = 0xa082_012f;
/// `_nv035605rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0130: u32 = 0xa082_0130;
/// `_nv035619rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0131: u32 = 0xa082_0131;
/// `_nv035602rm` (24 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0132: u32 = 0xa082_0132;
/// `_nv035614rm` (8204 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0133: u32 = 0xa082_0133;
/// `_nv035620rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_VGPUHOST_0136: u32 = 0xa082_0136;
/// `_nv040192rm` (256 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0101: u32 = 0xa084_0101;
/// `_nv040193rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0102: u32 = 0xa084_0102;
/// `_nv040190rm` (776 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0103: u32 = 0xa084_0103;
/// `_nv040195rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0104: u32 = 0xa084_0104;
/// `_nv040184rm` (16 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0105: u32 = 0xa084_0105;
/// `_nv040194rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0106: u32 = 0xa084_0106;
/// `_nv040186rm` (12 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_0107: u32 = 0xa084_0107;
/// `_nv040188rm` (184 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_010A: u32 = 0xa084_010a;
/// `_nv040189rm` (0 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_010B: u32 = 0xa084_010b;
/// `_nv040187rm` (4 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_010C: u32 = 0xa084_010c;
/// `_nv040185rm` (1608 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_010D: u32 = 0xa084_010d;
/// `_nv040191rm` (8 B): GV100 REA-verified [T5_GV100_REA] (`st0=0x56`).
pub const CMD_HOSTVGPU_010E: u32 = 0xa084_010e;

/// `0x20810101` (`_nv017859rm`): `u32@0 == 0xdeadbeef` -> sets `0xffffffff; OK`, else `NvStatus(0xffff)`.
#[inline(never)]
fn subbin_0101(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xdead_beef {
        put_u32(params, 0, 0xffff_ffff);
        status::OK
    } else {
        NvStatus(0xffff)
    }
}

/// `0x20810109` (`_nv017853rm`): sets `params[168] = 0`, returns `NOT_SUPPORTED`.
#[inline(never)]
fn subbin_0109(params: &mut [u8]) -> NvStatus {
    if params.len() < 169 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[168] = 0;
    status::NOT_SUPPORTED
}

/// `0x208f0506` (`_nv022578rm`): `u32@16 == 1` -> `0xffff`, `u32@4 != 0` or `u32@0 >= 3` or `u32@24 > 2` -> `INVALID_ARGUMENT`, else `OK`.
#[inline(never)]
fn diag_0506(params: &mut [u8]) -> NvStatus {
    if params.len() < 28 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 16) == 1 {
        NvStatus(0xffff)
    } else if get_u32(params, 4) != 0 || get_u32(params, 0) >= 3 || get_u32(params, 24) > 2 {
        status::INVALID_ARGUMENT
    } else {
        status::OK
    }
}

/// `0x208f0701` (`_nv022576rm`): sets `params[8] = 0`, returns `NOT_SUPPORTED`.
#[inline(never)]
fn diag_0701(params: &mut [u8]) -> NvStatus {
    if params.len() < 9 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[8] = 0;
    status::NOT_SUPPORTED
}

/// `0x208f0703` (`_nv022574rm`): `params[0] == 0` -> `INVALID_STATE`, else `NvStatus(0x2c)`.
#[inline(never)]
fn diag_0703(params: &mut [u8]) -> NvStatus {
    if params.is_empty() {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 0 {
        status::INVALID_STATE
    } else {
        NvStatus(0x2c)
    }
}

/// `0x208f0704` (`_nv022575rm`): `u32@0 <= 1` -> `u32@4 = 0; OK`, else `NvStatus(0x2c)`.
#[inline(never)]
fn diag_0704(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) <= 1 {
        put_u32(params, 4, 0);
        status::OK
    } else {
        NvStatus(0x2c)
    }
}

/// `0x30f10101` (`_nv034538rm`): writes `u64@0 = 1`, returns `OK`.
#[inline(never)]
fn gsync_0101(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 1);
    put_u32(params, 4, 0);
    status::OK
}

/// `0x30f10106` (`_nv034523rm`): writes `0xffffffff` at `0, 12, 24, 36` and `0` at `48`, `OK`.
#[inline(never)]
fn gsync_0106(params: &mut [u8]) -> NvStatus {
    if params.len() < 52 {
        return status::INVALID_PARAM_STRUCT;
    }
    for off in [0usize, 12, 24, 36] {
        put_u32(params, off, 0xffff_ffff);
    }
    put_u32(params, 48, 0);
    status::OK
}

/// `0x83de0326` / `0x83de0327` (`_nv042289rm` / `_nv042308rm`): `u32@12 == 0` -> `OK`,
/// `u32@12 >= 0x97` -> `INVALID_ARGUMENT`, else `NvStatus(0x37)`.
#[inline(never)]
fn dbg_0326_7(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    let cnt = get_u32(params, 12);
    if cnt == 0 {
        status::OK
    } else if cnt >= 0x97 {
        status::INVALID_ARGUMENT
    } else {
        NvStatus(0x37)
    }
}

/// `0x83de0408` (`_nv056718rm`): `u32@4 == 0` -> `OK`, `u32@4 > 100` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn dbg_0408(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    let cnt = get_u32(params, 4);
    if cnt == 0 {
        status::OK
    } else if cnt > 100 {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// `0xa081011b` (`_nv060550rm`): writes `params[0] = 0`, `u16@2 = 0xffff`, returns `OK`.
#[inline(never)]
fn vgpucfg_011b(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    params[0] = 0;
    put_u16(params, 2, 0xffff);
    status::OK
}

/// `0xa0810117` (`_nv060527rm`): zeroes 12 B and writes `u32@4 = 1`, returns `OK`.
#[inline(never)]
fn vgpucfg_0117(params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0);
    put_u32(params, 4, 1);
    put_u32(params, 8, 0);
    status::OK
}

/// `0xa0810118` (`_nv060526rm`): writes `u32@0 = 1, u32@4 = 1`, returns `OK`.
#[inline(never)]
fn vgpucfg_0118(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 1);
    put_u32(params, 4, 1);
    status::OK
}

/// `0xa081011e` / `0xa081011f`: `u32@0 <= 1` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn vgpucfg_check_zero_ok_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) <= 1 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0xa0810106`: `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`, else `INVALID_STATE`.
#[inline(never)]
fn vgpucfg_0106_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::INVALID_STATE
    }
}

/// `0xa0810120` / `0xa0810124`: `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn vgpucfg_ff_inv_else_unsup(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// Dispatch a REA-verified RM control.
#[inline(never)]
pub fn dispatch(cmd: u32, params: &mut [u8]) -> Option<NvStatus> {
    let st = match cmd {
        CMD_SUBBIN_0101 => subbin_0101(params),
        CMD_SUBBIN_0102 => zero_and_return(params, 1, status::OK),
        CMD_SUBBIN_0103 => zero_and_return(params, 1, status::OK),
        CMD_SUBBIN_0107 => zero_and_return(params, 2, status::OK),
        CMD_SUBBIN_0109 => subbin_0109(params),
        CMD_SUBBIN_010E => zero_and_return(params, 4, status::OK),
        CMD_DIAG_0506 => diag_0506(params),
        CMD_DIAG_0701 => diag_0701(params),
        CMD_DIAG_0703 => diag_0703(params),
        CMD_DIAG_0704 => diag_0704(params),
        CMD_GSYNC_0101 => gsync_0101(params),
        CMD_GSYNC_0106 => gsync_0106(params),
        CMD_DBG_0326 => dbg_0326_7(params),
        CMD_DBG_0327 => dbg_0326_7(params),
        CMD_DBG_0408 => dbg_0408(params),
        CMD_VGPUCFG_0106 => vgpucfg_0106_ms(params),
        CMD_VGPUCFG_0111 | CMD_VGPUCFG_0122 => zero_and_return(params, 4, status::OK),
        CMD_VGPUCFG_0112 => zero_and_return(params, 1, status::OK),
        CMD_VGPUCFG_0117 => vgpucfg_0117(params),
        CMD_VGPUCFG_0118 => vgpucfg_0118(params),
        CMD_VGPUCFG_011B => vgpucfg_011b(params),
        CMD_VGPUCFG_011D => zero_and_return(params, 1, status::OK),
        CMD_VGPUCFG_011E | CMD_VGPUCFG_011F => vgpucfg_check_zero_ok_inv(params),
        CMD_VGPUCFG_0120 | CMD_VGPUCFG_0124 => vgpucfg_ff_inv_else_unsup(params),
        CMD_DIAG_0702 => NvStatus(0x2c),
        CMD_VGPUCFG_011A => NvStatus(0x38),
        CMD_GSYNC_0150 | CMD_GSYNC_0151 | CMD_DBG_040B | CMD_DBG_040C => status::INVALID_ARGUMENT,
        CMD_GSYNC_0102 | CMD_GSYNC_0103 | CMD_GSYNC_0104 | CMD_GSYNC_0105 | CMD_GSYNC_0110
        | CMD_GSYNC_0111 | CMD_GSYNC_0112 | CMD_GSYNC_0113 | CMD_GSYNC_0114 | CMD_GSYNC_0120
        | CMD_GSYNC_0121 | CMD_GSYNC_0130 | CMD_GSYNC_0140 | CMD_GSYNC_0141 | CMD_GSYNC_0153
        | CMD_GSYNC_0160 | CMD_GSYNC_0172 | CMD_GSYNC_0173 | CMD_GSYNC_0180 | CMD_GSYNC_0181
        | CMD_GSYNC_0185 | CMD_GSYNC_0186 | CMD_GSYNC_0187 | CMD_GSYNC_0188 => {
            status::INVALID_DEVICE
        }
        CMD_TSG_0104 | CMD_TSG_0106 | CMD_TSG_0110 => status::INVALID_OBJECT,
        CMD_DBG_040F => status::INVALID_PARAM_STRUCT,
        CMD_PROF_0202 | CMD_VGPUCFG_0114 => status::INVALID_REQUEST,
        CMD_GRCTX_0104 | CMD_PROF_0101 | CMD_PROF_0102 | CMD_PROF_0103 | CMD_PROF_0201 => {
            status::INVALID_STATE
        }
        CMD_GRCTX_0101 | CMD_GRCTX_0102 | CMD_GRCTX_0103 | CMD_GRCTX_0105 | CMD_GRCTX_0106
        | CMD_GRCTX_0107 | CMD_GRCTX_0108 | CMD_GRCTX_010B | CMD_GRCTX_010C | CMD_SUBBIN_0105
        | CMD_SUBBIN_0106 | CMD_SUBBIN_010A | CMD_SUBBIN_010B | CMD_SUBBIN_010C
        | CMD_SUBBIN_0110 | CMD_SUBBIN_0111 | CMD_SUBBIN_0112 | CMD_SUBBIN_0113
        | CMD_SUBBIN_0114 | CMD_DIAG_0401 | CMD_DIAG_0403 | CMD_DIAG_050E | CMD_DIAG_0510
        | CMD_DIAG_0511 | CMD_DIAG_0515 | CMD_DIAG_1101 | CMD_DIAG_1102 | CMD_DIAG_1105
        | CMD_DIAG_1206 | CMD_DIAG_1700 | CMD_DIAG_1702 | CMD_DIAG_1901 | CMD_DIAG_1902
        | CMD_DIAG_1903 | CMD_GSYNC_0170 | CMD_DISP50_0101 | CMD_DISP50_0102 | CMD_DISP50_0105
        | CMD_DISP50_0109 | CMD_DISP50_010B | CMD_DISP50_010C | CMD_DISP50_010D
        | CMD_DISP50_010E | CMD_DISP50_0120 | CMD_DISP50_020F | CMD_DISP50_0404
        | CMD_DISP50_0458 | CMD_DISP50_0620 | CMD_DBG_0301 | CMD_DBG_0302 | CMD_DBG_0307
        | CMD_DBG_0308 | CMD_DBG_030B | CMD_DBG_030F | CMD_DBG_0310 | CMD_DBG_0313
        | CMD_DBG_0314 | CMD_DBG_0315 | CMD_DBG_0316 | CMD_DBG_0317 | CMD_DBG_0318
        | CMD_DBG_031A | CMD_DBG_031B | CMD_DBG_031C | CMD_DBG_031D | CMD_DBG_031F
        | CMD_DBG_0320 | CMD_DBG_0321 | CMD_DBG_0322 | CMD_DBG_0323 | CMD_DBG_0324
        | CMD_DBG_0325 | CMD_DBG_0328 | CMD_DBG_032A | CMD_DBG_032B | CMD_DBG_0401
        | CMD_DBG_0402 | CMD_DBG_0403 | CMD_DBG_0404 | CMD_DBG_0405 | CMD_DBG_0407
        | CMD_DBG_0409 | CMD_DBG_040A | CMD_DBG_040D | CMD_DBG_040E | CMD_DBG_0410
        | CMD_DBG_0411 | CMD_DBG_0412 | CMD_DBG_0413 | CMD_DBG_0414 | CMD_DBG_0415
        | CMD_DBG_0416 | CMD_DBG_0418 | CMD_DBG_0419 | CMD_PROF_0104 | CMD_PROF_0203
        | CMD_PROF_0204 | CMD_PROF_0205 | CMD_PROF_0206 | CMD_PROF_0207 | CMD_PROF_0208
        | CMD_PROF_0209 | CMD_PROF_0301 | CMD_PROF_0302 | CMD_TSG_0102 | CMD_TSG_0107
        | CMD_TSG_0109 | CMD_TSG_0111 | CMD_TSG_0201 | CMD_TSG_0202 | CMD_VGPUCFG_0102
        | CMD_VGPUCFG_0103 | CMD_VGPUCFG_0104 | CMD_VGPUCFG_0105 | CMD_VGPUCFG_0113
        | CMD_VGPUCFG_0115 | CMD_VGPUCFG_011C | CMD_VGPUCFG_0121 | CMD_VGPUHOST_0102
        | CMD_VGPUHOST_0103 | CMD_VGPUHOST_0104 | CMD_VGPUHOST_010D | CMD_VGPUHOST_0110
        | CMD_VGPUHOST_0111 | CMD_VGPUHOST_0118 | CMD_VGPUHOST_0119 | CMD_VGPUHOST_011A
        | CMD_VGPUHOST_011B | CMD_VGPUHOST_011C | CMD_VGPUHOST_011F | CMD_VGPUHOST_0123
        | CMD_VGPUHOST_0124 | CMD_VGPUHOST_0126 | CMD_VGPUHOST_0127 | CMD_VGPUHOST_0129
        | CMD_VGPUHOST_012A | CMD_VGPUHOST_012B | CMD_VGPUHOST_012C | CMD_VGPUHOST_012D
        | CMD_VGPUHOST_012E | CMD_VGPUHOST_012F | CMD_VGPUHOST_0130 | CMD_VGPUHOST_0131
        | CMD_VGPUHOST_0132 | CMD_VGPUHOST_0133 | CMD_VGPUHOST_0136 | CMD_HOSTVGPU_0101
        | CMD_HOSTVGPU_0102 | CMD_HOSTVGPU_0103 | CMD_HOSTVGPU_0104 | CMD_HOSTVGPU_0105
        | CMD_HOSTVGPU_0106 | CMD_HOSTVGPU_0107 | CMD_HOSTVGPU_010A | CMD_HOSTVGPU_010B
        | CMD_HOSTVGPU_010C | CMD_HOSTVGPU_010D | CMD_HOSTVGPU_010E => status::NOT_SUPPORTED,
        CMD_VGPUCFG_0101 | CMD_VGPUCFG_0109 | CMD_VGPUCFG_0110 | CMD_VGPUCFG_0116
        | CMD_VGPUCFG_0119 => status::OBJECT_NOT_FOUND,
        CMD_SUBBIN_010D | CMD_SUBBIN_010F | CMD_TSG_010A => status::OK,
        _ => return None,
    };
    Some(st)
}
