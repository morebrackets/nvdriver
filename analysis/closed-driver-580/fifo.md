# FIFO and channels (KernelFifo, OBJFIFO, KernelChannel/Group, runlists, USERD, PBDMA, host interrupts): GV100 dossier

Target: `nv-kernel.o_binary` 580.178.04 (SHA-256 5269a23f...6f4b), GV100 (chip HAL 0x23, RM HAL 2).
Machine-readable companion: `analysis/closed-driver-580/fifo.json`.

Evidence classes used below:

| Tag | Meaning here |
|---|---|
| [A] | instructions read (`objdump -dr` of the symbol, or REA `inspect_with_objdump`) |
| [D] | Ghidra pseudocode only (`decompiled/kernel-rm-all`) |
| [S] | public 580.178.04 source match; the match basis is stated |
| [T] | physical transcript: `target/trace/b3-bar0.txt` (BAR0, cited by line) and `target/trace/b3-bar12-rle.txt` (BAR1/BAR2, cited by time) |
| [E] | existing instruction-emulation oracle in this repo |
| [R] | static table read from the binary (NVOC class/export tables through `.rela.rodata`, HAL binding reports) |
| [C] | ioctl capture of the original driver under libcuda (`reports/native-hello-original-580/`), a different run from [T] |
| [I] | inference |

**Transcript caveat found during this study [A]+[T].** mmiotrace mis-decodes the value of an immediate store whose address uses a SIB byte: it reports the bytes after ModRM. `_nv028351rm` executes `movl $0,(%r12)` and `movl $0,0x14(%r12)` (bytes `41 c7 04 24 ..` and `41 c7 44 24 14 ..`), and the BAR2 extract shows them as `W ...000 = 0x24` and `W ...014 = 0x14`. RAMFC GP_PUT and GP_GET are written as 0. Any traced value equal to `0x24` or to its own displacement is suspect.

## 1. Purpose and scope

Host (PFIFO) bring-up, runlists, channel and TSG lifecycle, USERD/doorbell, and the FIFO share of interrupt handling, as executed by the closed driver on a V100. The closed driver is monolithic: the `Kernel*` classes match the public source, and the hardware-programming classes (`OBJFIFO`, a physical channel class, a per-runlist scheduler) exist only in the binary.

Not covered: GMMU instance-block page-directory fields (written by `_nv040832rm`, listed only as observed), GR context contents, PMC interrupt tree construction, copy-engine internals.

## 2. Objects and state

### 2.1 Classes

| Class | Size | classId | Where | Creator / ctor | Evidence |
|---|---|---|---|---|---|
| KernelFifo | - | - | `_nv030608rm(gpu)` (GPU_GET_KERNEL_FIFO), engine ordinal 68 | creator `_nv006550rm`, binder `_nv005912rm`, properties `_nv005792rm` | [R] hal-bindings |
| OBJFIFO | - | b02365 | `_nv030544rm(gpu)`, ordinal 69 | creator `_nv005719rm`, binders `_nv005970/71/72rm`, properties `_nv005820rm` | [R] |
| KernelChannel | 0x478 | 0x5d8d70 | RM resource, ext. classes 0x906f/0xa06f/0xc36f/0xc46f | classdef `_nv002998rm`, create `_nv006165rm` -> `_nv006544rm` -> `_nv003334rm` -> `_nv039920rm` = `kchannelConstruct_IMPL` | [R]; name by classId equal to public NVOC |
| physical channel | 0x4c8 | 0x781dc9 | `KernelChannel+0x260`; back pointer at `+0x470` | classdef at .rodata 0x4da63e0, create `_nv006067rm` -> `_nv006446rm` -> ctor `_nv019338rm` | [R]; closed only |
| KernelChannelGroupApi | 0x158 | 0x2b5b80 | ext. class 0xa06c | classdef `_nv003000rm`, create `_nv006167rm` -> `_nv006546rm` -> `_nv039884rm` = `kchangrpapiConstruct_IMPL` | [R] |
| KernelChannelGroup | 0x240 | - | `KernelChannelGroupApi+0x138`, `physical channel+0x398` | - | [D] sizes from `_nv028064rm` |
| KernelCtxShareApi | 0x148 | 0x1f9af1 | ext. class 0x9067 | classdef `_nv003003rm`, create `_nv006169rm` -> `_nv040060rm` = `kctxshareapiConstruct_IMPL` | [R] |
| UserModeApi | 0x228 | 0x6f57ec | ext. class 0xc361 (parent subdevice) | classdef `_nv003287rm`, create `_nv006421rm` -> `_nv006799rm` -> `_nv059710rm` = `usrmodeConstruct_IMPL` | [R] |
| per-runlist scheduler owner | - | - | array at `(*(GPU+0x22d8)+0x7e0)+0x50`, valid mask `+0x58`; lookup `_nv055498rm` | ctor `_nv006688rm`, vtable .rodata 0x4da68c0 | [D], `reports/native-fifo-engine-next.json` |
| channel scheduling object | - | - | `OBJFIFO+0x860`, created in OBJFIFO PostLoad by `_nv027969rm` | methods `_nv0214xx` | [D] |

### 2.2 KernelFifo fields

| Offset | Meaning | GV100 value | Evidence |
|---|---|---|---|
| +0x2d8, +0x2e0 | CHID manager pointer array and count | - | [D] `_nv028308rm` loop |
| +0x340, +0x348 | engine table row count, rows (100 bytes each) | 16 rows (15 engines + SOFTWARE) | [D] `_nv040255rm`; [E] `reports/gv100-physical-topology-validation.json` |
| +0x398 | `userdInfo.userdBar1MapStartOffset` | 0x7ffdf0000 from 0x2254 | [S] `kfifoStatePostLoad_GM107`; [T] 167137 |
| +0x428 | post-scheduling-enable callback list | - | [D] |
| +0x448 / +0x449 | `bUsePerRunlistChram` / `bDisablePreAllocatedUserD` | 0 / 0 | [R], [S] `kfifoStateInitLocked_IMPL` |
| +0x44a | per-runlist channel RAM supported in HW | 0 | [R] |
| +0x44d | subcontext supported | 1 | [R]; tested in `_nv028064rm` |
| +0x44e | zombie-subcontext workaround | 1 | [R]; `_nv040427rm` allocates the 4 KiB dummy page at `+0x470` |
| +0x456, +0x458 | `RmNumFifos` override present, value | - | [D] `_nv040243rm` |

### 2.3 OBJFIFO fields

| Offset | Meaning | Evidence |
|---|---|---|
| +0x7c1 | skip device-info entries without engine metadata (1 on GV100) | [R], [E] |
| +0x7c5 | FIFO-lite mode active | [D] `_nv028064rm` |
| +0x7c7 | forces PBDMA timeout 0x3fffffff (not set by the GV100 property binder) | [D] `_nv027665rm` |
| +0x7e8 | lock around the 0x2270/0x2274 pair (`_nv052743rm`/`_nv052747rm`) | [D] `_nv028203rm` |
| +0x7f0 | FIFO interrupt enable mask written to 0x2140 | [D] `_nv027982rm` |
| +0x808, +0x80c, +0x80d | engine context-switch timeout (default 0x3fffff), enable (1), debug flag; registry `RmEngineContextSwitchTimeoutUs` | [D] `_nv027761rm` |
| +0x810 | default wait timeout, copied from GPU+0x1e0c | [D] |
| +0x814 / +0x818 | `RmPbdmaTimeout` / `RmPbdmaAcquireTimeout` | [D] |
| +0x848, +0x850 | FIFO-lite KernelChannel and physical channel | [D] |
| +0x858 | runlist entry writer object (methods +0x48, +0x50) | [D] `_nv028064rm` |
| +0x860 | channel scheduling object | [D] |

### 2.4 KernelChannel and physical channel fields

