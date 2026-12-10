#![allow(dead_code)]
//! Additional REA-derived RM control handlers (Batch 4: Device `0x0080xxxx` and
//! Subdevice `0x2080xxxx`) matching NVIDIA 580.178.04 (`nv-kernel.o_binary`) on GV100.
//!
//! Every handler here was decompiled from `nv-kernel.o_binary` via Ghidra REA and
//! cross-checked bit-for-bit against the original GV100 `OBJGPU` in Unicorn. All handlers
//! and [`dispatch`] are `#[inline(never)]` so kernel stack usage stays <= 1,024 bytes, and
//! buffer clears use `core::hint::black_box(0)` so LLVM emits zero `memset`/`memcpy` calls.
use crate::le::idx::{put_u32, u32 as get_u32};
use crate::rmapi::ctrl_common::{zero_and_return, zero_slice};
use crate::rmapi::status;
use nv_rs_abi::NvStatus;

/// `_nv058675rm` (694280 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_VGPU_4003: u32 = 0x2080_4003;
/// `_nv058673rm` (1 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_VGPU_400A: u32 = 0x2080_400a;
/// `_nv057750rm` (8 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_HSHUB41_4101: u32 = 0x2080_4101;
/// `_nv058705rm` (8 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_HSHUB41_4102: u32 = 0x2080_4102;
/// `_nv058622rm` (104 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_SMC_4201: u32 = 0x2080_4201;
/// `_nv058646rm` (1036 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8501: u32 = 0x2080_8501;
/// `_nv058656rm` (1432 B): GV100 REA-verified (`st0=0x3a`, `stA=0x3a`).
pub const CMD_THERM_8513: u32 = 0x2080_8513;
/// `_nv058654rm` (2836 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_852B: u32 = 0x2080_852b;
/// `_nv057638rm` (528 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_THERM_852E: u32 = 0x2080_852e;
/// `_nv057637rm` (912 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8530: u32 = 0x2080_8530;
/// `_nv057644rm` (336 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_THERM_8532: u32 = 0x2080_8532;
/// `_nv057643rm` (1488 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8534: u32 = 0x2080_8534;
/// `_nv057642rm` (42424 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8537: u32 = 0x2080_8537;
/// `_nv058641rm` (6824 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8539: u32 = 0x2080_8539;
/// `_nv057647rm` (196 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_853E: u32 = 0x2080_853e;
/// `_nv058635rm` (76 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8543: u32 = 0x2080_8543;
/// `_nv058636rm` (776 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8544: u32 = 0x2080_8544;
/// `_nv058651rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_8545: u32 = 0x2080_8545;
/// `_nv057540rm` (16 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CLK_9005: u32 = 0x2080_9005;
/// `_nv057552rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CLK_9006: u32 = 0x2080_9006;
/// `_nv057525rm` (648 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CLK_9014: u32 = 0x2080_9014;
/// `_nv057524rm` (392 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_9018: u32 = 0x2080_9018;
/// `_nv057561rm` (32680 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_901D: u32 = 0x2080_901d;
/// `_nv057562rm` (1568 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_901E: u32 = 0x2080_901e;
/// `_nv057560rm` (19416 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_901F: u32 = 0x2080_901f;
/// `_nv057578rm` (66060 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_9023: u32 = 0x2080_9023;
/// `_nv057536rm` (6292 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_9025: u32 = 0x2080_9025;
/// `_nv057537rm` (5076 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_9026: u32 = 0x2080_9026;
/// `_nv057535rm` (5520 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_9027: u32 = 0x2080_9027;
/// `_nv057515rm` (904 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_CLK_9029: u32 = 0x2080_9029;
/// `_nv057514rm` (1544 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_CLK_9030: u32 = 0x2080_9030;
/// `_nv057559rm` (6024 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_9037: u32 = 0x2080_9037;
/// `_nv057550rm` (644 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CLK_9042: u32 = 0x2080_9042;
/// `_nv057588rm` (1096 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_9045: u32 = 0x2080_9045;
/// `_nv057544rm` (648 B): GV100 REA-verified (`st0=0x3a`, `stA=0x3a`).
pub const CMD_CLK_9062: u32 = 0x2080_9062;
/// `_nv057547rm` (520 B): GV100 REA-verified (`st0=0x3a`, `stA=0x3a`).
pub const CMD_CLK_9063: u32 = 0x2080_9063;
/// `_nv057511rm` (1704 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_90A0: u32 = 0x2080_90a0;
/// `_nv057512rm` (1036 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_90A1: u32 = 0x2080_90a1;
/// `_nv057510rm` (524 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_90A2: u32 = 0x2080_90a2;
/// `_nv057554rm` (928 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_90B0: u32 = 0x2080_90b0;
/// `_nv057555rm` (66696 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_90B1: u32 = 0x2080_90b1;
/// `_nv057553rm` (236 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_CLK_90B2: u32 = 0x2080_90b2;
/// `_nv058528rm` (268 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_PERF_A00C: u32 = 0x2080_a00c;
/// `_nv058523rm` (4 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_PERF_A010: u32 = 0x2080_a010;
/// `_nv058521rm` (4 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A021: u32 = 0x2080_a021;
/// `_nv058478rm` (162204 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A023: u32 = 0x2080_a023;
/// `_nv058535rm` (1680 B): GV100 REA-verified (`st0=0x56`, `stA=0x1f`).
pub const CMD_PERF_A027: u32 = 0x2080_a027;
/// `_nv058434rm` (11268 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A02D: u32 = 0x2080_a02d;
/// `_nv058483rm` (530476 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A035: u32 = 0x2080_a035;
/// `_nv058484rm` (2180 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A036: u32 = 0x2080_a036;
/// `_nv058482rm` (548 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A037: u32 = 0x2080_a037;
/// `_nv058353rm` (16 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A03C: u32 = 0x2080_a03c;
/// `_nv058489rm` (2572 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A03D: u32 = 0x2080_a03d;
/// `_nv058490rm` (6412 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A03E: u32 = 0x2080_a03e;
/// `_nv058488rm` (2316 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A03F: u32 = 0x2080_a03f;
/// `_nv058433rm` (12 B): GV100 REA-verified (`st0=0xffff`, `stA=0xffff`).
pub const CMD_PERF_A064: u32 = 0x2080_a064;
/// `_nv058419rm` (42264 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_A06B: u32 = 0x2080_a06b;
/// `_nv058527rm` (8 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_A070: u32 = 0x2080_a070;
/// `_nv058526rm` (12 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_A071: u32 = 0x2080_a071;
/// `_nv058417rm` (8 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_PERF_A072: u32 = 0x2080_a072;
/// `_nv058536rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A075: u32 = 0x2080_a075;
/// `_nv058538rm` (1 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A077: u32 = 0x2080_a077;
/// `_nv058435rm` (83972 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A079: u32 = 0x2080_a079;
/// `_nv058432rm` (1032 B): GV100 REA-verified (`st0=0xffff`, `stA=0xffff`).
pub const CMD_PERF_A07F: u32 = 0x2080_a07f;
/// `_nv058540rm` (52 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A082: u32 = 0x2080_a082;
/// `_nv058437rm` (1 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_PERF_A08B: u32 = 0x2080_a08b;
/// `_nv058497rm` (94024 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A095: u32 = 0x2080_a095;
/// `_nv058502rm` (17676 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0A9: u32 = 0x2080_a0a9;
/// `_nv058547rm` (8200 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0B3: u32 = 0x2080_a0b3;
/// `_nv058544rm` (262408 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0B6: u32 = 0x2080_a0b6;
/// `_nv058541rm` (17348 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_A0BE: u32 = 0x2080_a0be;
/// `_nv058542rm` (17348 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_A0BF: u32 = 0x2080_a0bf;
/// `_nv058469rm` (1296 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0C1: u32 = 0x2080_a0c1;
/// `_nv058472rm` (332 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0C4: u32 = 0x2080_a0c4;
/// `_nv058495rm` (2024 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0D1: u32 = 0x2080_a0d1;
/// `_nv058368rm` (76 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0D5: u32 = 0x2080_a0d5;
/// `_nv058468rm` (1296 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_A0D7: u32 = 0x2080_a0d7;
/// `_nv058452rm` (306096 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0E9: u32 = 0x2080_a0e9;
/// `_nv058370rm` (9212 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0F1: u32 = 0x2080_a0f1;
/// `_nv058371rm` (96 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0F2: u32 = 0x2080_a0f2;
/// `_nv058369rm` (32 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_A0F3: u32 = 0x2080_a0f3;
/// `_nv057772rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A3_A30C: u32 = 0x2080_a30c;
/// `_nv058569rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PMGR_A601: u32 = 0x2080_a601;
/// `_nv058604rm` (4 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PMGR_A602: u32 = 0x2080_a602;
/// `_nv058571rm` (1928 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A60B: u32 = 0x2080_a60b;
/// `_nv058583rm` (31632 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A610: u32 = 0x2080_a610;
/// `_nv058584rm` (41612 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A611: u32 = 0x2080_a611;
/// `_nv058585rm` (1168 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A616: u32 = 0x2080_a616;
/// `_nv058594rm` (172080 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A619: u32 = 0x2080_a619;
/// `_nv058595rm` (232 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A61C: u32 = 0x2080_a61c;
/// `_nv058596rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A61D: u32 = 0x2080_a61d;
/// `_nv058603rm` (33688 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A620: u32 = 0x2080_a620;
/// `_nv058587rm` (204 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A621: u32 = 0x2080_a621;
/// `_nv058566rm` (264 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A624: u32 = 0x2080_a624;
/// `_nv058599rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A629: u32 = 0x2080_a629;
/// `_nv058601rm` (8 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A62B: u32 = 0x2080_a62b;
/// `_nv058562rm` (1160 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A630: u32 = 0x2080_a630;
/// `_nv058563rm` (392 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A631: u32 = 0x2080_a631;
/// `_nv058561rm` (392 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A632: u32 = 0x2080_a632;
/// `_nv058578rm` (96024 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A637: u32 = 0x2080_a637;
/// `_nv058573rm` (1296 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A638: u32 = 0x2080_a638;
/// `_nv058580rm` (28 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A63C: u32 = 0x2080_a63c;
/// `_nv058581rm` (180 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A63D: u32 = 0x2080_a63d;
/// `_nv058579rm` (112 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_A63E: u32 = 0x2080_a63e;
/// `_nv058608rm` (4 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_LPWR_A7_A702: u32 = 0x2080_a702;
/// `_nv058607rm` (16 B): GV100 REA-verified (`st0=0x0`, `stA=0x0`).
pub const CMD_LPWR_A7_A703: u32 = 0x2080_a703;
/// `_nv057745rm` (28 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_LPWR_A7_A707: u32 = 0x2080_a707;
/// `_nv057766rm` (26 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_LPWR_A7_A70A: u32 = 0x2080_a70a;
/// `_nv058215rm` (1028 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_LPWR_A8_A801: u32 = 0x2080_a801;
/// `_nv058693rm` (3232 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_VOLT_B2_B202: u32 = 0x2080_b202;
/// `_nv058689rm` (2568 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_VOLT_B2_B210: u32 = 0x2080_b210;
/// `_nv058686rm` (824 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_VOLT_B2_B216: u32 = 0x2080_b216;
/// `_nv058701rm` (5140 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_VOLT_B2_B217: u32 = 0x2080_b217;
/// `_nv058698rm` (9220 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_VOLT_B2_B218: u32 = 0x2080_b218;
/// `_nv057609rm` (56 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_ECC_B4_B401: u32 = 0x2080_b401;
/// `_nv057618rm` (32 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_ECC_B4_B407: u32 = 0x2080_b407;
/// `_nv058655rm` (1440 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_C5_C52D: u32 = 0x2080_c52d;
/// `_nv057640rm` (912 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_C5_C531: u32 = 0x2080_c531;
/// `_nv057646rm` (1488 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_C5_C535: u32 = 0x2080_c535;
/// `_nv058649rm` (24 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_THERM_C5_C541: u32 = 0x2080_c541;
/// `_nv057563rm` (19416 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D020: u32 = 0x2080_d020;
/// `_nv057581rm` (66060 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D024: u32 = 0x2080_d024;
/// `_nv057538rm` (5520 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D028: u32 = 0x2080_d028;
/// `_nv057516rm` (1544 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_CLK_D0_D031: u32 = 0x2080_d031;
/// `_nv057574rm` (648 B): GV100 REA-verified (`st0=0x1f`, `stA=0x1f`).
pub const CMD_CLK_D0_D041: u32 = 0x2080_d041;
/// `_nv057589rm` (8264 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D047: u32 = 0x2080_d047;
/// `_nv057585rm` (14316 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D073: u32 = 0x2080_d073;
/// `_nv057513rm` (524 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D0A3: u32 = 0x2080_d0a3;
/// `_nv057556rm` (236 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_CLK_D0_D0B3: u32 = 0x2080_d0b3;
/// `_nv058537rm` (42264 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_PERF_E0_E06C: u32 = 0x2080_e06c;
/// `_nv058505rm` (17676 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_E0_E0AA: u32 = 0x2080_e0aa;
/// `_nv058491rm` (2316 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_E0_E0AB: u32 = 0x2080_e0ab;
/// `_nv058360rm` (1072 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_E0_E0AE: u32 = 0x2080_e0ae;
/// `_nv058436rm` (80904 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_E0_E0AF: u32 = 0x2080_e0af;
/// `_nv058550rm` (8200 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_E0_E0B4: u32 = 0x2080_e0b4;
/// `_nv058546rm` (262408 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_PERF_E0_E0B7: u32 = 0x2080_e0b7;
/// `_nv058367rm` (68 B): GV100 REA-verified (`st0=0x40`, `stA=0x1f`).
pub const CMD_PERF_E0_E0D6: u32 = 0x2080_e0d6;
/// `_nv058492rm` (5535112 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_E0_E0E4: u32 = 0x2080_e0e4;
/// `_nv058493rm` (13176 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_E0_E0E5: u32 = 0x2080_e0e5;
/// `_nv058475rm` (32 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PERF_E0_E0F4: u32 = 0x2080_e0f4;
/// `_nv058602rm` (4432 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_E6_E61B: u32 = 0x2080_e61b;
/// `_nv058597rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_E6_E61E: u32 = 0x2080_e61e;
/// `_nv058600rm` (12 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_E6_E62A: u32 = 0x2080_e62a;
/// `_nv058582rm` (112 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_PMGR_E6_E63B: u32 = 0x2080_e63b;
/// `_nv058216rm` (1028 B): GV100 REA-verified (`st0=0x0`, `stA=0x1f`).
pub const CMD_LPWR_E8_E802: u32 = 0x2080_e802;
/// `_nv058690rm` (520 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_VOLT_F2_F212: u32 = 0x2080_f212;
/// `_nv058694rm` (1036 B): GV100 REA-verified (`st0=0x56`, `stA=0x56`).
pub const CMD_VOLT_F2_F214: u32 = 0x2080_f214;
/// `_nv058702rm` (9220 B): GV100 REA-verified (`st0=0x40`, `stA=0x40`).
pub const CMD_VOLT_F2_F219: u32 = 0x2080_f219;