| Object | Offset | Meaning | Evidence |
|---|---|---|---|
| KernelChannel | +0x250 | VA space | [D] |
| | +0x260 | physical channel | [D] |
| | +0x270, +0x274 | runlist id, ChID | [D] `_nv027684rm`, `_nv028267rm` |
| | +0x278 | KernelChannelGroupApi | [D] |
| | +0x290[sd] | instance-block record (0x18 bytes: memdesc at +0; +0x10 is the runlist buffer in FIFO-lite) | [D] |
| | +0x310[sd] | USERD memdesc (tag 0x46) | [D] |
| | +0x3a4 | subcontext (VEID) id | [D] `_nv028017rm` |
| physical channel | +0x160 | subdevice mask for RAMFC SUBDEVICE | [D] `_nv028020rm` |
| | +0x378[sd] | state bits: 1 bound, 2 enabled, 4 on runlist | [D] `_nv027684rm`, `_nv027689rm`, `_nv028267rm` |
| | +0x398 | KernelChannelGroup | [D] |
| | +0x3a0[sd], +0x3a8[sd] | pending-operation flag and op mask (0x20 disable, 0x10 preempt, 8 runlist remove, 4 flush, 2 slot +0x5e8, 1 unbind) | [D] `_nv028267rm` |
| | +0x3d8[sd] | enable reference count | [D] `_nv027689rm` |
| | +0x3f9 | selects RAMFC CONFIG bit 8 | [D] `_nv027965rm` |
| | +0x470 | KernelChannel | [D] |

### 2.5 Engine table

Rows are 100 bytes: 16 data words, 2 PBDMA ids at +0x40/+0x44, PBDMA count at +0x50, name at +0x54. `KernelFifo+0x1b8` = `_nv040256rm` (`kfifoEngineInfoXlate_GV100` [S], maps a GR sub-context fault id to the GR base) -> `_nv040255rm`. Selector 0x10 = row index, 0x11 = PBDMA id; output columns below 0x12. The closed enum has one more member than the public `ENGINE_INFO_TYPE`, so the public "INVALID = index" idiom is 0x10 here. Columns in use: 0 engine descriptor, 1 FIFO tag, 3 runlist, 4 MMU fault id, 7 interrupt bit, 8 MC engine, 0xb and 0xc (read by OBJFIFO InitLocked). The table is built from PTOP by `OBJFIFO+0x2f0` = `_nv027760rm` and is already reproduced by `mmu/engine_discovery.rs` [E].

Row order and hardware ids seen in the load loop [T] 140723-140864 (PBDMA status register index, engine id, runlist):

| Row | 0x3080+4p | 0x2640+8e | Runlist | Idle runlist base |
|---|---|---|---|---|
| 0 (GR) | 0 | 0 | 0 | 0x7fdb70000 |
| 1 | 0 | 13 | 0 | same |
| 2 | 1 | 14 | 0 | same |
| 3 | 7 | 6 | 6 | 0x7fdb30000 |
| 4 | 2 | 1 | 1 | 0x7fdaf0000 |
| 5 | 4 | 3 | 3 | 0x7fdab0000 |
| 6 | 3 | 2 | 2 | 0x7fda70000 |
| 7 | 5 | 4 | 4 | 0x7fda30000 |
| 8 | 8 | 7 | 7 | 0x7fd9f0000 |
| 9 | 9 | 8 | 8 | 0x7fd9b0000 |
| 10 | 10 | 9 | 9 | 0x7fd970000 |
| 11 | 6 | 5 | 5 | 0x7fd930000 |
| 12 | 11 | 10 | 10 | 0x7fd8f0000 |
| 13 | 12 | 11 | 11 | 0x7fd8b0000 |
| 14 | 13 | 12 | 12 | 0x7fd870000 |

15 engines, 14 PBDMAs, 13 runlists. Rows 1 and 2 share runlist 0 with GR (the GR copy engines [I]; [C] reports class 0xc3b5 on a compute channel as engine 0xa).

## 3. Control flow from first open to steady state

### 3.1 Stage bodies

| Stage | KernelFifo | OBJFIFO |
|---|---|---|
| Construct | `_nv040243rm` = `kfifoConstructEngine_IMPL` [S: registry key strings and structure]: reads `RmNumFifos`, `RMSupportUserdMapDma`, `RmEnableWDDMInterleaving`, calls `_nv040244rm`. No register access. | `_nv027761rm`: registry only (`RmPbdmaTimeout`, `RmDefaultPbTimeslice`, `RmReplayableFaultsDefault`, `RMHostBug1748740War`, `RMEnableQoSRunlistIntr`, `RmAllowChannelCreationOnPendingReset`, `RmPbdmaAcquireTimeout`, `RmPpbmaLbPbbufThrottle0/1`, `RMOverrideVfsConfig`, `RmEngineContextSwitchTimeoutUs`, `RmCtxswTimeoutDebugDump`), then `_nv027762rm`. [D] |
| PreInit | default | default |
| InitLocked | `_nv040424rm` = `kfifoStateInitLocked_IMPL` [S]: `+0x160` `_nv040247rm` (`kfifoConstructUsermodeMemdescs_GV100`), `_nv040227rm` (`kfifoChidMgrConstruct`), `_nv042153rm` (`krcInitRegistryOverridesDelayed`), `+0x248` `_nv040322rm` (`kfifoGetMaxSecureChannels`). | `_nv028307rm` [D]: `_nv028306rm` -> `_nv028169rm`; per engine row reads columns 0xc and 0xb and registers with the GPU+0x22c8 child (`_nv019141rm`, `_nv019282rm`); registers timer callback `_nv013338rm` through `_nv046906rm(gpu, GPU+0x22f8, cb, 2, 10, fifo)`. |
| Load | `+0x100` `_nv040425rm`: returns 0. | `_nv028309rm` -> `_nv028308rm`, see 3.2 |
| PostLoad | `_nv040427rm` = `kfifoStatePostLoad_GM107` [S]: `_nv040366rm` (`kfifoPreAllocUserD`), dummy page, `+0x208` `_nv040417rm` (`kfifoSetupBar1UserdSnoop_GM107`): 0x2254 = `0x10000000 | offset >> 12`. | `_nv028310rm` [D]: `_nv028210rm`, creates `+0x860` (`_nv027969rm`), calls its method +0x190; with the PRESERVING flag re-adds runlists. |
| PreUnload / Unload / Destroy | `_nv040428rm` / `+0x108` `_nv040429rm` / `_nv040423rm` | - / `_nv028312rm` / `_nv028305rm` |

Init-stage transcript footprint of FIFO: one read of 0x2008 (channel count, `_nv027729rm`) at 138793 [T], [E].

### 3.2 OBJFIFO Load `_nv028308rm` [D], transcript 140621-140934 (early) and 165084-165396 (ordinal 69) [T]

Both runs produce the same register sequence; only status read values differ.

| # | Code | Register accesses | Lines (early) | Rust |
|---|---|---|---|---|
| 1 | `+0x710` `_nv028136rm` | none (returns 0) | - | - |
| 2 | `_nv028145rm` -> `_nv028143rm` -> `_nv043611rm(gpu, mc, 4, 0)` (taken when the chip id is in mask 0x3ef of group 1) | 0x88004 bus master off, PMC 0x200 bit 8 low then high, bus master on, R 0x1100, W 0x1140 = 0x8c0001fe, R 0x9080, R 0x88714 | 140621-140630 | `fifo/reset.rs` [E] |
| 3 | `+0x608` `_nv028104rm` per CHID manager | none | - | - |
| 4 | OBJBIF `+0x318` `_nv017752rm` | R 0x88014, R 0x88018, W 0x12d0 = `(lo >> 26) | ((hi & 0xff) << 6)` = 0x2800 | 140631-140633 | `fifo/init.rs` [E] |
| 5 | `(GPU+0x1fc0)+0x168` if present | none seen | - | - |
| 6 | `_nv028025rm`: `+0x660` `_nv027982rm` (masks from `+0x630` `_nv027874rm`) | W 0x2528 = 0x80000000, W 0x2100 = 0xffffffff, W 0x2140 = 0x7fffffff | 140634-140636 | `fifo/init.rs` [E] |
| 7 | `+0x668` nop; `+0x1d8` `_nv027979rm`, 14 PBDMAs | per PBDMA i: R/W 0x4013c+0x2000i (clear bit 11), W 0x40108 = ~0, W 0x4010c = 0xfffff7ff, W 0x40148 = ~0, W 0x4014c = ~0 | 140637-140720 | `fifo/init.rs` [E] |
| 8 | `+0x1d0` nop; `+0x128` `_nv027662rm` -> `_nv030171rm(gpu, 0x2000, 0x3fff)`; `+0x540` nop; `+0x118` `_nv027681rm` -> `_nv030976rm(gpu, 0x2000)` and GPU+0x5c8(gpu, 0x2000) | W 0x26e0 = 0xc242, W 0x26ec = 0. Both are clock-gating table entries for engine key 0x2000: `gpu/clock_gating_tables.rs` holds `(0x26e0, 0xc242)` and `(0x26ec, 0x0, 0x1fffe)`. Which of the two calls writes which is [I]. | 140721-140722 | tables exist (`gpu/clock_gating.rs`); the FIFO call is not wired |
| 9 | `+0x150`, `+0x140` | nops | - | - |
| 10 | GPU+0x99f = 1; if Load flag bit 0 clear: `+0x160` `_nv027753rm(gpu, fifo, 0, +0x80c, +0x808)` | | | |
| 10a | `_nv027770rm`: per row, `_nv027771rm(gpu, fifo, engDesc, 1)`: busy check `_nv027871rm`, `+0x2d8` `_nv028277rm`, `_nv028181rm` | R 0x3080+4p, R 0x2640+8e, R/W 0x2630 (set runlist bit), W 0x2270/0x2274 twice, W 0x2638 = 1 << rl, R 0x2638 until clear | 140723-140872 | preempt leaf only (`fifo/preempt.rs`, `fifo/context.rs`) |
| 10b | `_nv053912rm(.., 0x2a0c, value | 0x80000000)` | W 0x2a0c = 0x803fffff | 140873 | missing |
| 10c | `_nv027803rm`: per row `_nv027804rm` -> `+0x2d8` (enable) | R/W 0x2630, one bit cleared per row (15 pairs) | 140874-140903 | missing |
| 11 | `+0x640` `_nv027660rm` | R 0x2a04, W `(old & 0xc0000000) | 1000000` | 140904-140905 | `fifo/init.rs` [E] |
| 12 | `+0x508` `_nv027665rm` | W 0x4012c+0x2000i = 0xffff (`RmPbdmaTimeout` 0 -> 0xffff, 1 -> 0) | 140906-140919 | [E] |
| 13 | `+0x518` `_nv027667rm` | W 0x4012c+0x2000i = 0xf4240 | 140920-140933 | [E] |
| 14 | `+0x500` `_nv027657rm`, `+0x510` `_nv028161rm`, `+0x780` `_nv028288rm` | nops | - | - |

The double 0x2270/0x2274 in 10a comes from the per-runlist owner (`_nv055498rm`, vtable +0x88 -> `_nv004422rm` -> `_nv055557rm` -> `_nv015976rm`, `_nv015977rm`), called by `_nv028181rm` before the preempt `_nv028101rm` [D]. The first pair has length 0. The second carries the current length: 0 at load; at 167890-167893 runlist 6 gets `0x600000` then `0x600004` [T]. So "stop a runlist" is: disable scheduling, submit empty, resubmit the live list, preempt, wait.

Segment 72 of the segment map also assigns 0x244018/0x246018/0x248018 = 0xffffffff and 0x24a124 = 1 (165397-165427) to FIFO Load. Their only writer in the corpus is `_nv019298rm`, which is not an OBJFIFO or KernelFifo slot, and `+0x780` is empty. They belong to a later engine [I].

### 3.3 Early FIFO load and the CE utility channel (FIFO-lite) `_nv028064rm` [D]

Call chain (Intel PT, `reports/native-fifo-live-bootstrap-reconciliation.txt`): `_nv016753rm` (ACR) -> `_nv019032rm` -> `_nv043991rm` -> `_nv006444rm` -> `_nv019130rm` -> `_nv028064rm`. The public source returns NOT_SUPPORTED on this path.

| Step | Code | Observed |
|---|---|---|
| 1 | allocate KernelChannel (0x478), physical channel (0x4c8), lite descriptor (0x198), group api (0x158), group (0x240); set `OBJFIFO+0x7c5`, `+0x848`, `+0x850` | - |
| 2 | `_nv040414rm(gpu, kfifo, kchannel, engine)`: runlist and ChID | runlist 6, ChID 0 |
| 3 | class vtable +0x118 with flags 0 = `_nv028309rm` | section 3.2 |
| 4 | `KernelFifo+0x208(gpu, kfifo, 1, 0)` | W 0x2254 = 0x10000000 (140934) |
| 5 | VA space object, class 0x90f1 (`_nv060601rm`) | - |
| 6 | pushbuffer memdesc (tag 0x45), mapped into the VAS (`_nv026112rm`) | GPFIFO at GPU VA 0x1_00064000 |
| 7 | USERD memdesc (tag 0x46) | phys 0x7fdf78000, BAR2 VA 0x7000 |
| 8 | instance block (tag 0x47), zeroed, `_nv040832rm` per subcontext | phys 0x7fdf77000, BAR2 VA 0x8000 |
| 9 | `_nv028300rm` RAMFC | section 3.5 |
| 10 | `+0x3a0` `_nv027749rm` | RAMFC 0x08/0x0c |
| 11 | `+0x360` `_nv027684rm` bind | W 0x800000 = 0x807fdf77 (140982) |
| 12 | `_nv027689rm` -> `KernelFifo+0x2d0` `_nv040207rm` | R 0x800004 = 0x11000000, W 0x11000400, R 0x11000001 (140983-140985) |
| 13 | runlist buffer (tag 0x48); entry writers `(OBJFIFO+0x858)+0x50` (TSG header) and `+0x48` (channel) | BAR2 0x9000: `80030001 00000001 00000000 -` and `fdf78000 00000007 fdf77000 00000007` |
| 14 | `+0x3b0` `_nv028192rm` -> `_nv028190rm` -> `+0x3b8` `_nv028203rm` | W 0x2270 = 0x7fdf76, W 0x2274 = 0x600002 (140991-140992) |
| 15 | copy `_nv044027rm` | BAR2 USERD+0x8c = 1 (t 217504.784166), W 0x810090 = 0 (140993) |
| 16 | teardown `_nv028321rm` | 140994-141012, section 3.8 |

### 3.4 Runlists

| Item | Finding | Evidence |
|---|---|---|
| Buffers | two per runlist, 0x20000 bytes each, placed top-down in row order (runlist 0: 0x7fdb70000 and 0x7fdb50000; runlist 6: 0x7fdb30000 and 0x7fdb10000). Present before the early load, so allocated during Init. | [T]; buffer size is [I] from the alternation |
| Alternation | submits alternate between the two buffers: runlist 6 uses 0x7fdb10 (167240) then 0x7fdb30 (167337); runlist 0 idles on 0x7fdb70 and first carries entries on 0x7fdb50 (177794) | [T] |
| Entry size | 16 bytes (`NV_RAMRL_ENTRY_SIZE`) | [S] `kfifoRunlistGetEntrySize_GV100` |
| TSG header | w0 = `0x80030001`: TYPE = 1, TIMESLICE_SCALE = 3 (19:16), TIMESLICE_TIMEOUT = 0x80 (31:24); w1 = LENGTH (7:0); w2 = TSGID (11:0); w3 never written | [T], `dev_ram.ref` |
| Channel entry | w0 = `USERD_PTR_LO << 8 | USERD_TARGET << 6 | INST_TARGET << 4 | RUNQUEUE << 1 | 0`; w1 = USERD_PTR_HI; w2 = `INST_PTR_LO << 12 | CHID`; w3 = INST_PTR_HI | [T]: `eee30000 7 fdb96001 7` is USERD 0x7eee30000, instance 0x7fdb96000, ChID 1, both targets video memory |
| Submit | `_nv028203rm` under the lock at `OBJFIFO+0x7e8`: W 0x2270 = `(addr >> 12) & 0x0fffffff | (target & 3) << 28`, then W 0x2274 = `(runlist & 0xf) << 20 | (length & 0xffff)`. No wait follows in the transcript. | [D], [E] `reports/gv100-fifo-context-validation.json` (162 cases) |
| Wrapper | `_nv028192rm` (`+0x3b0`): rejects per-runlist channel RAM, checks `runlist < +0x3a8()`, takes the LPWR reference `_nv027655rm`, calls `_nv028190rm`, releases with `_nv028130rm` | [D], [E] |
| Scheduling enable | `+0x2d8` `_nv028277rm`: read-modify-write 0x2630 bit = runlist | [D] |
| Runlist preempt | `_nv028101rm`: hooks `+0x5d8`, `+0x5c0` (return 0), `+0x1e8` `_nv028063rm` W 0x2638 = 1 << rl, `+0x1e0` `_nv028344rm` polls 0x2638 with the timeout record, yield `_nv049819rm`, service `_nv037737rm`; timeout returns 3; then `+0x5c8` | [D], [E] `reports/gv100-runlist-preempt-validation.json` (144 cases) |
| Channel/TSG preempt | W 0x2634 = `0x01000000 | tsgid`: 0x1000000 (140996), 0x1000002 (169471). `+0x370` `_nv027712rm` -> `KernelFifo+0x278` `_nv040364rm`; pending bit 20 polled in `_nv028338rm` | [T], [D] |
| Membership | add `_nv028159rm` -> `_nv055489rm` (owner vtable +0x50); remove `_nv028180rm` -> `_nv055490rm`; flush `_nv027747rm` -> `_nv055491rm` | [D] |
| Software scheduler | per-runlist owners keep TSG queues; timeslice expiry arrives from PTIMER (`_nv015998rm`) and runs `_nv015986rm`, which resubmits and issues a runlist preempt | [E] `gv100-fifo-switch/weighted/deadline/expiry` reports |