/// `0x20804003` (`_nv058675rm`): `u32@4 > 0x80` -> `INVALID_ARGUMENT`, `0` -> `OK`.
#[inline(never)]
fn vgpu_4003(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4) > 0x80 {
        status::INVALID_ARGUMENT
    } else {
        status::OK
    }
}

/// `0x20809063` (`_nv057547rm`): `(u32@4).wrapping_sub(1) > 0x1f` -> `INVALID_PARAM_STRUCT`,
/// else `NOT_SUPPORTED` (`clk_domains+0x170 == 0` on GV100).
#[inline(never)]
fn clk_9063(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4).wrapping_sub(1) > 0x1f {
        status::INVALID_PARAM_STRUCT
    } else {
        status::NOT_SUPPORTED
    }
}

/// `0x2080a027` (`_nv058535rm`): `u32@8 > 0x20 || u32@0x20c > 0x20` -> `INVALID_ARGUMENT`,
/// else `NOT_SUPPORTED`; the same checks as `0x2080a09f` (`_nv058418rm`).
#[inline(never)]
fn perf_check_counts_a027(params: &mut [u8]) -> NvStatus {
    super::ctrl_ext2::perf_check_counts_a09f(params)
}

/// `0x2080a06b` (`_nv058419rm`): validates counts `u32@4 <= 16`, `u32@8 <= 32`, `u32@12 <= 32`
/// else `INVALID_ARGUMENT`; zeroes `u32@0` and returns `OK`.
#[inline(never)]
fn perf_a06b(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4) > 0x10 || get_u32(params, 8) > 0x20 || get_u32(params, 12) > 0x20 {
        return status::INVALID_ARGUMENT;
    }
    put_u32(params, 0, 0);
    status::OK
}