### 3.5 Instance block and RAMFC, GV100

`_nv028300rm` [D] zeroes `_nv027933rm()` bytes (0x200 [T]) and calls the slots below in this order. The words are written straight through the BAR2 mapping. The whole function has an oracle: `reports/native-fifo-oracle.json` [E], `fifo.rs::initialize_ramfc`.

| Order | Slot -> body | Word(s) | Value |
|---|---|---|---|
| 1 | +0x450 `_nv028351rm` [A] | 0x48 GP_BASE; 0x4c GP_BASE_HI; 0x00 GP_PUT; 0x14 GP_GET | `va_lo`; `(va >> 32) & 0xff | log2(entries) << 16`; 0; 0 |
| 2 | +0x430 `_nv028012rm` | 0x10 SIGNATURE | 0xface |
| 3 | +0x458 `_nv028001rm` | 0x84 PB_HEADER | 0x20400000 |
| 4 | +0x468 `_nv028010rm` | - | not seen writing |
| 5 | +0x438 `_nv028020rm` | 0x94 SUBDEVICE | `0x30000000 | mask & 0xfff`, mask = channel+0x160 or `1 << GPU+0xcb0` |
| 6 | +0x440 `_nv027984rm` | 0x30 ACQUIRE | 0x7ffff902 when no acquire timeout |
| 7 | +0x528 `_nv028021rm` | 0xf8 | 0x10003080 (also registers the timeslice) |
| 8 | +0x448 `_nv027994rm` | 0xe8 | ChID & 0xfff |
| 9 | +0x460 `_nv027974rm` | 0xe4 HCE_CTRL | 0x20 on the three traced (kernel) channels |
| 10 | +0x530 `_nv028017rm` | 0xfc bits 13:8; 0x218 bits 5:0 | VEID (read-modify-write) |
| 11 | +0x560 `_nv027965rm` | 0xf4 CONFIG | 0x100 if channel+0x3f9, else 0 |
| 12 | +0x590 `_nv027999rm` (offsets from +0x598 `_nv027931rm`) | 0x220, 0x224 | fault method buffer address from group+0x198; skipped when the group has none |
| 13 | +0x5b0 `_nv028023rm` | 0xf4 | `|= 0x1000` |
| 14 | +0x5b8 `_nv027989rm` | 0xf4 | `|= 0x20` when `*(GPU+9000)+0x84c == 2`, else cleared |
| 15 | +0x470, +0x568, +0x728, +0x538 | - | empty on GV100 |
| 16 | +0x5a0 `_nv028292rm(.., 0x793ceb00, 1, 1)` | 0xac TARGET | `|= 0x20000` |
| 17 | `(GPU+0x1f80)+0x4a8(gpu, obj, 1)` | - | flush |
| later | +0x3a0 `_nv027749rm` | 0x08, 0x0c USERD | `(addr >> shift) << 9 | target`, hi |

Words decoded from the transcript [T] (BAR2 extract, by time):

| Word | CE lite ch 0 (t 217504.747) | kernel ch 0 (t 217521.62) | kernel ch 1 (t 217522.5) | Field |
|---|---|---|---|---|
| instance (phys) | 0x7fdf77000 | 0x7fdf66000 | 0x7fdb96000 | bind word |
| 0x200 / 0x204 | fdf7dc00 / 7 | fdf6cc00 / 7 | fdf64c00 / 7 | PDB, video memory, VER2 (bit 10), 64K big pages (bit 11) |
| 0x208 (64-bit) | 0x1ffffffffffff | same | same | address limit |
| 0x2a0 / 0x2a4 | PDB | PDB | PDB | SC_PAGE_DIR_BASE(0) |
| 0x2b0 / 0x2b4 | 1 / 1 | PDB | PDB | SC_PAGE_DIR_BASE(1) |
| 0x2c0.. 0x69c | 1 / 1 each | 1 / 1 from SC 2 | 1 / 1 from SC 2 | invalid sub-contexts (target INVALID = 1; the high word is also 1) |
| 0x298 / 0x29c | not written | 3 / 0 | 3 / 0 | SC_PDB_VALID mask |
| 0x48 / 0x4c | 64000 / c0001 | same | same | GPFIFO VA 0x1_00064000, 4096 entries |
| 0x10, 0x84, 0x94, 0x30, 0xf8 | face, 20400000, 30000001, 7ffff902, 10003080 | same | same | |
| 0xe8 / 0xe4 | 0 / 20 | 0 / 20 | 1 / 20 | ChID / HCE_CTRL |
| 0xfc, 0x218 | 0, 0 | 0, 0 | 0, 0 | VEID 0 |
| 0xf4 | 100 -> 1100 -> 1120 | same | same | CONFIG |
| 0x220 / 0x224 | not written | 2041000 / 0 | 2049000 / 0 | method buffer |
| 0xac | 20000 | 20000 | 20000 | TARGET |
| 0x08 / 0x0c | fdf78000 / 7 | eee20000 / 7 | eee30000 / 7 | USERD |

### 3.6 Engine context binding (GR)

`_nv019334rm` carries the lock-name string `channelCommitEngineContext_GM107` [D]. Callers include the physical channel setup `_nv019368rm` and Graphics bodies `_nv033210rm`, `_nv033462rm`, `_nv033635rm`, `_nv033775rm`, `_nv033786rm`.

| Step | Code | Effect |
|---|---|---|
| 1 | rejects descriptor 0xb0236500; for GR (`desc >> 8 == 0xd334df`) calls `_nv039914rm` | - |
| 2 | maps the instance block (`_nv043739rm`), reads the engine context VA from the group (`group+0x188`) | - |
| 3 | `+0x338` `_nv027696rm` | word offsets 0x210 / 0x214 (`NV_RAMIN_ENGINE_WFI_*`) |
| 4 | `+0x340` `_nv027693rm` | lo = `(va & 0xfffff000) | 4` (virtual mode, local target), hi = `(va >> 32) & 0xff` |
| 5 | `+0x5a0` `_nv028292rm(.., desc, valid, init)` | RAMFC 0xac bit 16 for GR, bit 17 for descriptor family 0x793ceb. With `init == 0` it brackets the write: `+0x2d8` disable, `+0x370` preempt, write, flush, `+0x2d8` enable |

Transcript, GR channel 2 (instance 0x7fdb90000, BAR2 VA 0x2af000) [T]: `0x210 = 0x00132004`, `0x214 = 1`, `0xac = 0x30000`. The context is at GPU VA 0x1_00132000 in the channel's VA space. The triple is written three times before the bind at 177785. Line 177784 writes FECS 0x409b00 = 0x7fdb90 (GR dossier).

### 3.7 Channel lifecycle at call-chain level

| Phase | Client entry | Closed chain | Hardware effect |
|---|---|---|---|
| TSG alloc | class 0xa06c, 20-byte params, parent device | `_nv039884rm` (`kchangrpapiConstruct_IMPL`) | none seen |
| Context share | class 0x9067, 12 bytes, parent TSG | `_nv040060rm` | none |
| Channel alloc | class 0xc36f, 368 bytes, parent TSG or device | `_nv039920rm` (`kchannelConstruct_IMPL`): ChID, instance and USERD memory, internal RM alloc/control through `_nv054734rm`; physical ctor `_nv019338rm` -> `_nv019368rm` -> `_nv019335rm` (`_nv040832rm` instance init), `_nv028300rm`, `_nv019334rm` | BAR2 writes of 3.5 |
| Engine object | class 0xc3c0 or 0xc3b5 under the channel, then control 0x906f0101 | `_nv039929rm` (`kchannelCtrlCmdGetClassEngineid_IMPL`) | GR commit 3.6 |
| Bind to runlist | control 0xa06f0104 | `_nv039927rm` -> `_nv039913rm` (`kchannelBindToRunlist_IMPL` [I]) -> `_nv040414rm`, internal control | none directly |
| Schedule | control 0xa06c0101 on the TSG, or 0xa06f0103 on a channel | `_nv039890rm` -> internal 0xa06c0201 `_nv039891rm` -> `_nv028266rm`; `_nv039940rm` -> internal 0xa06f0303 `_nv019339rm`; both reach `_nv028268rm` / `_nv028267rm` (lock string `fifoSetChannelInUse_GM107`) | per channel: `+0x360` bind, `_nv027689rm` enable, `_nv028159rm` add; then runlist submit |
| Work submit token | control 0xc36f0108 | `_nv039941rm`; leaf `KernelFifo+0x1c8` `_nv040265rm` | token = ChID ([C]: 0x10..0x2b; [T]: doorbell values 0, 1, 2) |
| Submit | client writes GPFIFO entry, USERD GP_PUT (+0x8c), doorbell | kernel doorbell `KernelFifo+0x1d8` `_nv040437rm`: W 0x810090 = token | [T] 167342, 177799 |
| Stop | internal 0xa06f0301 | `_nv019341rm` -> `_nv019370rm` | - |
| Disable / teardown | free, or schedule with bEnable = 0 | `_nv028267rm` op table: 0x20 `_nv027688rm` (`KernelFifo+0x2c8` `_nv040204rm`: 0x800004 `|= 0x800`), 0x10 `+0x370` preempt, 8 `_nv028180rm`, 4 `_nv027747rm`, 2 `+0x5e8`, 1 `+0x368` `_nv027719rm` (W 0x800000+8c = 0) | 3.8 |

Bind word [D]+[E]: `0x800000 + 8*chid = 0x80000000 | (target & 3) << 28 | (instance >> 12)`. Order for each kernel channel [T] 167231-167342: bind, enable (read back 0x11000001), TLB invalidate, runlist submit, three reads of 0x810080/0x810084 (usermode time), USERD GP_PUT through BAR1, doorbell.

USERD placement [T]: kernel channels 0, 1, 2 have USERD at 0x7eee20000, 0x7eee30000, 0x7eee40000 (video memory). The CPU reaches channel 1 at BAR1 offset 0x9008c and channel 2 at 0xa008c. The snoop base written to 0x2254 is 0x7ffdf0000, a different BAR1 range, so these channels do not use the preallocated block [I]. Under libcuda [C], each 0xc36f alloc is preceded by NV01_MEMORY_SYSTEM (0x3e) allocations and a map ioctl; the alloc payloads were not captured.

### 3.8 Teardown observed (CE lite channel) [T] 140994-141012

R 0x800004 = 3, W 0x803 (disable); W 0x2634 = 0x1000000; R 0x309c, R 0x2670 (PBDMA 7, engine 6 status); R 0x100e2c, 0x100e30, 0x100e2c (fault buffer); R 0x2100; W 0x800000 = 0; W 0x2254 = 0; W 0x26ec = 0x1fffe; R 0x2100, R 0x2140, R/W 0x2a00 = 0x1fff; W 0x2140 = 0; W 0x2528 = 0. The tail from 0x2254 on is the FIFO unload inside `_nv028321rm` [I].

## 4. Interrupts relevant to a running channel

| Item | Finding | Evidence |
|---|---|---|
| Enables at load | 0x2528 = 0x80000000, 0x2140 = 0x7fffffff (reads back 0x61810101), per PBDMA 0x4010c = 0xfffff7ff, 0x4014c = 0xffffffff, 0x4013c bit 11 cleared | [T], [E] |
| FIFO stall service | `OBJFIFO+0x190` `_nv028230rm`: reads 0x2140 and status, then bit 0: R 0x252c, W1C, bit 8: R 0x254c, `+0x718`; bit 16: R 0x256c, `+0x188`; bit 24: R 0x258c, `+0x130`; bit 30: `+0x688` `_nv028258rm` (R 0x2a00, `_nv028263rm`, W 0x2a00); bit 29: `+0x1f0` `_nv028213rm` (PBDMA); bit 31: W1C, `_nv026827rm`, `+0x170` | [D] |
| Runlist event | after the kernel channel doorbells: R 0x100 = 0x40108100, R 0x2100 = 0x40000000, R 0x2140, R 0x2a00 = 0x1fff, W 0x2a00 = 0x1fff, R 0x2100 = 0 | [T] 167343-167351 |
| Other 0x2100 readers | `+0x498` `_nv027793rm`, `_nv027792rm` (test bits 29 and 28), `+0x1c8` `_nv028265rm`, `_nv028066rm` | [D] |
| Non-stall | W 0x164 = 0xffffffff on 752 mask cycles; 0x104 read 8 times, always 0; no write to 0x2144 anywhere | [T] |
| Late PMC writes | 4,537 writes to 0x160/0x164/0x180/0x184 plus 3 to 0x1a0. Mask: W 0x8f0a34 = 0xd8000003, W 0x8f0a2c = 0x20000000, W 0x180 = 0xfffffdff (363 times 0xfbfffdff), W 0x160 = 0x200 (363 times 0x4000200), W 0x164 = 0xffffffff. Unmask: W 0x8f0a2c = 0xf8000003, W 0x180 = 0x80000000, W 0x160 = 0x7fffffff (739 times) | [T] 169038-185956 |
| Stall status seen | 0x100 = 0x40002000 (2,174 reads), 0x41002000, 0x40008100, 0x100000, 0x1000000, 0x40108100 | [T] |
| Client events | libcuda allocates one NV01_EVENT_OS_EVENT (0x79) on the subdevice after each TSG schedule (7 total), each after ioctl 206 on `/dev/nvidia0` | [C] |

What a first compute job needs [I]: the stall path for 0x2100 bit 30 (W1C of 0x2a00) and the error bits 0, 8, 16, 29, 31, because a submit raises the runlist event. Completion can be polled through USERD GP_GET or a semaphore; no non-stall interrupt was pending anywhere in the transcript. The 0x79 events suggest libcuda can block on engine non-stall notifications, which would need PMC non-stall delivery; which wait mode it uses was not determined.

## 5. RM API classes and handlers

Resource descriptors from `proprietary-all-resource-descriptors.json` [R]; handler symbols read from each class's export table [R]; names from the public generated NVOC tables by method id [S].

| External class | Name | Internal classId | Param bytes | Parent | Constructor |
|---|---|---|---|---|---|
| 0xa06c | KEPLER_CHANNEL_GROUP_A | 0x2b5b80 | 20, required | device 0x80 | `_nv039884rm` |
| 0x9067 | FERMI_CONTEXT_SHARE_A | 0x1f9af1 | 12, required | TSG | `_nv040060rm` |
| 0xc36f (also 0x906f, 0xa06f, 0xc46f) | VOLTA_CHANNEL_GPFIFO_A | 0x5d8d70 | 368, required | device or TSG | `_nv039920rm` |
| 0xc361 | VOLTA_USERMODE_A | 0x6f57ec | 0 | subdevice 0x2080 | `_nv059710rm` |
| 0xc3c0 | VOLTA_COMPUTE_A | 0x97648 | 16, optional | channel | classdef `_nv003013rm` |
| 0xc3b5 | VOLTA_DMA_COPY_A | 0x2d0ee9 | 8, optional | channel | classdef `_nv002997rm` |
| 0x3e | NV01_MEMORY_SYSTEM (USERD, GPFIFO backing) | 0x7a98 | 128 | device | classdef `_nv003275rm` |
| 0x79 | NV01_EVENT_OS_EVENT | 0xa4ecfc | 24 | any | classdef `_nv002926rm` |