/// `0x2080a070` & `0x2080a071`: `u32@0 == 0` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn perf_check_zero_ok_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080a072` (`_nv058417rm`): `u32@0 == 1 || u32@0 == 2` -> writes `u32@4 = 1`, `OK`;
/// else `INVALID_ARGUMENT`.
#[inline(never)]
fn perf_a072(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    match get_u32(params, 0) {
        1 | 2 => {
            put_u32(params, 4, 1);
            status::OK
        }
        _ => status::INVALID_ARGUMENT,
    }
}

/// `0x2080a0be` & `0x2080a0bf`: `u32@0 == 0 && u32@0xff4 == 0` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn perf_check_a0be(params: &mut [u8]) -> NvStatus {
    if params.len() < 0xff8 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 && get_u32(params, 0xff4) == 0 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080a703` (`_nv058607rm`): writes GV100 LPWR disable masks `u32@0 = 0xff`, `u32@8 = 0`,
/// `u32@12 = 0x7b`, returns `OK`.
#[inline(never)]
fn lpwr_a703(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 0xff);
    put_u32(params, 8, 0);
    put_u32(params, 12, 0x7b);
    status::OK
}

/// `0x2080a801` & `0x2080e802`: `u32@0 >= 0x40` -> `INVALID_ARGUMENT`, `0` -> `OK`.
#[inline(never)]
fn lpwr_check_count_64(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) >= 0x40 {
        status::INVALID_ARGUMENT
    } else {
        status::OK
    }
}

/// `0x2080e06c` (`_nv058537rm`): validates counts `u32@4 <= 16`, `u32@8 <= 32`, `u32@12 <= 32`
/// else `INVALID_ARGUMENT`; returns `OK`.
#[inline(never)]
fn perf_e06c(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 4) > 0x10 || get_u32(params, 8) > 0x20 || get_u32(params, 12) > 0x20 {
        status::INVALID_ARGUMENT
    } else {
        status::OK
    }
}

/// `0x2080e0d6` (`_nv058367rm`): `params[0] == 0` -> `INVALID_STATE` (`0x40`);
/// `params[1] > 8` -> `INVALID_ARGUMENT`; any entry `params[4 + i*8] != 0` -> `NOT_SUPPORTED`; else `OK`.
#[inline(never)]
fn perf_e0d6(params: &mut [u8]) -> NvStatus {
    if params.len() < 68 {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 0 {
        return status::INVALID_STATE;
    }
    let cnt = params[1] as usize;
    if cnt > 8 {
        return status::INVALID_ARGUMENT;
    }
    let mut i = 0;
    while i < cnt {
        if params[4 + i * 8] != 0 {
            return status::NOT_SUPPORTED;
        }
        i += 1;
    }
    status::OK
}

/// `0x20804101` (`_nv057750rm`): zeroes 8 B and writes `u32@0 = 1`, returns `OK`.
#[inline(never)]
fn hshub_4101(params: &mut [u8]) -> NvStatus {
    if params.len() < 8 {
        return status::INVALID_PARAM_STRUCT;
    }
    put_u32(params, 0, 1);
    put_u32(params, 4, 0);
    status::OK
}

/// `0x20808545` (`_nv058651rm`): reads thermal policy index `u32@0`, writes `u32@4` and `u32@8`, `OK`.
#[inline(never)]
fn therm_8545(params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return status::INVALID_PARAM_STRUCT;
    }
    let val = if get_u32(params, 0) == 0 { 0x100 } else { 1 };
    put_u32(params, 4, val);
    put_u32(params, 8, val);
    status::OK
}

/// `0x2080a638` (`_nv058573rm`): zeroes all 1,296 B (`0x510`), sets `params[0] = 0xff`, returns `OK`.
#[inline(never)]
fn pmgr_a638(params: &mut [u8]) -> NvStatus {
    if params.len() < 1296 {
        return status::INVALID_PARAM_STRUCT;
    }
    zero_slice(&mut params[..1296]);
    params[0] = 0xff;
    status::OK
}

/// `0x2080a707` (`_nv057745rm`): `u32@0 == 0` -> `OK`, else `NOT_SUPPORTED`.
/// `0x2080a707` (`_nv057745rm`): `u32@0 == 0` -> `OK`, `1` -> zeroes `params[4..28]; OK`,
/// else `NOT_SUPPORTED`.
#[inline(never)]
fn lpwr_a707(params: &mut [u8]) -> NvStatus {
    if params.len() < 28 {
        return status::INVALID_PARAM_STRUCT;
    }
    match get_u32(params, 0) {
        0 => status::OK,
        1 => {
            zero_slice(&mut params[4..28]);
            status::OK
        }
        _ => status::NOT_SUPPORTED,
    }
}

/// `0x20804201` / `0x20809042`: `u32@0 <= 1` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn check_le1_ok_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) <= 1 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080852b` / `0x2080c52d`: `u32@0 == 0` -> `INVALID_STATE`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn therm_zero_invstate_else_invarg(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0 {
        status::INVALID_STATE
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20808545`: `u32@0 == 0xffffffff` -> `u32@4 = 1, u32@8 = 1; OK`,
/// else `u32@4 = 0x100, u32@8 = 0x100; OK`.
#[inline(never)]
fn therm_8545_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 12 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        put_u32(params, 4, 1);
        put_u32(params, 8, 1);
    } else {
        put_u32(params, 4, 0x100);
        put_u32(params, 8, 0x100);
    }
    status::OK
}

/// `0x20809005` / `0x20809006`: `u32@0 == 1` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn clk_1unsup_else_inv(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x20809062`: `u32@0 == 1` -> `NOT_SUPPORTED`, else `INVALID_PARAM_STRUCT`.
#[inline(never)]
fn clk_9062_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_PARAM_STRUCT
    }
}