| Control | Public handler | Symbol | Param bytes | Seen in [C] |
|---|---|---|---|---|
| 0xa06c0101 | kchangrpapiCtrlCmdGpFifoSchedule | `_nv039890rm` | 3 | 7, payload `01 00 00` |
| 0xa06c0102 | kchangrpapiCtrlCmdBind | `_nv039887rm` | 4 | - |
| 0xa06c0103 / 0104 | Set / GetTimeslice | `_nv039899rm` / `_nv039889rm` | 8 | 1 / - |
| 0xa06c0105 | kchangrpapiCtrlCmdPreempt | `_nv039895rm` | 8 | 1 |
| 0xa06c0106 / 0107 | GetInfo / SetInterleaveLevel | `_nv039888rm` / `_nv039898rm` | 4 | - |
| 0xa06c010a | InternalPromoteFaultMethodBuffers | `_nv039892rm` | 88 | - |
| 0xa06c0201 / 0202 | InternalGpFifoSchedule / InternalSetTimeslice | `_nv039891rm` / `_nv039893rm` | 3 / 8 | internal |
| 0x906f0101 | kchannelCtrlCmdGetClassEngineid | `_nv039929rm` | 16 | 40; 0xc3c0 -> engine 1, 0xc3b5 -> 0xa..0xf |
| 0x906f0102 | kchannelCtrlCmdResetChannel | `_nv039947rm` (physical `_nv019340rm`) | 16 | - |
| 0xa06f0103 | kchannelCtrlCmdGpFifoSchedule | `_nv039940rm` | 3 | - |
| 0xa06f0104 | kchannelCtrlCmdBind | `_nv039927rm` | 4 | - |
| 0xa06f0108 / 0109 | SetErrorNotifier / SetInterleaveLevel | `_nv039953rm` / `_nv039954rm` | 1 / 4 | - |
| 0xa06f0111 / 0112 / 0113 | RestartRunlist / StopChannel / GetContextId | `_nv039949rm` / `_nv039955rm` / `_nv039930rm` | 2 / 1 / 4 | - |
| 0xa06f0301 / 0303 | internal stop / internal schedule (physical class 0x781dc9) | `_nv019341rm` / `_nv019339rm` | 1 / 3 | internal |
| 0xc36f0108 | kchannelCtrlCmdGpfifoGetWorkSubmitToken | `_nv039941rm` | 4 | 32 |
| 0xc36f0109 | GpfifoUpdateFaultMethodBuffer | `_nv039943rm` | 16 | - |
| 0xc36f010a | GpfifoSetWorkSubmitTokenNotifIndex | `_nv039942rm` | 4 | - |
| 0x90670102 | kctxshareapiCtrlCmdSetTpcPartitionTable | `_nv040064rm` | 1026 | - |

The closed TSG class also exports 0xa06c0111 (`_nv039897rm`, 8 bytes), which the public table lacks. The UserModeApi export table was not parsed.

libcuda context creation in [C] (sequence 749-1067): 1 TSG + 1 context share + 8 channels (each 0xc3c0 and 0xc3b5; tokens 0x10-0x17), then TSG schedule; then 6 TSGs of 4 channels each carrying only 0xc3b5 (engines 0xb-0xf), each scheduled. Per channel: 0x3e allocs with map, 0xc36f alloc, 0x80170d on the device, engine objects with 0x906f0101, 0xc36f0108, and for compute channels 0x20801218 on the subdevice (returns 0xea7000).

## 6. Rust coverage

| Original | Rust | Oracle | State |
|---|---|---|---|
| `_nv027760rm` engine table, `_nv040255rm` | `mmu/engine_discovery.rs`, `mmu/engine_cache.rs` | `gv100-physical-topology-validation.json` | matches on the physical table |
| MC reset domain 4 (`_nv043611rm` path) | `fifo/reset.rs` | `native-fifo-reset-oracle.json` | matches; equals lines 140621-140630 |
| `_nv017752rm`, `_nv027874rm`, `_nv027982rm`, `_nv027979rm`, `_nv027660rm`, `_nv027665rm`, `_nv027667rm`, `_nv040227rm`, `_nv027729rm` | `fifo/init.rs` | `native-fifo-init-oracle.json` | leaves match; no composition into `_nv028308rm` |
| `_nv028300rm` and RAMFC leaves, `_nv027749rm`, `_nv027684rm`, `_nv040207rm`, `_nv040204rm`, `_nv040265rm` | `fifo.rs` | `native-fifo-oracle.json` | matches; the 3.5 table agrees word for word |
| `_nv028190rm`, `_nv028192rm`, `_nv028203rm` | `fifo/context.rs` | `gv100-fifo-context*-validation.json` | matches |
| `_nv028101rm`, `_nv028344rm`, `_nv040361rm` | `fifo/preempt.rs` | `gv100-runlist-preempt-validation.json` | matches |
| `_nv015986rm`, `_nv015990rm`, `_nv015998rm`.., `_nv027655rm`, `_nv028130rm` | `fifo/switch.rs`, `timeslice.rs`, `deadline.rs`, `lpwr*` | `gv100-fifo-*` reports | match; unused by any owner |
| runlist entry layout | `fifo.rs::single_channel_runlist` | header-derived vectors only | agrees with [T] entries |

Missing: `_nv028308rm` composition; `_nv027753rm` / `_nv027770rm` / `_nv027771rm` / `_nv027803rm` / `_nv027804rm` and the per-runlist owner behind `_nv028181rm`; `_nv028277rm`; runlist buffer allocation and the entry writers at `OBJFIFO+0x858`; `_nv028268rm` / `_nv028267rm`; `_nv019334rm` with `_nv027696rm`, `_nv027693rm`, `_nv028292rm`; physical channel ctor `_nv019338rm` / `_nv019368rm`; all API objects and controls of section 5; stall service `_nv028230rm` and children; KernelFifo PostLoad; teardown; FIFO-lite `_nv028064rm`; wiring of the 0x2000 clock-gating entries (0x26e0, 0x26ec) into FIFO load and unload.

## 7. Minimal checklist: one compute channel scheduled on the GR runlist

Inputs marked (b3) are this board's traced values.

| # | Step | Inputs | Success criterion |
|---|---|---|---|
| 1 | Preconditions: BAR2 bound, PMC host bit 8 set, engine table decoded, GR loaded with FECS running and a golden context | GR row: runlist 0, engine 0, PBDMA 0 (b3) | table has 16 records |
| 2 | Host reset and FIFO load, steps 2-13 of 3.2 in order | PBDMA count 14, 15 rows, ctxsw timeout 0x3fffff | every 0x2638 poll returns 0; 0x2630 ends at 0; 0x2a04 = 0x800f4240; 0x4012c+0x2000i = 0xf4240 |
| 3 | Two runlist buffers for runlist 0, zeroed | 0x20000 bytes each (b3) | - |
| 4 | Channel VA space with page directory; GPFIFO, pushbuffer and GR context mapped | PDB address | - |
| 5 | USERD: 512 bytes, zeroed, CPU-mapped | address and target | GP_GET = GP_PUT = 0 |
| 6 | Instance block (4 KiB, zeroed): 0x200/0x204 PDB, 0x208 limit, 0x2a0+16i sub-context table (unused: 1/1), 0x298/0x29c valid mask | PDB, VEID | read back through BAR2 |
| 7 | RAMFC in the order of 3.5, then USERD words 0x08/0x0c | GPFIFO VA and entry count, ChID, VEID, privilege | words equal 3.5 |
| 8 | GR commit: 0x210 = `(ctx_va & 0xfffff000) | 4`, 0x214 = `ctx_va >> 32`, 0xac `|= 0x10000` | context VA | 0xac = 0x30000 |
| 9 | Runlist: TSG header `0x80030001, 1, tsgid, 0` and channel entry | USERD and instance addresses, targets, ChID | - |
| 10 | Bind: W 0x800000+8c = `0x80000000 | target << 28 | inst >> 12` | - | - |
| 11 | Enable: R 0x800004+8c, W `| 0x400` | - | read back has bit 0 set (0x11000001 on b3) |
| 12 | TLB invalidate, then W 0x2270 = `buf >> 12 | target << 28`, W 0x2274 = `0 << 20 | 2` | alternate buffer | runlist event: 0x2100 bit 30 |
| 13 | Service: R 0x2100, R 0x2a00, W 0x2a00 (same value) | - | 0x2100 reads 0 |
| 14 | Submit: GPFIFO entry, USERD+0x8c = 1, W 0x810090 = ChID | - | USERD+0x88 reaches GP_PUT; 0x2100 bits 0, 8, 16, 29, 31 clear; 0x40108 = 0 |
| 15 | Teardown: disable (`| 0x800`), W 0x2634 = `0x01000000 | tsgid`, wait, resubmit runlist without the entries, W 0x800000+8c = 0 | - | engine status no longer shows the ChID |

Step 2 without the per-runlist owner is a deviation: the original submits each idle runlist twice (length 0) before preempting it.

## 8. Open questions