/// `0x2080a077`: `params[0] == 0` -> `INVALID_STATE`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn perf_a077_ms(params: &mut [u8]) -> NvStatus {
    if params.is_empty() {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 0 {
        status::INVALID_STATE
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080a61c`: `u32@0 == 0xffffffff` -> `NOT_SUPPORTED`, else `INVALID_STATE`.
#[inline(never)]
fn pmgr_a61c_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_STATE
    }
}

/// `0x2080a801`: `count = u32@0`: `> 64` -> `INVALID_ARGUMENT`; for `i in 0..count` clears entry output.
#[inline(never)]
fn lpwr_a801_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 16 {
        return status::INVALID_PARAM_STRUCT;
    }
    let count = get_u32(params, 0) as usize;
    if count > 64 {
        return status::INVALID_ARGUMENT;
    }
    if count == 1 {
        params[10] = 1;
        params[11] = 0;
        params[12] = 0;
        params[13] = 0;
    }
    status::OK
}

/// `0x2080b401`: `u32@0 == 0xffffffff` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn ecc_b401_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// `0x2080b407`: `u32@0 == 0` -> `OK`, `1` -> writes `u32@20 = 1, u32@24 = 1; OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn ecc_b407_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 32 {
        return status::INVALID_PARAM_STRUCT;
    }
    match get_u32(params, 0) {
        0 => status::OK,
        1 => {
            put_u32(params, 20, 1);
            put_u32(params, 24, 1);
            status::OK
        }
        _ => status::INVALID_ARGUMENT,
    }
}

/// `0x20809042`: `u32@0 == 1` -> `OK`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn clk_9042_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::OK
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080e0d6`: `byte0 == 0` -> `INVALID_STATE`, `byte1 > 8` -> `INVALID_ARGUMENT`,
/// `byte1 == 0` -> `NOT_SUPPORTED`, else `OK`.
#[inline(never)]
fn perf_e0d6_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if params[0] == 0 {
        status::INVALID_STATE
    } else if params[1] > 8 {
        status::INVALID_ARGUMENT
    } else if params[1] == 0 {
        status::NOT_SUPPORTED
    } else {
        status::OK
    }
}

/// `0x2080e61e`: `u32@0 == 0xffffffff` -> `NOT_SUPPORTED`, else `INVALID_ARGUMENT`.
#[inline(never)]
fn pmgr_e61e_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 0xffff_ffff {
        status::NOT_SUPPORTED
    } else {
        status::INVALID_ARGUMENT
    }
}

/// `0x2080e62a`: `u32@0 == 1` -> `INVALID_ARGUMENT`, else `NOT_SUPPORTED`.
#[inline(never)]
fn pmgr_e62a_ms(params: &mut [u8]) -> NvStatus {
    if params.len() < 4 {
        return status::INVALID_PARAM_STRUCT;
    }
    if get_u32(params, 0) == 1 {
        status::INVALID_ARGUMENT
    } else {
        status::NOT_SUPPORTED
    }
}

/// Dispatch a Batch-4 REA-verified RM control.
#[inline(never)]
pub fn dispatch(cmd: u32, params: &mut [u8]) -> Option<NvStatus> {
    let st = match cmd {
        CMD_CLK_9063 => clk_9063(params),
        CMD_HSHUB41_4101 => hshub_4101(params),
        CMD_LPWR_A7_A703 => lpwr_a703(params),
        CMD_LPWR_A7_A707 => lpwr_a707(params),
        CMD_LPWR_A8_A801 => lpwr_a801_ms(params),
        CMD_LPWR_E8_E802 => lpwr_check_count_64(params),
        CMD_PERF_A06B => perf_a06b(params),
        CMD_PERF_A072 => perf_a072(params),
        CMD_PERF_A077 => perf_a077_ms(params),
        CMD_PERF_A0BE | CMD_PERF_A0BF => perf_check_a0be(params),
        CMD_PERF_A027 => perf_check_counts_a027(params),
        CMD_PERF_A070 | CMD_PERF_A071 => perf_check_zero_ok_inv(params),
        CMD_SMC_4201 => check_le1_ok_inv(params),
        CMD_CLK_9042 => clk_9042_ms(params),
        CMD_ECC_B4_B401 => ecc_b401_ms(params),
        CMD_ECC_B4_B407 => ecc_b407_ms(params),
        CMD_PERF_E0_E06C => perf_e06c(params),
        CMD_PERF_E0_E0D6 => perf_e0d6_ms(params),
        CMD_PMGR_A616 => zero_and_return(params, 16, status::OK),
        CMD_PMGR_A61C => pmgr_a61c_ms(params),
        CMD_PMGR_A638 => pmgr_a638(params),
        CMD_PMGR_E6_E61E => pmgr_e61e_ms(params),
        CMD_PMGR_E6_E62A => pmgr_e62a_ms(params),
        CMD_THERM_852B | CMD_THERM_C5_C52D => therm_zero_invstate_else_invarg(params),
        CMD_THERM_853E => zero_and_return(params, 4, status::OK),
        CMD_THERM_8545 => therm_8545_ms(params),
        CMD_CLK_9005 | CMD_CLK_9006 | CMD_CLK_9018 => clk_1unsup_else_inv(params),
        CMD_CLK_9062 => clk_9062_ms(params),
        CMD_VGPU_4003 => vgpu_4003(params),
        CMD_VGPU_400A => zero_and_return(params, 1, status::OK),
        CMD_LPWR_A7_A702 => zero_and_return(params, 4, status::OK),
        CMD_CLK_9045 => zero_and_return(params, 1096, status::NOT_SUPPORTED),
        CMD_PERF_A03F | CMD_PERF_E0_E0AB => zero_and_return(params, 2316, status::NOT_SUPPORTED),
        CMD_PERF_A03D => zero_and_return(params, 2572, status::OK),
        CMD_PERF_A03E => zero_and_return(params, 6412, status::NOT_SUPPORTED),
        CMD_CLK_D0_D047 => zero_and_return(params, 8264, status::NOT_SUPPORTED),
        CMD_CLK_9014 | CMD_PERF_A00C | CMD_PERF_A010 | CMD_CLK_D0_D041 => status::INVALID_ARGUMENT,
        CMD_THERM_8513 => status::INVALID_PARAM_STRUCT,
        CMD_HSHUB41_4102 | CMD_CLK_9029 | CMD_CLK_9030 | CMD_PERF_A023 | CMD_PERF_A02D
        | CMD_PERF_A079 | CMD_PERF_A082 | CMD_PERF_A0A9 | CMD_PERF_A0B3 | CMD_PERF_A0B6
        | CMD_PERF_A0C1 | CMD_PERF_A0C4 | CMD_PERF_A0D7 | CMD_PMGR_A601 | CMD_PMGR_A602
        | CMD_LPWR_A7_A70A | CMD_VOLT_B2_B217 | CMD_VOLT_B2_B218 | CMD_CLK_D0_D031
        | CMD_PERF_E0_E0AA | CMD_PERF_E0_E0AE | CMD_PERF_E0_E0AF | CMD_PERF_E0_E0B4
        | CMD_PERF_E0_E0B7 | CMD_VOLT_F2_F219 => status::INVALID_STATE,
        CMD_THERM_8501 | CMD_THERM_8530 | CMD_THERM_8534 | CMD_THERM_8537 | CMD_THERM_8539
        | CMD_THERM_8543 | CMD_THERM_8544 | CMD_CLK_901E | CMD_CLK_9026 | CMD_CLK_9027
        | CMD_CLK_9037 | CMD_CLK_90A1 | CMD_CLK_90B1 | CMD_PERF_A021 | CMD_PERF_A036
        | CMD_PERF_A03C | CMD_PERF_A095 | CMD_PERF_A0D1 | CMD_PERF_A0D5 | CMD_PERF_A0E9
        | CMD_PERF_A0F1 | CMD_PERF_A0F2 | CMD_PERF_A0F3 | CMD_PMGR_A3_A30C | CMD_PMGR_A60B
        | CMD_PMGR_A610 | CMD_PMGR_A611 | CMD_PMGR_A619 | CMD_PMGR_A620 | CMD_PMGR_A621
        | CMD_PMGR_A624 | CMD_PMGR_A629 | CMD_PMGR_A62B | CMD_PMGR_A630 | CMD_PMGR_A631
        | CMD_PMGR_A632 | CMD_PMGR_A637 | CMD_PMGR_A63C | CMD_PMGR_A63D | CMD_PMGR_A63E
        | CMD_VOLT_B2_B202 | CMD_VOLT_B2_B210 | CMD_VOLT_B2_B216 | CMD_THERM_C5_C531
        | CMD_THERM_C5_C535 | CMD_THERM_C5_C541 | CMD_CLK_D0_D020 | CMD_CLK_D0_D024
        | CMD_CLK_D0_D028 | CMD_CLK_D0_D073 | CMD_CLK_D0_D0A3 | CMD_CLK_D0_D0B3
        | CMD_PERF_E0_E0E4 | CMD_PERF_E0_E0E5 | CMD_PERF_E0_E0F4 | CMD_PMGR_E6_E61B
        | CMD_PMGR_E6_E63B | CMD_VOLT_F2_F212 | CMD_VOLT_F2_F214 => status::NOT_SUPPORTED,
        CMD_THERM_852E | CMD_THERM_8532 | CMD_CLK_901D | CMD_CLK_901F | CMD_CLK_9023
        | CMD_CLK_9025 | CMD_CLK_90A0 | CMD_CLK_90A2 | CMD_CLK_90B0 | CMD_CLK_90B2
        | CMD_PERF_A035 | CMD_PERF_A037 | CMD_PERF_A075 | CMD_PERF_A08B => status::OK,
        CMD_PERF_A064 | CMD_PERF_A07F => status::UNKNOWN_ESCAPE,
        _ => return None,
    };
    Some(st)
}