| # | Question | How to settle |
|---|---|---|
| 1 | Runlist buffer allocation: size, count, allocator and stage (0x20000 x 2 is inferred) | read `_nv028169rm`, `_nv028209rm`, `_nv028163rm`, `_nv027762rm` and the owner ctor `_nv006688rm` |
| 2 | Which buffer a submit uses and how entries are ordered with several TSGs | read `_nv015976rm`, `_nv015977rm`, `_nv055557rm` and the `OBJFIFO+0x858` methods +0x48/+0x50 (ctor near `_nv027767rm`) |
| 3 | Does a single TSG need the software scheduler (PTIMER deadline) or only the hardware timeslice in the header | read `_nv028021rm` registration and the +0x50 add path of the owner; the transcript has 6 PTIMER alarm-register writes (0x9420-0x9428) after line 177800, not yet attributed |
| 4 | Normal-path order inside `kchannelConstruct_IMPL` and the internal class or control ids it sends | read `_nv039920rm` at [A] around its `_nv054734rm` and `_nv054100rm` calls; compare with public `kernel_channel.c` |
| 5 | USERD for user channels: target and address fields when the client supplies system memory; role of the preallocated block and 0x2254 | read `_nv040366rm`, `_nv040415rm`, `_nv040419rm`; capture a 0xc36f alloc payload (368 bytes) with the ioctl tool |
| 6 | Invalid sub-context entries are written 1/1; is the high word 1 required | read `_nv040832rm` at [A] (the store may be a mis-decoded immediate) |
| 7 | Which call writes 0x26e0 and which 0x26ec, and the condition on `(*(GPU+0x22c8)+0x11d8)+0x183` that guards slot +0x118 (the unload value 0x1fffe is the same table's second column) | read `_nv030976rm` and the GPU+0x5c8 target against `gpu/clock_gating.rs` |
| 8 | Owner of 0x244018.. and 0x24a124 (not FIFO by slot evidence) | callers of `_nv019298rm` through class vtables (ordinals 70-75) |
| 9 | Wait after 0x2634: which registers end the preempt wait (transcript shows PBDMA and engine status reads, not 0x2634) | read `_nv040364rm`, `_nv028338rm`, `_nv027712rm` |
| 10 | Does libcuda block on the 0x79 events (non-stall delivery needed) | decode the 0x79 alloc payloads in the capture (notify index), and run the workload with `CUDA_DEVICE_SCHEDULE` variants under strace |
| 11 | Meaning of 0x2528 and of bit 31 of 0x2100 on GV100 | `reports/native-fifo-gv100-dev-fifo.ref.txt`; read `_nv026827rm` |
| 12 | `_nv028307rm` registrations for columns 0xb/0xc with ids 0xd, 0x38, 0x39, 0x26, 0x1d, 0x1c | read `_nv019141rm`, `_nv019282rm` and the GPU+0x22c8 child at +0x11d8 |
| 13 | UserModeApi export table and the mmap path of 0x810000 | parse the export info behind `_nv005654rm`; read `_nv059710rm` |

## FIFO load verification (2026-11-19)

Work for bring-up level 6. Evidence tags as above; [E] here means original instructions executed by `tools/check_gpu_fifo_load_binary.py` (whole object relocated, binder-selected tables, state built by the original constructors and InitLocked) unless another harness is named. REA `procedure_assembly` was read for `_nv028025rm` and `_nv027753rm`; `objdump` for the `_nv000790rm` store below.

### What was settled

| Item | Finding | Evidence |
|---|---|---|
| Load sequence | `_nv028309rm`: timeout start (`_nv059509rm`, default interval, never checked), `_nv028308rm`, then `+0x780` on success or one message (0xea7c382, 0x1660000). Fed the traced read values, the original instructions produce transcript lines 140621-140933 access for access; line 140934 is `KernelFifo+0x208` `_nv040417rm(gpu, fifo, 1, 0)` called by `_nv028064rm` after the class Load slot (+0x118, flags 0). 314 of 314 accesses equal. | [E]+[T] |
| Step order in `_nv028025rm` | +0x660, +0x668, +0x1d8, +0x1d0, +0x128, +0x540, then +0x118 only when the GPU+0x22c8 object has its +0x11d8 child with byte 0x183 clear, then +0x150, +0x140 | [A] |
| 0x26e0 / 0x26ec (section 3.2 row 8, open question 7) | Both come from +0x118 `_nv027681rm`: `_nv030976rm(gpu, 0x2000)` writes 0x26e0 = 0xc242 (feature 7 query and record around it), the function at GPU+0x5c8 `_nv030977rm` writes 0x26ec = 0 (feature 0x13). +0x128 `_nv027662rm` -> `_nv030171rm` only applies the GPU object's override table (GPU+0x6a38/0x6a40) to registers 0x2000..0x3fff and writes nothing when it is empty. | [E] |
| MIGManager +0x168 | `_nv046163rm`, empty on GV100; called when GPU+0x1fc0 is set | [E] |
| Reset | `_nv043611rm(gpu, mc, 4, 0)` builds a 0xb3-bit list with bit 4 and calls OBJMC+0x130: the partial branch of `_nv043609rm` (PCI command bit 2 off, PMC bit 8 off, 2 us, timer +0x180 with 0, PMC restored, 2 us, command restored, bus +0x220) | [E]; `gpu/mc_reset.rs` |
| `_nv027753rm` | status 0x1f for a timeout with bit 31 set, or enabled with value 0; value gets bit 31 when enabled; `_nv027770rm`, W 0x2a0c, `_nv027803rm` | [A]+[E] |
| Row loop | KernelFifo+0x33c rows (15 on the V100; +0x338 = 13 runlists, +0x2f0 = 14 PBDMAs). Per row: R 0x3080 + 4 * first PBDMA word, R 0x2640 + 8 * FIFO tag (the busy bit, bit 31, is ignored because the caller's flag is 1), +0x2d8 disable under the LPWR reference, timeout start with OBJFIFO+0x810, `_nv028181rm` | [E] |
| Double submit (open question 2) | The owner's vtable +0x88 is `_nv004422rm` -> `_nv055557rm`: `_nv015976rm` submits the current buffer (record +0x80[+0x490]) with length 0, `_nv015977rm` submits it again with the entry count at +0x4f8 (0 after InitLocked; +0x50c is 1, +0x500 and +0x504 are 0). Each submit is `_nv028192rm` (count check, LPWR reference, `_nv028190rm`, write-combine flush, `_nv028203rm`). The load always uses the first buffer of the pair. | [E] |
| Preempt | W 0x2638 = 1 << runlist; poll: R 0x2638, timeout check line 0x3e1, `_nv049819rm`, `_nv037737rm(gpu, GPU+0x2110, 0, 0)`; an executed 0x65 gives status 3, which `_nv028181rm` drops when GPU+0x917, +0x918 or +0x926 is set | [E] |
| Failure chain | status 3 from a wait: messages a15, ce1, 4b8, 10a3 with `_nv046747rm`, then 1660000; OBJFIFO+0x80d is not restored. A runlist without an owner: 53d (assert), 4ba, status 0x1f, same chain. No OBJMC: 0x56 with 1057. | [E] |
| LPWR reference | `_nv027655rm` takes PMU mutex 6 only when the Lpwr child at +0x11c0 has bit 2 of +0xe0, or bit 0 with bit 1 of +0x130, and Lpwr+0x271 and OBJFIFO+0x838 allow. 20 attempts on status 99; on failure engines 0 and 2 are disabled (`_nv042848rm`). The transcript shows no mutex access in the load, so the mask was 0 then. | [E]; mask value [T] |
| OBJFIFO constructor fields | `_nv027761rm`: +0x808 = 0x3fffff, +0x80c = 1, +0x80d = 0, +0x810 = GPU+0x1e0c, +0x814 = 0 without keys; `RmEngineContextSwitchTimeoutUs` gives value & 0x7fffffff, enable = value != 0, +0x80d = bit 31; GPU+0x1e28 bit 29 replaces the value by (low 24 bits) * 1000 | [E] rows C |
| GPU+0x911 | `_nv000790rm` stores 0x0101 at GPU+0x911 right after `_nv031492rm`, before any stage (`mov %r14w,0x911(%r15)` at +0x891; osinit.c:807). It selects 0x2140 = 0x7fffffff and 0x2528 = 0x80000000 in `_nv027874rm`. | [A]+[S] |
| Unload (section 3.8 tail) | `_nv028312rm` -> `_nv028311rm` with flags 0: +0x120 `_nv027819rm` -> `_nv030368rm(gpu, 0x2000, 1)` writes 0x26ec = 0x1fffe; +0x1c8 `_nv028265rm` reads 0x2100, starts a timeout, calls +0x190 `_nv028230rm` (R 0x2140; bits 0, 16, 24: detail read, W1C, message; +0x188 bit 23; +0x130 returns 0; bit 30: +0x688 `_nv028258rm`; +0x170 empty) and reads 0x2100 again; +0x6b8 `_nv027774rm` writes 0x2140 = 0 and 0x2528 = 0; GPU+0x99f = 0. `_nv028258rm` reads 0x2a00, calls `_nv028263rm` per set bit (status 0x1f for a runlist >= 13 or without owner, which skips the acknowledge) and writes the value back. The owners' function at vtable +0xb8 is the empty `_nv055525rm`. With 0x2100 = 0x40000000, 0x2140 = 0x61810101 and 0x2a00 = 0x1fff this is transcript lines 141005-141012; line 141004 (W 0x2254 = 0) is `KernelFifo+0x208(gpu, fifo, 0, 0)` in `_nv028321rm`. | [E]+[T] |

### Runlist buffers (open question 1)

| Item | Finding | Evidence |
|---|---|---|
| Stage and allocator | OBJFIFO InitLocked: `_nv028307rm` -> `_nv028306rm` -> `_nv028169rm` -> `_nv055508rm` creates one owner per runlist in the engine table order of each runlist's first engine (`_nv055507rm`, object creation `_nv006057rm`, owner initialization through vtable +0x30) and each owner allocates its record with `_nv015974rm` -> `_nv040400rm` (public `kfifoRunlistAllocBuffers`): two descriptors, `_nv043694rm` then `_nv043691rm` | [E] |
| Request | 26 requests on the V100, each 0x20000 bytes, alignment 0x1000, address space 2 (framebuffer), contiguous, descriptor tag 0x86. Size is `_nv040339rm`: (channels + channels) * 16 with the channel count of the channel-id manager (register 0x2008 = 0x1000); alignment 1 << KernelFifo+0x200 (12) | [E] rows B |
| Not written | InitLocked and the load do not map or fill the buffers; a submit of length 0 only writes 0x2270/0x2274 | [E] (no fill or mapping call reached) |
| The `_nv015969rm` / `_nv055548rm` path | Describes buffers at given addresses from 0x40-byte pairs: the receiving side of `NV2080_CTRL_CMD_INTERNAL_FIFO_PROMOTE_RUNLIST_BUFFERS` (MIG partitioning), not used at first open | [D]+[S] |
| Placement | On the original heap code (`tools/check_gpu_memory_placement_binary.py`, last 281 rows) the requests after the BAR2 test page release, in this order, give the traced addresses: WPR primary 0xe0000/0x20000 -> 0x7fde80000; WPR shadow, same request with descriptor flag 4 -> 0x7fdda0000; PMU surface 0x207a00 bytes with the 4 KiB page size -> 0x7fdb98000; 26 runlist buffers -> 0x7fdb70000 - 0x20000 * n. The first buffer is aligned down to 64 KiB, which leaves 0x7fdb90000..0x7fdb97fff free: the gap the later channel instance blocks 0x7fdb96000 and 0x7fdb90000 come from. `mmu/placement.rs::fifo_init` reproduces it. | [E] heap; request list below |
| WPR primary and shadow | OBJACR InitLocked `_nv016955rm` -> +0x120 `_nv016953rm`: primary (tag 0x16) and, with OBJACR+0x386 (GV100 property 1), shadow (tag 0x17, flags 4); no third descriptor because OBJACR+0x529 is not set by the property initializer | [D]; `reports/gpu-acr-region-allocate-oracle.json` [E] for the body |
| PMU surface | The PMU InitLocked `_nv051858rm` calls `_nv052601rm` for the object at PMU+0xf08: descriptor of its +0x50 bytes, flags 4, `_nv043765rm(desc, 1, 0x1000)` (4 KiB pages), tag 0xe. The size 0x207a00 is read from the PMU argument block the original writes to DMEM 0xffd0 (transcript 147435-147446: word 7 = 0x4000000, word 9 = 0x20207a00, taken as address and size with a DMA index in the top byte). The producer of that size was not executed. | [D]; size [T]+[I] |
| Earlier requests that would not show | Any request of at most 0x1f000 bytes made between the test page and the runlist buffers lands in 0x7fdf60000..0x7fdf7efff above the WPR primary and leaves the addresses above unchanged. At the early load one 4 KiB page of that hole was in use (the first instance-memory pages of the utility channel start at 0x7fdf7d000). Its owner was not identified. | [T]+[I] |
| Not examined | InitLocked bodies between KernelBus and OBJFIFO that reach a descriptor allocation statically: OBJFBFLCN `_nv027306rm`, OBJLSFM `_nv043236rm` -> `_nv028614rm` (framebuffer only with Falcon+0x3bd and +0x3a7 and OBJACR+0x37b clear), PMU `_nv052570rm`, GCX `_nv029250rm`, KernelCE `_nv039829rm`/`_nv039830rm` (one 16-byte framebuffer request each when taken), and the InitUnlocked bodies of OBJMSENC and OBJSEC2. Their address spaces and conditions were read from pseudocode only; calls through other objects' tables were not followed. The traced addresses leave room for them only inside the 0x1f000 hole. | [D] |

### Rust

`fifo/load.rs` (`load`, `unload`, `config`, `set_bar1_userd_base`, `runlist_buffer_bytes`) composes `gpu/mc_reset.rs`, `fifo/init.rs`, `gpu/clock_gating.rs`, `fifo/lpwr.rs` and `fifo/context.rs`. Oracle `target/gpu-stage/original-fifo-load.txt`: 823 rows (1 table, 339 loads of which 29 end with a non-zero status, 7 buffer requests, 14 constructor cases, 36 `_nv040417rm` cases, 426 unloads). Ignored tests `fifo::load::tests::compare_original_fifo_load` and `traced_read_values_reproduce_the_physical_transcript` pass; the second reproduces lines 140621-140934 with the bus function supplied by `gpu/bus_stage.rs`. Details in `reports/gpu-fifo-load-validation.json`.

Differences kept on purpose: a buffer address of 2^40 or more is refused (`fifo/context.rs`), where the original writes the low 28 bits of the page number; a restricted runlist (GPU+0x52f3 with an entry in the tree at KernelFifo+0x428) and an owner record with a non-zero word at +0x504 are refused as not implemented; the unload refuses flag bit 0 and the pending bits 8, 29 and 31.

### Corrections to the text above

* Section 3.2 row 8: `_nv027662rm` does not write 0x26e0; both writes belong to +0x118.
* Section 3.2 row 10a: the busy check `_nv027871rm` and the scheduling switch are separate; the switch is `+0x2d8` and comes after both status reads.
* Section 3.4 "Buffers": the size and count are no longer inferred, and the allocation is in InitLocked.
* The trace artifact of immediate stores with a SIB byte does not touch these lines: no value in 140621-141012 is 0x24 or equal to its own displacement.
* Section 3.2 row 10a: the preempt wait `_nv028344rm` (0x66b33d0) is a `while (true)` loop with no poll count. It leaves only when the runlist's bit of 0x2638 reads clear (returns 0) or when `_nv059505rm` returns 0x65 at line 0x3e1 (logs 0x3e3, returns 3). Between two polls it calls `_nv049819rm` and then `_nv037737rm(gpu, GPU+2110, 0, 0)`, whose return type is void, so no service outcome can end the wait. `_nv037737rm` (0x690b640) saves and restores the interrupt state with `_nv031390rm`/`_nv031482rm` and reaches the ISR `_nv037739rm` only when `_nv030927rm` is non-zero, GPU+0x915 is set and GPU+0x918 is clear (its outer guard also needs GPU+0x52f1 or GPU+0x52f3 and GPU+0xcac != 0x20); the ISR walks the vector at Intr+0x430. In the early load no interrupt object exists, so the service has no effect and the wait is bounded only by the thread timeout. Settled (REA Ghidra, issues #179).

### Still open

* The size of the PMU surface from the PMU object rather than from the transcript, and the owner of the one page in the hole above the WPR.
* What sets +0xe0 of the Lpwr child, i.e. from when the scheduling switch takes the PMU mutex.
