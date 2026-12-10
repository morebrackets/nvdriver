# Graphics / compute engine dossier (OBJGR, KernelGraphics, GraphicsManager, FECS/GPCCS, GR contexts, golden context)

Target: `nv-kernel.o_binary` 580.178.04 (SHA-256 5269a23f...6f4b), GV100 (chip HAL 0x23, RM HAL 2).
Machine-readable companion: `analysis/closed-driver-580/graphics.json`.

Evidence classes used below:

| Tag | Meaning here |
|---|---|
| [A] | Instructions read with `objdump -dr --disassemble=<sym>` on the target file (same tool REA's `inspect_with_objdump` runs) or REA `read_bytes` |
| [D] | Ghidra pseudocode only (`decompiled/kernel-rm-all`), not confirmed at instruction level |
| [S] | Public 580.178.04 source; the match method is stated per item |
| [T] | Physical register transcript `target/trace/b3-bar0.txt` (line numbers are file lines) |
| [E] | Existing repo oracle / validation report |
| [I] | Inference. Register and method names taken from public nouveau/nvgpu knowledge are [I]; they were not checked against a file in this tree |

A `[T+E]` list match means: the netlist region decoded from `analysis/gr-580/gv100-netlist.bin` (independently inflated, `reports/gv100-gr-netlist.json`) equals the transcript's write sequence entry for entry.

## 1. Purpose and scope

The physical graphics engine object `Graphics` (class id 0xd334df, engine tag `0xd334df00 | instance`) owns PGRAPH, the FECS and GPCCS context-switch Falcons, the netlist, the golden context image and the per-channel GR context initialisation. `KernelGraphics` (0xea3fa9) is the shared-source front end: static info cache, context-buffer allocation and mapping, RM API objects. `GraphicsManager` (0x2f465a) / `KernelGraphicsManager` (0xd22179) hold GR instance routing and floorsweeping masks. Scope: everything a GV100 needs between "FECS/GPCCS images authenticated in WPR" and "a compute channel executes a kernel".

## 2. Objects and state

### 2.1 Where they hang

| Object | Location | Evidence |
|---|---|---|
| GraphicsManager | `GPU+0x1fb8` (read first in every Graphics stage body) | [D] `_nv033667rm`, `_nv033663rm`, `_nv033665rm` |
| KernelGraphicsManager | `GPU+0x1fd0` | [E] `reports/native-gr-context-discovery.json` |
| KernelMIGManager | `GPU+0x1fc8` (`_nv041838rm` = MIG-in-use test) | [D] |
| KernelGraphics[i] | `GPU+0x2018 + 8*i`, i < 8 | [D] `_nv033298rm`, `_nv033210rm` |
| Graphics[i] | returned by `_nv000333rm(gpu)` (GPU_GET_GR); instance at `Graphics+0x1600` | [D] |
| MemorySystem | `GPU+0x1ec0`; MemoryManager `GPU+0x1ed0`; KernelGmmu `GPU+0x1f88`/`0x1f90` | [D] |

### 2.2 Graphics fields (offsets from the Graphics object)

| Offset | Meaning | Evidence |
|---|---|---|
| +0x1c0..+0x1500 | HAL slot table, 633 GV100 bindings | [E] `reports/native-gr-hal-selection.json` |
| +0x1589, +0x158b, +0x159d | set in InitLocked from `GPU+0x541b` / `GPU+0x5419` | [D] `_nv033663rm` |
| +0x1591 | "loaded" byte, set at the end of `_nv033664rm` | [D], [E] `gpu/gr_load.rs` |
| +0x1593 | set around the ZBC table call in init | [D] `_nv033298rm` |
| +0x1595, +0x15ab | skip `_nv033468rm` at Load when either is set (0x15ab = registry `RMSkipGrResetForInstSys`) | [D] `_nv033664rm`, `_nv031719rm` |
| +0x15a2 | set at end of `_nv033662rm`; gates slot +0x10b0 in init | [D] |
| +0x15a3 | registry `RMForceGrUcodeLoad` | [D] `_nv031719rm` |
| +0x15b1/+0x15b2/+0x15b3 | enable FECS methods 0xd / 0xf / 0xe after the watchdog method | [D] `_nv033346rm` |
| +0x15d3, +0x15e5 | gate slots +0x1428 / +0x1438 (both empty on GV100) | [D], [E] |
| +0x15e8 | FECS Falcon object (class tag `0x5ee8dc00 | inst`); byte +0x1f8 of it = "FECS ready" | [D] `_nv031719rm`, `_nv027644rm` |
| +0x15f0 | GPCCS Falcon object (`0x4781e800 | inst`) | [D] `_nv031719rm` |
| +0x15f8 | parent of the GR info block; `_nv029329rm(Graphics+0x15f8, 0x18)` returns it (called "GRinfo" below) | [D] everywhere |
| +0x1600 | GR instance index | [D] |
| +0x1604 | 1, or 8 when `GPU+0x541b` | [D] `_nv033663rm` |
| +0x160c..+0x160f | class-family enables used to filter method init: 0x160c = 3D family (also enables 3D-only exception writes and buffer sizes), 0x160d, 0x160e, 0x160f others; cleared when `GRinfo+0x548 == 0` | [D] `_nv033275rm`, `_nv033662rm`, `_nv041186rm` |
| +0x1610 / +0x1618 | override list pointer / count (12-byte entries, type in bits 31:28 of word 0; type 1 = masked register write) applied during golden creation | [D] `_nv033275rm` |
| +0x1620 | 0 in InitLocked, 1 after Load | [D] |
| +0x162c | timeout: `GPU+0x1e18 * 1000000` unless `GPU+0x90e` | [D] `_nv033663rm` |
| +0x1658, +0x1758 | two clock-gating table sets | [D], [E] `gpu/clock_gating.rs` |
| +0x17a8 | PGRAPH register-access object: vtable +0x28 read32, +0x40 write32 | [D], [E] |
| +0x16a8 | register-range filter object (vtable +0x50) used by the override lists | [D] |

### 2.3 GRinfo block (`_nv029329rm(Graphics+0x15f8, 0x18)`)

| Offset | Meaning | Evidence |
|---|---|---|
| +0x00 | 1 after InitLocked (`_nv033662rm`); tested as "FECS/ctxsw firmware present" by size queries | [D] |
| +0x04 | 0 after InitLocked; tested together with +0x12c | [D] |
| +0x18, +0x28, +0x2c, +0x40, +0x48, +0x4c, +0x50 | geometry inputs to the computed buffer sizes (see 3.5) | [D] `_nv031821rm`, `_nv031822rm` |
| +0x68 / +0x70 | sw bundle init list pointer / count (8-byte addr,data) | [D] `_nv033275rm`, [T+E] |
| +0x98 / +0xa0 | sw method init list pointer / count (8-byte) | [D], [T+E] |
| +0x180 / +0x188 | sw ctx load list pointer / count (12-byte addr,index,data) | [D], [T+E] |
| +0x1f0 / +0x1f8 | sw non-ctx load list pointer / count (8-byte) | [D] `_nv033396rm`, [T+E] |
| +0x12c | golden image valid (byte) | [D] `_nv031604rm` |
| +0x130 | CPU pointer of the mapped golden image | [D] `_nv033210rm` |
| +0x138 | golden image memory descriptor | [D] `_nv033210rm` |
| +0x154 .. +0x178 | 10 context buffer sizes, indexed by `GR_CTX_BUFFER` (MAIN, ZCULL, PM, PREEMPT, SPILL, BETA_CB, PAGEPOOL, RTV_CB, PATCH, SETUP); +0x154 doubles as "sizes discovered" and as the golden image size | [D] `_nv033633rm`; enum order [S] `kernel_graphics_context_buffers.h` |
| +0x4f0 | sum from slot +0x1290 results and GPC count | [D] `_nv033633rm` |
| +0x528 | mask applied to 0x400610 when non-zero | [D] `_nv033298rm` |
| +0x570 | per-GPC records, stride 0x1f0; per-TPC records behind +0x1e8, stride 0x270 | [D] `_nv033298rm` |
| +0x5f0 / +0x5f4 | data of the two extra 2D-class methods appended after method init (`0x8d04902d`, `0x8d05902d`); built in `_nv033662rm` | [D] |
| +0x604 | 0x10 | [D] `_nv033662rm` |

### 2.4 Netlist record (126,472 bytes, 38 regions)

Container record → `Graphics+0x12b8` → `_nv032830rm` → descriptor at 0x1148528 → `_nv017879rm` inflate (in `_nv033300rm`, the InitLocked child) → `_nv032983rm` first-match lookup [E] `reports/gv100-gr-netlist.json`, `reports/gr-netlist-validation.json`. Region names are the nvgpu netlist ids [I], backed by two whole-file matches with linux-firmware [E] and by the transcript matches [T+E].

| id | bytes | entries | name [I] | applied by | transcript |
|---|---|---|---|---|---|
| 0 / 1 | 4,940 / 29,251 | - | FECS data / code | LSFM/ACR WPR image (`gpu/gr_images.rs`) | WPR, not BAR0 |
| 2 / 3 | 2,372 / 14,592 | - | GPCCS data / code | same | same |
| 4 | 7,664 | 958 av | sw_bundle_init (= `gv100/gr/sw_bundle_init.bin` [E]) | `_nv033275rm` loop over GRinfo+0x68 | 170713-172853, exact [T+E] |
| 5 | 9,768 | 814 aiv | sw_ctx_load | `_nv033275rm` loop over GRinfo+0x180 | 169548-170362, exact [T+E] |
| 6 | 2,704 | 338 av | sw_non_ctx_load | slot +0xce0 `_nv033396rm` | 156740-157083, exact [T+E] |
| 7 | 12,296 | 1,537 av | sw_method_init (= `sw_method_init.bin` [E]) | `_nv033275rm` loop over GRinfo+0x98 | 175575-177347 region, exact for all 1,537 [T+E] |
| 28 | 176 | 22 av | sw_veid_bundle_init | slot +0x1148 `_nv033228rm` | 172861-175557, exact as 21 entries x 64 VEIDs + last entry once [T+E] |
| 8-14, 19-27, 29-33, 52-55 | - | - | ctxsw register lists (sys, gpc, tpc, zcull, pm, ppc, etpc, perf) [I] | not written to registers in the transcript; consumers not traced | - |
| 15 / 16 / 17 / 18 | 4 each | - | 0 / 4 / 0 / 0x18 (major version, buffer size, reg base index, netlist number [I]) | - | - |

Application rules confirmed by the transcript:

| List | Rule | Evidence |
|---|---|---|
| non-ctx load | `write32(addr, data)` in order; each entry may be skipped by filter `_nv033236rm` when slot +0xc78 returns 0 | [D] `_nv033396rm`; no skip seen [T] |
| ctx load | `write32(addr, data)`, index ignored (all 814 indexes are 0) | [D], [T+E] |
| bundle | `0x400208 = 0x80000000` first; write `0x400204 = data` only when data differs from the previous entry; `0x400200 = addr`; if `(u16)addr == 0xe100` then full GR idle wait (`_nv033729rm`), else poll `0x400700` bit 2 until clear; `0x400208 = 0` at the end | [D] `_nv033275rm`; data elision and both polls visible [T] |
| veid bundle | for each entry except the last: 64 writes `0x400200 = addr | (veid << 20)`, veid 0..63, data written once; last entry (`0x1e100`, data 0x2000001) written once | [T+E]; body `_nv033228rm` not read |
| method init | per entry, class type from `_nv041172rm((u16)addr)` selects enable byte Graphics+0x160c..0x160f; `0x40448c = data` only when changed; `0x404488 = addr | 0x80000000` | [D] `_nv033275rm`; all 1,537 written on this board [T+E] |

## 3. Control flow for a GV100

Stage dispatch (wrapper → class body) is from `reports/gpu-stage-engine-worklist.json` [E]. Every Graphics stage body starts by returning 0 when the GraphicsManager's instance mask (`*(GRMgr+0x2b0)+0x25c`) has this instance's bit, and brackets its work with GR-instance select/restore `_nv034063rm`/`_nv034062rm` when the instance is non-zero or MIG is in use [D].

### 3.1 Stage table

| Stage | Wrapper → body | Public name | Content | Evidence |
|---|---|---|---|---|
| GraphicsManager construct | `_nv003636rm` → `_nv033946rm` | closed | allocates 0x260-byte and 0x14-byte state, calls slot +0x100 | [D] call list only |
| GraphicsManager InitLocked | `_nv003637rm` → `_nv034082rm` | closed | registry (`RMDebugSetSMCMode`, `RmVgpcSkyline`, ...); slot +0x270 | [D] call list only |
| GraphicsManager PostLoad | `_nv003638rm` → `_nv034083rm` | closed | slot +0x280, `_nv037165rm`, `_nv041842rm` | [D] call list only |
| Graphics construct | `_nv003640rm` → `_nv031719rm` | closed | stores instance at +0x1600; slot +0x1040; creates FECS Falcon (`_nv006485rm`, `_nv027357rm`) at +0x15e8 and GPCCS Falcon (`_nv006495rm`, `_nv029624rm`) at +0x15f0; slot +0xa40; registry keys `RMSchMicroSched`, `RmOverrideUprocEngineArch`, `RMForceGrUcodeLoad`, `RMSkipGrResetForInstSys`, `RmDisableWar1758527`, `RmInternalDTDOverride`, `RMDisableWAR2061688`, `RMOverrideSmSpeedSelect[1]`, `RMAttributeCbTimesliceMode`, `RmEnableWar2702359`, `RmWar2702359PickUgpu` | [D] |
| Graphics PreInitLocked | `_nv003645rm` → `_nv033667rm` | closed | `_nv031779rm` on both gating tables when `Graphics+0x1858 != 0`; `_nv031723rm`, `_nv031724rm` (table construction); if slot +0xd10 (`_nv033245rm`) returns true then slot +0x1348; `_nv033505rm` clock-gating loads (37610-37712) | [D]; clock gating [E] `reports/gpu-clock-gating-validation.json`, [T] |
| KernelGraphics construct | `_nv003842rm` → `_nv041005rm` | `kgraphicsConstructEngine_IMPL` | registry overrides, FECS trace state, private data | [S] by stage slot; body not compared |
| Graphics InitLocked | `_nv003642rm` → `_nv033663rm` | closed | see 3.2 | [D] |
| KernelGraphics InitLocked | `_nv003845rm` → `_nv041066rm` | `kgraphicsStateInitLocked_IMPL` | class DB check, allocates `pGlobalCtxBuffers` | [S] by stage slot |
| Graphics Load | `_nv003643rm` → `_nv033665rm` → `_nv033664rm` → `_nv033298rm` | closed | see 3.3 | [D], [T], parent [E] |
| KernelGraphics Load | `_nv003846rm` → `_nv041067rm` | `kgraphicsStateLoad_IMPL` | FECS trace buffer map/reset if consumers; registers `_kgraphicsPostSchedulingEnableHandler` (a no-op on a non-GSP build) | [S] by stage slot |
| KernelGraphics PostLoad | `_nv003847rm` → `_nv041068rm` | `kgraphicsStatePostLoad_IMPL` | slot +0x150 `kgraphicsLoadStaticInfo(…, 0xffffffff)`, then slot +0x148 (global ctx buffers / FECS event buffer) under the public condition | [D] matches [S] line for line (two HAL calls, same condition shape) |
| Graphics PreUnload/Unload/PostUnload/Destroy | `_nv033668rm`, `_nv033671rm` (→ `_nv033670rm`), `_nv033666rm`, `_nv033661rm` | closed | not studied | - |

### 3.2 Graphics InitLocked `_nv033663rm` [D]

1. `Graphics+0x1620 = 0`.
2. `_nv033300rm`: netlist selection through slots +0x12a0..+0x1300 and inflate (`_nv017879rm`); region catalog as in `gpu/gr_netlist.rs` [E].
3. Flags from `GPU+0x541b` / `GPU+0x5419` (2.2).
4. `_nv033662rm`: `GRinfo+0x604 = 0x10`; slot +0xbe0; slot +0xd10 selects `_nv033468rm` + slot +0x1348, or slot +0x1430; slot +0x14e0; `_nv033193rm` (allocates per-GPC/TPC/PPC geometry tables from slots +0xc78, +0xc90, +0xcb8, +0xcc0, +0xcd8, +0x828, +0x11c0); clock-gating table construction again; **`0x400100 = 0xffffffff`**; slot +0x1348; GraphicsManager slot +0x130; clears the class enables when `GRinfo+0x548 == 0`; slot +0xce8(…,1); if GPC count != 0: slot +0xb18 and `_nv046055rm`; `GRinfo[0] = 1`, `GRinfo[4] = 0`; builds `GRinfo+0x5f0/+0x5f4`; `Graphics+0x15a2 = 1`. Return 0x1e is tolerated (sets `Graphics+0x50 = 1`).
5. `Graphics+0x162c` timeout; registers callback `_nv013580rm` (`_nv046906rm(gpu, GPU+0x22f8, _nv013580rm, 3, 10, gr)`); `_nv019166rm` on the FIFO object with the GR engine tag.

Transcript: these accesses fall in the 18.5 s Init interval with 1,065,268 lost events (lines 138651-138667), so no register of this body is visible [T]. The single known write is `0x400100 = 0xffffffff` [D].

### 3.3 Graphics Load

`_nv033665rm`: `_nv059509rm(GPU+0x1e08, &timeout, 0, 0)`, `_nv033664rm(gpu, gr, &timeout, flags)`, `Graphics+0x1620 = 1` [D].

`_nv033664rm` (reproduced as a parent in `gpu/gr_load.rs`, 576 cases [E]): `0x400500 &= ~1`; `_nv033468rm` if `flags & 4` and neither +0x15ab nor +0x1595; `_nv033298rm(gpu, gr, &timeout, 1)`; `_nv027641rm(gpu, FECS obj)`; if slot +0xc78 (GPC count) != 0 then GPCCS object slot +0x80; `_nv033505rm`; slots +0x1428/+0x1438 (empty); `+0x1591 = 1`.

`_nv033298rm` step by step. Slot bodies are from `reports/native-gr-hal-selection.json` [E]; "empty" = classified stub in `reports/gv100-hal-stub-bodies.json` or a 5-byte `ret` body.

| # | Step | Body | Register effect in the transcript |
|---|---|---|---|
| 1 | slot +0xef8 → count used for step 16 | `_nv033078rm` (2 unless `GPU+0x90e` paths) | - |
| 2 | slot +0x1350 | `_nv033522rm` empty | - |
| 3 | `_nv033207rm` GPC MMU setup | broadcast GPC `+0x880 = mask & MemorySystem(+0xa78)()`, slots +0xe70 `_nv033204rm`, +0xe78 empty, `+0x894 = 0` | 156723-156725: `0x418880=1`, `0x418890=0`, `0x418894=0` |
| 4 | MemorySystem slot +0xaf0 | (FB dossier; `_nv046031rm` holds 0x1facc8) | 156726-156735: `0x100cc8/0x100ccc/0x100cc4` rewritten and mirrored to `0x1facc8/0x1faccc/0x1facc4` |
| 5 | if GPC count: GPC `+0x8b4`, `+0x8b8` from the two KernelGmmu buffers (`KernelGmmu+0x410`, `+0x408`): `(phys >> 12) << 4 | flags` | inline | 156736-156737: `0x4188b4=0x7fdf800`, `0x4188b8=0x7fdf900` |
| 6 | slot +0xe88 with size of `KernelGmmu+0x410` | `_nv033559rm`: `0x4188b0` bits 18:17 = 0/1/2 for 4K/64K/128K | 156738-156739: `0x4188b0 = 0x20000` |
| 7 | slot +0xce0 | `_nv033396rm` sw_non_ctx_load | 156740-157083 (338 writes, includes interrupt/exception enable defaults `0x400080..0x400148`, `0x404000`) |
| 8 | slot +0x10c0 | `_nv033629rm` (override pairs from `_nv000194rm`) | none seen |
| 9 | (param 4 set) `_nv033729rm` = `grWaitIdle_GM107` (string in body) | - | reads `0x400700`, FIFO engine status, `0x409b00`, `0x200` |
| 10 | KernelGraphics slot +0x198 (…,0) | not resolved | - |
| 11 | slot +0xc20 | `_nv033278rm`: `_nv033609rm`, `_nv033643rm`, slots +0xfb8 `_nv033291rm`, +0xfc0 `_nv033281rm`, +0xfd8 `_nv033393rm` | 157084-157127: `0x409044=0`, `0x503018|=1`, tile map `0x418980..0x418994`, per-GPC `+0x914/+0x910/+0x918` (TPC counts 7,7,7,6,7,6; total 0x28), `0x41bfd4=0x33334`, `0x4188ac` ← `0x100800`, `0x41833c` ← `0x100804`, `0x408850`, `0x408958`, `0x4181d0=0x777777` |
| 12 | `_nv051499rm` if `GPU+0x22e8` | - | - |
| 13 | `0x400500 = 0x10001` | inline | 157128 |
| 14 | only when FECS is already running (`FECSobj+0x1f8`): `GRinfo+0x154 = 0`, `_nv033633rm` | see 3.4 | not taken at first Load [T] |
| 15 | `0x400100 = 0xffffffff`, `0x40013c = 0xffffffff`, `0x400124 = 2` if `GPU+0x911` | inline | 157129-157131 |
| 16 | slot +0xbf0 | `_nv032221rm`: `0x409c24 = 0xe0002` | 157132 |
| 17 | slot +0xf48 | `_nv032226rm` (+0xf50 when 3D enabled, then `_nv032225rm`) | 157133-157142: `0x40584c`, `0x404000/0x404600/0x408030/0x406018/0x404490/0x405840 = 0xc0000000`, `0x407020 = 0x40000000`, `0x405844 = 0xffffff` |
| 18 | slots +0x750, +0x770, +0x648, +0x7c0, +0x7d0, +0x7d8, +0x7e0, +0x7f8..+0x810 | `_nv031926rm`, `_nv031920rm`, `_nv031922rm`, `_nv031915rm`, `_nv031918rm`; others empty | 157143-157269: `0x419b54=0xff`, `0x419b68=3`, `0x419e20=3`, each followed by 40 per-TPC reads |
| 19 | `_nv032397rm` | not read | 157270-157287: PPC `+0x38 = 0xc0000000` x18 (attribution by position [I]) |
| 20 | per GPC g < slot +0xc78 (6): if 3D enabled and record non-zero: GPC `+0x420`, `+0x900`, `+0x824 = 0xc0000000`; GPC `+0x1028 = 0xc0000000`; per TPC t < `_nv033002rm(g)`: TPC `+0x508`, `+0x50c = 0xffffffff`; slot +0x9f0 empty; GPC `+0x84 = 0xc0000000`; slot +0x270 `_nv032403rm`; slot +0xbc8 `_nv033549rm` x count from step 1; then GPC `+0x2c90`, `+0x2c94 = 0xffffffff` | inline + bodies | 157288-157643, shape exact (`+0x430 = 0x403f0000`, `+0x610 = 1`, `+0x72c = 4`, `+0x610 = 1`, `+0x7ac = 4` per TPC) |
| 21 | slot +0xbb8 | `_nv033185rm` | 157645-157708: four blocks `0x410000..0x413000`, 16 writes each |
| 22 | `0x400108`, `0x400138`, `0x400118`, `0x400130 = 0xffffffff`; slots +0x4e0 `_nv032727rm`, +0x4e8 `_nv032725rm` | inline | 157709-157714 (6 writes) |
| 23 | slot +0x10b0 (constant 0); `0x400610 &= GRinfo+0x528` if non-zero | - | none |
| 24 | if 3D enabled: MemorySystem slot +0xfa8 (LTC ZBC tables), slot +0xff0 empty, `_nv033722rm` (PGRAPH ZBC `0x4180xx`) | - | 157715-158241 |
| 25 | slot +0x9e0 empty; slot +0xd90 `_nv033075rm`; slot +0x1230 `_nv033717rm`; slot +0x1400 (0) | - | 158242-158244: `0x419b30` read, `0x4188a4 |= 0x3000000` |
| 26 | `_nv037825rm(gpu, Graphics+0x1a0)`; slot +0x1048 if +0x18d4; slot +0x1500 empty | - | - |
| 27 | back in `_nv033664rm`: `_nv033505rm` | clock-gating second pass | 158246 onward |

Order of rows 1-27 is [D] and agrees with the transcript order throughout [T]. FECS and GPCCS are not started at Load [T].

### 3.4 FECS / GPCCS start and size discovery (`_nv033633rm`), first run in PostLoad

Trigger: lazily from static-info and context getters (callers `_nv031578rm`, `_nv032883rm`, `_nv032884rm`, `_nv032930rm`, `_nv032953rm`, `_nv033021rm`, `_nv033034rm`, `_nv033155rm`, `_nv033298rm`, `_nv033514rm`, `_nv033517rm`, `_nv033577rm`, `_nv033821rm`..`_nv033823rm`) [D]. In the traced run the first trigger is inside KernelGraphics PostLoad (lines 166380-167097) [T]; the public path is `kgraphicsLoadStaticInfo_KERNEL` (`_nv041042rm`, matched by its control ids 0x20800a26/0x20800a3d [S]) issuing the `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_*` controls and then `kgraphicsInitializeDeferredStaticData_IMPL` (`_nv041031rm`, matched by 0x20800a32 [S]) for `..._GET_CONTEXT_BUFFERS_INFO`. Which handler first reaches `_nv033633rm` is [I].

Call order [A] (call-site order in the instruction stream) and transcript:

| # | Call | Effect | Transcript (lines 166380+) |
|---|---|---|---|
| 1 | return if `GRinfo+0x154 != 0` | - | - |
| 2 | KernelGraphics slot +0x198 (…,0) | not resolved | - |
| 3 | slot +0x10e0 `_nv031609rm`: FECS object slot +0x80, then GPCCS object slot +0x98 | FECS start `_nv027343rm` [D]: LSFM lookup `_nv043198rm(gpu, GPU+0x2310, falconId 2, &flcn)`; flcn slot +0x128; object slot +0x70; `0x409a20 = 0x80000002`; `_nv028391rm` = `flcnBootstrapOS_GM107` (string in body) | `0x409044`, `0x409048` read; `0x409014 = 0xffffffff`; `0x409840 = 0xffffffff`; `0x40910c = 0`; `0x409a20 = 0x80000002` |
| 3a | inside `_nv028391rm` for a light-secure Falcon (`flcn+0x3a7`, `flcn+0x3a2 != 0`): `_nv043191rm(gpu, LSFM, falconId, …)` | PMU bootstrap request | PMU queue exchange (`0x10a804`, `0x10a4cc`, `0x10a004`) |
| 3b | `base+0x10 = flcn+0x564`, `base+0x1c = flcn+0x568` | IRQMSET, IRQDEST | `0x409010 = 0xffd2`, `0x40901c = 0xfff2` |
| 3c | flcn slot +0x1c8 (LS start) | CPUCTL read, CPUCTL_ALIAS | `0x409100 → 0x50`, `0x409130 = 2`, `0x409294` read |
| 3d | flcn slot +0x120 / `_nv028539rm(…,1,1)` | interface enable | `0x409048: 4 → 7` |
| 3e | same for GPCCS at base 0x41a000 | - | PMU exchange; `0x41a010 = 0xffd2`, `0x41a01c = 0xfff2`, `0x41a100 → 0x50`, `0x41a130 = 2`, `0x41a048: 2 → 3` |
| 4 | `_nv027644rm`: wait mailbox 0 **== 1**, failure operator 5 (never); on success `FECSobj+0x1f8 = 1`, FECS object slot +0x90; on timeout returns 0xffff and the caller returns 0x65 | [A] argument registers | eight reads of `0x409800`, last = 1; `0x409818` read |
| 5 | slot +0x10f8 `_nv033346rm` → `_nv033345rm` (GV100 slot +0x1100 = `_nv033527rm`): `0x409800 = 0`; method **0x21** data 0x3fffffff (watchdog [I]); no wait; then optional methods 0xd/0xf/0xe | [D] | `0x409800 = 0`, `0x409500 = 0x3fffffff`, `0x409504 = 0x21` |
| 6 | slot +0xbf0 `_nv032221rm` | FECS host interrupt enables | `0x409c24 = 0xe0002` |
| 7 | slot +0x1290 `_nv032877rm` (three constants); slot +0xc78; `GRinfo+0x4f0` | - | - |
| 8 | MemorySystem slot +0x1130, slots +0x1458/+0x1460 (constant 0) | - | 20 ms gap |
| 9 | for i in 0..10: `_nv031818rm(gpu, gr, i, &GRinfo[0x154 + 4i])` → skip unless `_nv041186rm(i, Graphics+0x160c)` (without 3D only indexes 0, 2, 8 = mask 0x105) → slot +0x1098 `_nv031821rm` | see 3.5 | methods 0x10, 0x16, 0x25, 0x1a with results 0x111800, 0xf0c00, 0xb300, 0x140e00 |
| 10 | slot +0x1418 (0), LPWR feature hooks (`_nv0428xx`/`_nv0429xx` on `GPU+0x22c8`), slot +0xab0 (0) | - | - |

FECS mailbox protocol (matches `gpu/fecs_mailbox.rs` [E], 2,240 predicate / 240 wait / 144 submit cases):

| Element | Value | Evidence |
|---|---|---|
| submit `_nv033685rm(gpu, gr, method, data, clearIdx, clearVal)` | optional `0x409800 + 4*clearIdx = clearVal` (index 0 = skip), `0x409500 = data`, `0x409504 = method & 0xfff` | [E]; [T] every method |
| wait `_nv031757rm` → `_nv055403rm(gpu, gr, index, pValue, successOp, successVal, failOp, failVal)` | polls `0x409800 + 4*index`; operators 0 ==, 1 !=, 2 &, 3 <, 4 <=, 5 never | [E]; argument order [A] `_nv013582rm`, `_nv031605rm`, `_nv027644rm` |
| timeout window | `GPU+0x1e18 * 500000` (x10 when `GPU+0x90e` or `GPU+0x4de2`) | [E] `fecs_mailbox.rs::Timing` |
| caller clears | `0x409800 = 0` before query methods; slot +0x1368 `_nv031679rm` writes `0x409840 = mask` before bind/save methods | [D]; [T] `0x409840 = 0x30` / `3` |
| instance operand | slot +0x14a0 `_nv033352rm(gpu, gr, physAddr, 1)` → `0x80000000 | (addr >> 12)` | [D]; [T] `0x807fdb90` for instance block 0x7fdb90000 |

FECS methods seen on the compute path:

| Method | Sender | Data | Completion test | Name [I] |
|---|---|---|---|---|
| 0x21 | `_nv033527rm` | 0x3fffffff | none | set watchdog timeout |
| 0x10 | `_nv031820rm` table[0] | 0 | mailbox0 != 0 → value | discover main image size |
| 0x16 | table[1] | 0 | same | discover zcull image size |
| 0x25 | table[2] | 0 | same | discover PM image size |
| 0x1a | `_nv031821rm` index 3 | 0 | same | discover preemption image size |
| 0x03 | `_nv031605rm` | inst | `0x409840 = 0x30`; mailbox0 == 0x10 ok, == 0x21 fail [A] | bind pointer |
| 0x09 | `_nv013582rm` mode 2 | inst | `0x409840 = 3`; mailbox0 == 1 ok, == 2 fail [A] | WFI golden save |
| 0x01 | `_nv013582rm` mode 0 | inst | same [A] | save/unload current context |

Method table bytes at 0x5e06128: `10 00 00 00 16 00 00 00 25 00 00 00 00 00 00 00` [A] (REA `read_bytes`).

### 3.5 Context buffer sizes (slot +0x1098 `_nv031821rm`, `_nv031822rm`, `_nv031820rm`) [D]

| `GR_CTX_BUFFER` index | Source | V100 value |
|---|---|---|
| 0 MAIN | FECS 0x10 (or `GRinfo+0x4f0` when no firmware and +0x159e/`GPU+0x52fc`) | 0x111800 [T] |
| 1 ZCULL | FECS 0x16 | 0xf0c00 [T] |
| 2 PM | FECS 0x25 | 0xb300 [T] |
| 3 PREEMPT | FECS 0x1a (0x400 without firmware) | 0x140e00 [T] |
| 4 SPILL | `GPCcount * GRinfo[0x2c] * 0x100` | not observed |
| 5 BETA_CB | `((a*GRinfo[0x28] + b*GRinfo[0x18]) * 0x20 & ~0x7f) + 0x80`, b = slot +0xc90, a = b or `GPCcount * gpu(+0x420)(0x1e) * gpu(+0x420)(0x1c)` when +0x15c0 | not observed |
| 6 PAGEPOOL | `GRinfo[0x40] << 8` | not observed |
| 7 RTV_CB | `(GRinfo[0x48] + GRinfo[0x4c] + GRinfo[0x50]) * 0x100` | not observed |
| 8 PATCH | slot +0x1158 `_nv031649rm`: `((x + 0x100f + maxSubctx * (((n+0x1f)>>5) + 2 + ((n+3)>>2)) * 8) & ~0xfff) + 0x2000`, n = slot +0xc90 + gpu(+0x420)(0x2f), x = `_nv031648rm` | not observed |
| 9 SETUP | 0 | - |

Global buffer sizes (bundle CB, global pagepool, attribute CB, RTV CB global, priv access maps, FECS event) are returned by `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO`; the closed handler was not located. Transcript-derived values for this board (register meaning [I]): bundle CB 0x3000 (`0x408008 = 0x80000030`), attribute CB 0x982c00 (`0x419e04 = 0x80013058`, size >> 7), pagepool word `0x408010 = 0x8007d800`. A CUDA client read total `NV2080_CTRL_CMD_GR_GET_CTX_BUFFER_SIZE` = 0xea7000 for a compute channel [E] `cuda-compute-exact-allocation-ioctl-payloads.jsonl` line 746.

#### Global buffer sizes (Graphics+d20)

The handler is `_nv058191rm` (0x20800a32), which forwards to `_nv057935rm` (0x20800a33). That fills 26 {size, alignment} pairs from `_nv032909rm` [A]. Ids 0x11..0x18 go to `_nv032931rm(index 0..7)`, which skips a buffer unless `_nv041187rm(index, Graphics+160c)` admits it (without 3D only indexes 6..9), and then calls Graphics+d20 [A].

| Chip (HAL index) | Graphics+d20 | Graphics+d88 (attribute CB) | Graphics+d80 (clamp) | Graphics+1158 (patch) | GPU+420 |
|---|---|---|---|---|---|
| GV100 (0x23) | `_nv031654rm`: 4 GFXP pool, 5 GFXP control, 6 FECS event 0x10000; else `_nv031653rm` | `_nv031652rm` | `_nv033724rm` | `_nv031649rm` | `_nv030624rm` |
| GM107, GM108 (0x18, 0x19) | `_nv031653rm` | `_nv031651rm` | `_nv033723rm` | `_nv031648rm` = 0x1000 | `_nv030619rm`, table 0x05d7d600 |

The chip HAL index comes from `_nv006052rm(architecture, implementation)`: 0x11/7 gives 0x18, 0x11/8 gives 0x19 [E]. The bindings are the binders of `tools/gpu_engine_hal_bindings.py` run with those selectors [E].

`_nv031653rm` by index [A]:

- 0: bundle CB = GRinfo+34 << 8, alignment 0x100.
- 1: global page pool = GRinfo+40 << 8 (0x1000 with GPU+52fc), alignment 0x100.
- 2: attribute CB = Graphics+d88, alignment 0x1000.
- 3..6: status 0x1f, not present.
- 7, 8: priv access maps = GPU+4110 (GPU+878 `_nv030768rm` = 0x80000 on all three chips, rounded up to four), alignment 0x1000.

Graphics+d88 caches its result at GRinfo+8. Its TPC count is Graphics+c90 (`_nv033010rm`): GRinfo+550 once InitLocked sets GRinfo+530, before that GPU+420 id 0x14 × id 0x17.

- `_nv031651rm` (Maxwell 1): `(m·GRinfo+c + n·GRinfo+18) · 0x20`, where m = n unless Graphics+15c0 raises it to GPCs × id 0x1e × id 0x1c.
- `_nv031652rm` (GV100): the same terms with m = max(n, GPCs × id 0x1e × id 0x1c) under +15c0, and GRinfo+20 for the beta word under +15c1. It adds 0x10000 when KernelGraphics+1a8 is set and rounds up to 0x80.

On GV100 this reproduces the transcript's 0x982c00 with n = 42 (the product before InitLocked) [E: `_nv031652rm` executed with GRinfo+530 clear]. After InitLocked, with 40 measured TPCs, it gives 0x952c00 [E]. The cached value therefore predates InitLocked.

The GRinfo words Graphics construction leaves with chip HAL 0x18 and 0x19 [E] are identical for GM107 and GM108:

- GRinfo+c = 0xff0, +14 = 0xaa0, +18 = 0x1800, +1c = 0x1000;
- GRinfo+20, +28, +2c = 0;
- GRinfo+34 = 0x30, +40 = 0x80;
- Graphics+15c0 = 0.

GM10x litter values: id 0x14 = 1, 0x17 = 5, 0x1c = 2, 0x1e = 3, 0x25 = 2.

A stock GM107 (EVGA GTX 750 Ti, `10de:1380`) VFIO trace agrees [T]:

- `0x408008 = 0x80000030`;
- `0x405830 = 0x0aa01000`;
- per-PPC `+0xc0/+0xf4/+0xf8` = 0x1fe0/0/0x4fb0 and 0x1540/0x2fd0/0x97b0, i.e. 5 TPCs as 3 + 2 with beta maximum 0xff0 and alpha maximum 0x1800;
- FECS image sizes main 0x1a900, zcull 0x102c0, PM 0x1600.

Implemented in `gpu/gr_global_buffers.rs`.

### 3.6 Golden context creation (lines 169469-177784)

It is **not** done at PostLoad on a non-GSP build: `_kgraphicsPostSchedulingEnableHandler` returns early unless GSP client or the bug-4208224 workaround [S]. It runs on the first GR object allocation, in the allocating client's own channel: the FECS operand `0x807fdb90` is the instance block that PFIFO channel 2 is bound to immediately afterwards (`0x800010 = 0x807fdb90`) [T]. A 7.2 s BAR0-silent gap precedes it (other GPUs of the workload).

Chain: class alloc → `kgrobjConstruct_IMPL` → `_kgrAlloc` → `kgrobjPromoteContext_IMPL` → `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` [S] → `_nv057863rm` (physical handler; engine types 1..8 route to GR) → `_nv033820rm` (per-buffer promote) → `_nv031604rm` (context init) [D]. `_nv031604rm` branches:

| Condition | Action |
|---|---|
| per-context "initialised" word already 1 | refresh header words only (patch VA at +0x14/+0x18, second VA at +0xa4/+0xa8, patch count at +0x10 of the mapped main buffer) |
| golden valid (`GRinfo+0x12c`, `GRinfo[0] != 0`, `GRinfo[4] == 0`) | `_nv033774rm(…,1)` (global buffer addresses into the patch buffer) then `_nv033190rm` (initialise this context from the golden image) |
| otherwise | create golden: optional `_nv041008rm` (= `kgraphicsCreateGoldenImageChannel_IMPL`, matched by handle constant 0xbaba0042 [S]) only under subcontext/VEID conditions; then `_nv033275rm`, slot +0x1130 (0), `_nv031570rm`, `_nv033210rm`, `GRinfo+0x12c = 1`, `_nv033702rm` |

`_nv033275rm(gpu, gr, channel, instBlockMemDesc, ctxMemDesc, 0)`; order [A] (call-site order), effects [T]:

| # | Call | Transcript |
|---|---|---|
| 0 | (before, from the FIFO side of the promote path) runlist 0 disable `0x2630 = 1`, TSG preempt `0x2634 = 0x1000002`, enable | 169469-169483 |
| 1 | `_nv033729rm` wait idle | 169484-169488 |
| 2 | slot +0xf70 `_nv031734rm`: `0x404170 = 0x12` and poll; slot +0x1240(1) (force clocks: `0x40988c`, `0x41a88c`, `0x408a14 |= 0x10`); slot +0x11a0 (ctxsw reset `0x409614 = 0x70`, then `0x770`, with timed delays); slot +0x1240(0); `0x404170 = 0x10` and poll | 169489-169520 |
| 3 | `_nv031605rm` bind: `0x409840 = 0x30`, method 3 | 169521-169533 (mailbox reads end at 0x10) |
| 4 | `_nv031767rm`, `_nv033819rm`, `_nv033809rm`, slots +0x10a0 `_nv031749rm`, +0x10a8 (0): context buffer / header preparation through CPU mappings | TLB invalidate only (BAR2 traffic not in this transcript) |
| 5 | wait idle; sw_ctx_load loop | 169548-170362 |
| 6 | slot +0xbb0 `_nv033574rm`, +0xbc0 (0) | `0x419bd8 = 0x3e` |
| 7 | `_nv033987rm`; GPU list (`GPU+0x6a38`, count `GPU+0x6a40`) and Graphics list (+0x1610/+0x1618) of masked overrides | none seen |
| 8 | wait idle; `0x404154` read twice, written 0 (saved value 0x1800) | 170364-170372 |
| 9 | `_nv033774rm(…, 0)` → KernelGraphicsContext slot +0x168: global buffer addresses written **directly to registers** | 170373-170389: `0x40800c/0x408010`, `0x419004/0x419008`, `0x408004/0x408008`, `0x418e24/0x418e28`, `0x4064c8`, `0x418810`, `0x419848`, `0x419c2c`, `0x419e00/0x419e04`, `0x405830`, `0x40585c`, `0x4064c4` |
| 10 | slots +0xd48 `_nv031689rm`, +0xa48 `_nv033196rm` | 170390-170702: per-PPC CB sizes (`+0xc0, +0xf4, +0xf0, +0xe4, +0xf8`, `0x418ea0+4i`), `0x4181e4`, `0x41befc`, masks on `0x41980c`, `0x41be08`, `0x419c00`, `0x4064c0`, `0x405800`, SM id tables (TPC `+0x608`, GPC `+0xc10+`, TPC `+0x088`), `0x405870..`, `0x406028..`, `0x418b08..`, `0x4064d0..`, `0x405b00..` |
| 11 | wait idle; slot +0x1248(0) `_nv033490rm`; `0x400208 = 0x80000000` | `0x400088: 0xfe07bfe7 → 0xfe01bfe7` |
| 12 | bundle loop | 170713-172853 |
| 13 | slot +0x1148 `_nv033228rm` (veid bundle); +0x1238 empty; `0x400208 = 0`; wait idle; slot +0x1248(1); `0x404154 = saved` | 172861-175573 |
| 14 | method init loop; then, when 3D enabled, `0x40448c = GRinfo+0x5f0`, `0x404488 = 0x8d04902d`, `0x40448c = GRinfo+0x5f4`, `0x404488 = 0x8d05902d` | 175575-177351 (1,539 method writes) |
| 15 | slot +0x1140 `_nv033557rm` if `_nv036619rm()`; slot +0x1008 `_nv031591rm`; +0x1428 empty; `_nv051498rm`; wait idle | 177352-177363: `0x418800 |= 0x200000`, `0x41be10 |= 0x800000`, `0x408804 |= 0x4000000` |

Totals in 169464-177468: 5,455 PGRAPH writes, of which 814 + 958 + 1,345 + 1,539 + data-register writes are list-driven [T].

`_nv033210rm` (save and store) [D], order of the FECS and copy calls agrees with [T]:

| # | Step | Transcript |
|---|---|---|
| 1 | fail 0x40 if a golden image already exists (`GRinfo+0x130`/`+0x138`) | - |
| 2 | map main buffer, write `+0x1c = 1`, slot +0xde8 `_nv031766rm`; optional `_nv031750rm` | BAR2 |
| 3 | `_nv043694rm(&GRinfo+0x138, gpu, size = GRinfo+0x154, align 0x1000, 0, 1, 0)` + `_nv043691rm`: golden image memory, address space 1 (system memory [I] from the public `memdescCreate` argument order) | - |
| 4 | `_nv013582rm(gpu, gr, instPhys, 2)`: `0x409840 = 3`, FECS method 9 | 177398-177430, completes with mailbox0 = 1 |
| 5 | `_nv043703rm`, `_nv043773rm` on the context buffer; `_nv044027rm(MemoryManager, dst = golden, src = main ctx buffer, size, flags = 0x40 unless GPU+0x4de2)`; 0x40 = `TRANSFER_FLAGS_PREFER_CE` [S] (`g_mem_mgr_nvoc.h`) | 177469-177742: **274 doorbell writes `0x810090 = 1`** (kernel CE channel 1) = ceil(0x111800 / 0x1000) pages; 273 BAR1 writes alongside |
| 6 | `_nv044028rm` → kernel mapping stored at `GRinfo+0x130` | - |
| 7 | re-bind engine context on the channel when it was swapped (`_nv040025rm`, `_nv040021rm`, `_nv040013rm`, `_nv019334rm`); `_nv033190rm` initialises the context from the golden image | - |

`_nv033702rm` (unload) [A]: `_nv031605rm` (bind, method 3), `_nv013582rm(…, 0)` (method 1), `0x409b00 &= 0x7fffffff`. Transcript 177752-177784: method 3, method 1, `0x409b00 = 0x7fdb90`.

Nothing is submitted through a GR channel during golden creation: bundles go through `0x400200/0x400204`, methods through `0x404488/0x40448c`, all by MMIO [T], [D]. The only channel traffic is the copy-engine transfer in step 5. The golden image lives in the `GRinfo+0x138` descriptor (kernel pointer `GRinfo+0x130`), size 0x111800 on this board.

### 3.7 GR context of a client channel

Buffer set (public kernel side [S]). The public NVOC tables bind only the GSP-client variants; that a monolithic GV100 selects `kgrctxShouldManageCtxBuffers_PHYSICAL`, `kgrobjGetPromoteIds_PHYSICAL` and `kgraphicsAllocGrGlobalCtxBuffers_GP100` (all present as source) is [I], supported by the physical promote handler `_nv057863rm` existing in the closed object [D]:

| Buffer | Owner | Allocated by | Mapped in channel VAS | Promote id (compute object) |
|---|---|---|---|---|
| MAIN (0x111800) | per TSG/context (`pMainCtxBuffer`), registered with `kchannelSetEngineContextMemDesc(ENG_GR)` | `kgrctxAllocMainCtxBuffer_IMPL` | `kgrctxMapCtxBuffers_IMPL` → `kchannelMapEngineCtxBuf` | (engine context, not a promote entry) |
| PATCH | per context | `kgrctxAllocPatchBuffer_IMPL` | yes | PATCH |
| PM (0xb300) | per context, pre-allocated only if `kgrctxShouldPreAllocPmBuffer` | `kgrctxAllocPmBuffer_IMPL` | deferred | - |
| ZCULL, PREEMPT, SPILL, BETA_CB, PAGEPOOL, RTV_CB | per context, 3D / GFXP only | on demand | on demand | 3D only |
| BUNDLE_CB, PAGEPOOL (global), ATTRIBUTE_CB, RTV_CB (global) | global per GFID | `kgraphicsAllocGrGlobalCtxBuffers_GP100` → `_GM200` | `kgrctxMapGlobalCtxBuffers_IMPL` | written into the patch buffer by the physical side |
| PRIV_ACCESS_MAP, UNRESTRICTED_PRIV_ACCESS_MAP | global | same | yes | PRIV_ACCESS_MAP, UNRESTRICTED_PRIV_ACCESS_MAP |
| FECS_EVENT | global, system memory | `kgraphicsAllocGlobalCtxBuffers_GP100` (PostLoad) | no | - |

Promote list for a non-3D object: `{PATCH, PRIV_ACCESS_MAP, UNRESTRICTED_PRIV_ACCESS_MAP}`; for 2D/3D or legacy TSG add `GFXP_CTRL_BLK` [S] `kgrobjGetPromoteIds_PHYSICAL`.

Observed virtual addresses in the traced client's address space, from the direct register commit during golden creation (decode [I]): bundle CB 0x1_0000_6000, global pagepool 0x1_0020_0000, attribute CB 0x1_0100_0000.

Header and instance-block initialisation (physical side) [D]:

| Item | Where | Value |
|---|---|---|
| main image +0x10 | `_nv031604rm` | patch entry count (`unicast+0x2c`) |
| main image +0x14 / +0x18 | `_nv031604rm` | patch buffer VA lo / hi (`_nv059830rm(unicast+0x20, vas)`) |
| main image +0x1c | `_nv033210rm` | 1 before the golden save (zcull mode "no ctxsw" [I]) |
| main image +0xa4 / +0xa8 | `_nv031604rm` when KernelGraphics byte +0x1b1 | VA lo / hi of the buffer selected by KernelGraphicsContext slot +0x170 (`unicast+0x158 + 0x40*idx`) |
| context contents | `_nv033190rm` | copy of the golden image, then per-context fixups (body not read) |
| instance block engine pointer | `_nv040021rm(gpu, channel, 0xd334df00|inst, memdesc)` then `_nv040013rm`, `_nv019334rm(gpu, channel, engTag)` | FIFO-side commit; RAMIN field layout is in the FIFO dossier's scope (not established here) |
| FECS current context | `_nv033702rm` | invalidated after golden creation: bit 31 of `0x409b00` cleared |

What binding a compute object triggers, in order: `kgrobjSetComputeMmio` → `kgraphicsInitializeDeferredStaticData` (FECS size queries if not yet done) → `kgrctxAllocCtxBuffers` → `kgrctxMapCtxBuffers` → `kgrctxIncObjectCount` → `kgrobjPromoteContext` → physical promote → first time: golden creation (3.6); later: copy from golden + patch buffer commit [S] for the kernel half, [D] for the physical half. Per-channel ctxsw-firmware interaction after golden exists: none at allocation time; FECS loads the context on the first runlist switch using the instance block pointer [I].

## 4. Interfaces to other subsystems

| Direction | Peer | Symbols |
|---|---|---|
| in | stage dispatcher | wrappers `_nv003636rm`..`_nv003647rm`, `_nv003842rm`..`_nv003849rm` [E] |
| in | RM API (Subdevice controls) | `_nv057863rm` (`subdeviceCtrlCmdGpuPromoteCtx`, physical [D]); `_nv053135rm`/`_nv053136rm`/`_nv053137rm`, `_nv057913rm`, `_nv057916rm` reach `_nv033821rm`..`_nv033823rm` (not read) |
| in | RC / MMU fault path | `_nv041124rm` (unicast lookup), `_nv041138rm` (fault history) [E] `mmu/gr_fault.rs` |
| in | interrupt dispatch | `_nv033485rm` → `_nv032696rm` (no direct callers; reached through a table) [D] |
| out | LSFM / PMU | `_nv043198rm` → `_nv043197rm` (LS Falcon lookup), `_nv043191rm` (bootstrap request), `_nv043190rm` (managed-mask test) |
| out | Falcon core | `_nv028391rm` (`flcnBootstrapOS_GM107`), `_nv028572rm`, `_nv028539rm`, `_nv028614rm`, `_nv028571rm` |
| out | FIFO | `_nv019350rm` (channel id), `_nv019334rm`, `_nv040021rm`, `_nv040025rm`, `_nv040013rm`, `_nv040209rm` (instance block lookup), `_nv027871rm` (engine status in wait-idle), runlist disable/preempt |
| out | MemorySystem / FB | slots +0xa78, +0xaf0, +0xfa8, +0x1130 of `GPU+0x1ec0`; `_nv046055rm` |
| out | KernelGmmu | fault/debug buffers `+0x408`, `+0x410`; `_nv040815rm` |
| out | MemoryManager | `_nv043694rm`/`_nv043691rm` (memdesc create/alloc), `_nv043739rm`/`_nv043773rm` (map/unmap), `_nv044027rm` (MemCopy, CE preferred), `_nv044028rm` |
| out | GraphicsManager | `_nv034063rm`/`_nv034062rm` (instance select/restore), `_nv034023rm`, `_nv033983rm` (GPC counts), `_nv033987rm` |
| out | timeouts | `_nv059509rm` (set), `_nv059505rm` (check), `_nv049819rm` (yield) |
| out | clock gating / LPWR | `_nv033505rm`, `_nv031034rm` providers [E]; LPWR hooks `_nv042840rm`, `_nv042861rm`, `_nv042890rm`, `_nv042917rm` |

RM API handlers a CUDA client exercises (observed payloads: `cuda-compute-exact-allocation-ioctl-payloads.jsonl`, 8 GPUs) [E]:

| Request | Observed | Handler |
|---|---|---|
| alloc 0xa06c (TSG) | engineType 1 (GR0), hVASpace given | FIFO dossier |
| alloc 0x9067 (context share) | hVASpace, flags 1 | FIFO dossier |
| alloc 0xc36f x8 per GPU for GR | gpFifoEntries 0x400, hContextShare, hUserdMemory | FIFO dossier |
| alloc 0xc3c0 (VOLTA_COMPUTE_A) on each of 8 channels | 16-byte params, status 0 | `kgrobjConstruct_IMPL` [S]; closed symbol not identified (candidates among 0x2080012b users `_nv041207rm`, `_nv041141rm` [I]) |
| alloc 0xc3b5 (VOLTA_DMA_COPY_A) | version/engine instance | CE dossier |
| alloc 0xc397, 0x902d | **not issued** by the CUDA run | same class family as 0xc3c0 |
| ctrl 0x906f0101 | returns class/engine id (0xc3c0 → engine 1, 0xc3b5 → 0xa) | channel |
| ctrl 0x20801201 GR_GET_INFO, 0x20801227 GR_GET_CAPS_V2, 0x2080121b GR_GET_GLOBAL_SM_ORDER | static info | `_kgraphicsCtrlCmdGrGetInfoV2` etc. [S] |
| ctrl 0x2080122a GR_GET_GPC_MASK | 0x3f | static info |
| ctrl 0x2080122b GR_GET_TPC_MASK x6 | 0x7f, 0x7f, 0x7f, 0x7e, 0x7f, 0x7e (40 TPCs; equals the transcript's `+0x914` words) | static info |
| ctrl 0x20801218 GR_GET_CTX_BUFFER_SIZE (per channel) | 0xea7000 | `kgrctxGetBufferCount`/`GetCtxBufferInfo` family [S] |
| ctrl 0x20801210 GR_SET_CTXSW_PREEMPTION_MODE | flags = CILP set, cilp = 2, on the TSG | closed handler not located |
| ctrl 0xa06c0101 GPFIFO_SCHEDULE, 0xa06c0103 SET_TIMESLICE, 0xc36f0108 work-submit token | - | FIFO dossier |
| ctrl 0x83de0309 DEBUG_SET_EXCEPTION_MASK (after alloc 0x83de) | mask 0x3a | SM debugger session |

## 5. Rust coverage

| Rust module | Original | State | Oracle |
|---|---|---|---|
| `gpu/clock_gating.rs`, `clock_gating_tables.rs`, `clock_gating_providers.rs` | `_nv033505rm` and providers (PreInitLocked) | matches; reproduces 37610-37712; not wired | `reports/gpu-clock-gating-validation.json`, `...-providers-validation.json` |
| `gpu/gr_netlist.rs` | `_nv032983rm` catalog | matches (992 lookups) | `reports/gr-netlist-validation.json` |
| `gpu/gr_images.rs` | `_nv033231rm` FECS/GPCCS image regions 1/0/3/2 | matches selection branch | `reports/gr-images-firmware-validation.json` |
| `gpu/gr_load.rs` | `_nv033664rm` parent sequencing | matches (576 cases); every child is a `Services` trait method with no implementer | `reports/native-gr-load-validation.json` |
| `gpu/fecs_mailbox.rs` | `_nv033685rm` submit, `_nv031747rm`/`_nv055403rm` wait | matches; by inspection its write order (`0x409500` then `0x409504`, caller-side clears) agrees with all 8 method exchanges in the transcript | `reports/fecs-mailbox-original.json` |
| `mmu/gr_fault.rs` | `_nv040797rm`, `_nv041138rm`, `_nv041124rm` | matches | `reports/channel-gr-fault-stage.txt` |

Missing, in dependency order:

| Gap | Original |
|---|---|
| Netlist list decoders (av/aiv) and the four list appliers | 2.4 rules |
| Graphics InitLocked geometry (`_nv033193rm`, GPC/TPC/PPC counts, `GRinfo` construction) | 3.2 |
| `_nv033298rm` body (27 steps) | 3.3 |
| FECS/GPCCS Falcon objects and LS start through LSFM/PMU | 3.4 rows 3-4 |
| Size discovery `_nv033633rm` and `GR_CTX_BUFFER` size table | 3.4, 3.5 |
| Wait-idle `_nv033729rm`, GR reset `_nv031734rm` | 3.6 |
| Golden creation `_nv033275rm`, `_nv033210rm`, `_nv033702rm` and slot bodies +0xd48, +0xa48, +0x1148, +0x1008 | 3.6 |
| Global buffer commit (KernelGraphicsContext slot +0x168) in both modes (registers / patch buffer) | 3.6 row 9, 3.7 |
| Context init from golden `_nv033190rm`, header fields, promote handler | 3.7 |
| KernelGraphics static info, buffer allocation/mapping, GR object class | public source available |
| Interrupt service `_nv032696rm` | section 6.2 |

## 6. Minimal compute bring-up

### 6.1 Ordered checklist

Preconditions outside this subsystem: PMC enable with GR, BAR2, FB/GMMU state, WPR built and authenticated with FECS/GPCCS LS images, LS PMU running with its command queue, PFIFO configured, a CE kernel channel if the CE copy path is kept.

| # | Step | Inputs | Success criterion | Deferrable? |
|---|---|---|---|---|
| 1 | Decode netlist; build av/aiv lists (regions 4, 5, 6, 7, 28); FECS/GPCCS images (0-3) already in WPR | container record | region sizes/counts of 2.4 | no |
| 2 | Geometry: GPC count 6, TPC per GPC 7,7,7,6,7,6, PPC counts, max subcontexts 64 | `GR_GET_GPC_MASK`/`TPC_MASK` values [E], `0x409660`-type reads | equals transcript words `+0x914` | no (sizes the loops) |
| 3 | PreInit clock-gating tables | existing module | 37610-37712 | **yes**: gating only; the same tables are rewritten at Load (158246+) and the segment map rates them peripheral [I] |
| 4 | InitLocked: `0x400100 = 0xffffffff` | - | - | cheap, keep |
| 5 | Load steps 3-7: GPC MMU (`0x418880/0x418890/0x418894`), MMU debug buffer addresses (`0x4188b4/0x4188b8/0x4188b0`), sw_non_ctx_load | KernelGmmu buffer addresses, FB words `0x100cc4..0x100ccc` | 156723-157083 identical | no |
| 6 | Load step 11: tile/ROP maps, per-GPC TPC counts, LTC count, `0x4181d0` | geometry | 157084-157127 identical | no (floorsweeping state consumed by FECS/GPCs) |
| 7 | Load steps 13-22: `0x400500 = 0x10001`, interrupt and exception enables (PGRAPH, FECS `0x409c24`, per GPC/TPC) | geometry | 157128-157714 identical | per-GPC/TPC 3D exception enables (`+0x420`, `+0x900`, `+0x824`, `+0x84`) are gated by the 3D flag in the original [D]; SM exception enables are needed for error reporting, not for a clean kernel [I] |
| 8 | ZBC tables (LTC + `0x4180xx`) | - | 157715-158241 | **yes**: executed only when the 3D flag is set [D] (step 24) |
| 9 | Clock gating second pass | - | 158246+ | yes [I] |
| 10 | FECS start: prepare (`0x409014`, `0x409840`, `0x40910c`, `0x409a20 = 0x80000002`), PMU bootstrap request falcon 2, `0x409010 = 0xffd2`, `0x40901c = 0xfff2`, `0x409130 = 2`, `0x409048 |= 3` | LS PMU, WPR | `0x409100` reads 0x50 before the alias write | no |
| 11 | GPCCS start: same at 0x41a000 (falcon id of GPCCS), `0x41a130 = 2`, `0x41a048 |= 1` | - | `0x41a100` reads 0x50 | no |
| 12 | Wait `0x409800 == 1` | timeout window (3.4) | value 1 within the window (8 polls in the trace) | no |
| 13 | Method 0x21 (data 0x3fffffff), `0x409c24 = 0xe0002` | - | no completion test in the original | keep |
| 14 | Size queries 0x10, 0x16, 0x25, 0x1a, each after `0x409800 = 0` | - | non-zero mailbox 0: 0x111800, 0xf0c00, 0xb300, 0x140e00 | 0x16 and 0x1a are skipped by the original when 3D is disabled (mask 0x105 [D]); 0x10 and 0x25 always |
| 15 | Allocate and map context buffers in the channel VAS: MAIN, PATCH, global BUNDLE_CB/PAGEPOOL/ATTRIBUTE_CB(/RTV), priv access maps | sizes from step 14 and the buffers-info control | mappings exist; instance block has the GR engine context | ZCULL, PREEMPT, SPILL, BETA_CB, per-ctx PAGEPOOL/RTV, GFXP: yes (3D/GFXP only [S]); PM: only if pre-alloc policy asks |
| 16 | Golden creation on the first channel (3.6 rows 0-15): preempt, idle, reset, bind (3), ctx load, direct buffer commit, bundle, veid bundle, method init, post writes | lists, buffer VAs, instance block address | every wait-idle returns; mailbox 0 == 0x10 after bind; transcript 169469-177363 identical up to addresses | method-init entries of disabled class families are skipped by the original [D]; all were written on this board |
| 17 | Golden save: `0x409840 = 3`, method 9 with instance; copy 0x111800 bytes of the main buffer to host memory | - | mailbox 0 == 1 (2 = failure) | the CE transfer can be replaced by a BAR2/CPU copy: flag 0x40 is "prefer CE", cleared when `GPU+0x4de2` [D]; declared deviation from the traced run |
| 18 | Unload: bind (3), method 1, clear bit 31 of `0x409b00` | - | mailbox 0 == 1 | no |
| 19 | For this and every later context: copy golden image into MAIN, write header (+0x10, +0x14/+0x18, +0xa4/+0xa8), write global buffer addresses into the patch buffer, commit instance block | golden image | - | no |
| 20 | Bind channel in PFIFO, submit runlist, ring doorbell (FIFO dossier); client sends SET_OBJECT 0xc3c0 on subchannel and compute methods | - | FECS loads the context: `0x409b00` shows the instance with bit 31; no `0x400100` bits; kernel output correct | - |

### 6.2 Interrupt and exception paths needed

| Source | Enable | Service | Needed for a clean compute job |
|---|---|---|---|
| PGRAPH top level `0x400100` / enable `0x40013c` (+ `0x400138`, `0x400130`, `0x400124` non-stall) | 3.3 rows 15, 22 | `_nv032696rm`: reads `0x400100`, traps `0x400704/0x400708/0x40070c`, `0x400110`; disables/enables GR FIFO access via `_nv033529rm`; per-bit handling of 0x1, 0x2, 0x10, 0x40, 0x80, 0x100, 0x10000, 0x80000, 0x100000, 0x200000; clears by writing the bit back | not hit when nothing faults; a minimal driver must at least read, log, clear and RC the channel, or the engine stalls on the first error |
| bit 0x80000 FECS | `0x409c24 = 0xe0002` | slot +0x1e0 `_nv032475rm`: `0x409c18` status, clears through `0x409c20`; FECS exception / watchdog / ctxsw log | needed to observe ctxsw failures |
| bit 0x200000 exception | `0x400108`, `0x400118`, per-unit enables | slot +0x308 `_nv032269rm`: `0x400108`, unit status `0x404000`, `0x404600`, `0x404490` (re-armed with bit 30), per-GPC/TPC walkers `_nv032280rm`, `_nv032296rm`, `_nv032287rm`, `_nv032278rm` | SM exceptions (CUDA device asserts, illegal instruction) arrive here |
| bit 0x1 notify / 0x10000 | sw_non_ctx_load defaults | `_nv032696rm` → notifier delivery | CUDA uses semaphores and non-stall interrupts for completion: the non-stall path (`0x400124 = 2`, interrupt-engine dossier) matters more than the stalling notify |
| FECS/GPCCS Falcon IRQs | `IRQMSET 0xffd2`, `IRQDEST 0xfff2` | routed to host through PGRAPH bit 0x80000 | - |
| MMU faults on GR | KernelGmmu | `mmu/gr_fault.rs` records per-context history | fault path, not GR |

## 7. Open questions

| # | Question | How to settle |
|---|---|---|
| 1 | Decomposition of the observed 0xea7000 total. The handler and the global buffer size rules are in 3.5 "Global buffer sizes". Still open: which buffers a compute channel lists, their page sizes (the alignment `0x20801218` adds follows the page size, which for video memory depends on the physical address of each allocation), and the GV100 patch and GFXP sizes | find the Subdevice export entry with method id 0x20800a32 in `.rodata` (NVOC export table) and read its function; cross-check with `GRinfo` fields |
| 2 | Bodies of slot +0x168 (global buffer commit, register and patch modes), +0xd48 `_nv031689rm`, +0xa48 `_nv033196rm`, +0x1148 `_nv033228rm`, +0x1008 `_nv031591rm`, +0xbb0 `_nv033574rm` | read each at [A]; the transcript 170373-170702 and 177352-177357 is the oracle |
| 3 | `_nv033190rm` (context from golden): which header words and per-context fixups are written after the copy; patch buffer entry format | read `_nv033190rm`, `_nv033819rm`, `_nv033809rm`, `_nv031767rm`; a BAR2 capture of a second channel allocation would be the physical oracle (BAR2 `rep movsb` payloads are not in the current trace) |
| 4 | Instance block GR fields written by `_nv040021rm`/`_nv040013rm`/`_nv019334rm` (engine WFI pointer, VEID, subcontext PDB slots) | FIFO dossier; PRAMIN/BAR2 writes around line 177785 in the full trace |
| 5 | Graphics InitLocked register accesses (hidden by 1,065,268 lost events) | run `_nv033662rm` and `_nv033193rm` in the existing instruction emulation harness with register hooks |
| 6 | Which control first triggers `_nv033633rm` in PostLoad, and what KernelGraphics slot +0x198 does | resolve KernelGraphics HAL slot +0x198 in `reports/gv100-engine-hal-bindings.json`; breakpoint-style emulation of `kgraphicsLoadStaticInfo_KERNEL` |
| 7 | FECS prepare writes before the PMU request (`0x409044`, `0x409014 = 0xffffffff`, `0x409840 = 0xffffffff`, `0x40910c = 0`) attributed to FECS object slots +0x70 / flcn +0x128 and `_nv027634rm` only by register constants | read `_nv027343rm` callees at [A] |
| 8 | Method 1 semantics (save vs. unload) and whether FECS requires it before the first runlist switch | FECS ucode disassembly (netlist region 1) or a hardware experiment skipping it |
| 9 | Whether the golden sequence works with a CPU (BAR2) copy instead of the 274-kick CE transfer, and whether flag `GPU+0x4de2` is the only selector | read `_nv044027rm` selection logic; hardware test |
| 10 | Closed symbols of `kgrobjConstruct_IMPL`, `kgrctxAllocCtxBuffers_IMPL`, `kgrctxMapCtxBuffers_IMPL`, and the handler of `GR_SET_CTXSW_PREEMPTION_MODE` (CUDA sets CILP) including whether CILP needs the PREEMPT buffer on GV100 | class descriptor table for 0xc3c0 in `.rodata`; users of control id 0x20801210 |
| 11 | Region 8-14/19-33/52-55 consumers (ctxsw register lists): none reach BAR0 in the transcript; are they needed without PM/perf/regops? | xrefs to `_nv032983rm` callers with those ids |
| 12 | 3D flag `Graphics+0x160c` is 1 on the traced board (all four size methods issued). Can a compute-only bring-up clear it safely (it also shrinks method init and exception enables)? | emulate `_nv033662rm` to see what sets it (`GRinfo+0x548`); compare golden images with and without on hardware |

## Graphics Load verification (2026-11-19)

Added by the agent that implemented `gpu/gr_load_sequence.rs`. Evidence labels as in the head of this file; [E] here means original instructions executed by `tools/check_gpu_graphics_load_binary.py` on state the original constructors and InitLocked produced in the same emulation. Assembly was read from a capstone listing of the relocated object (`--disassemble`); `_nv033549rm` and `_nv033433rm` were cross-checked with REA Ghidra `procedure_assembly`. Full tables: `reports/gpu-graphics-load-validation.json`, `reports/gpu-graphics-load-original.json`.

### What was settled

| Item | Result | Evidence |
|---|---|---|
| Transcript range of Graphics Load | lines 156720-158348 (1,629 accesses). The original run in emulation equals the transcript on all 1,102 lines outside the ZBC service; no lost-event marker inside | [E], [T] |
| Section 3.3 order of rows 1-27 | confirmed, with the corrections below | [A], [E], [T] |
| Non-ctx load | 338 writes at 156740-157077, not 156740-157083; 157078-157082 are the idle wait, 157083-157084 KernelGraphics+198 | [E], [T] |
| Row 10, KernelGraphics+198 | `_nv041053rm(gpu, kgr, 0)`: reads 0x409044 through +180 `_nv041021rm`, writes it back with bit 31 clear, stores KernelGraphics+1a9 = 0 | [A], [T] |
| Row 4, MemorySystem+af0 | `_nv045272rm`: +af8 `_nv045271rm` (`_nv045270rm`, +b00 `_nv046031rm`), +b90 `_nv045789rm` (`_nv045788rm`) | [A], [T] |
| Row 18 slot bodies | +750 `_nv031926rm`, +7c0 `_nv031920rm`, +7d0 `_nv031922rm`, +7d8 `_nv031915rm`, +7e0 `_nv031918rm`. Each stores three bytes in the GraphicsManager record (+20, +110, +e8, +138, +160) and, when enabled, writes one TPC broadcast register and waits for every TPC to read back clear. The fourth writes nothing because Graphics+15c9 is set | [A], [T] |
| Row 19 | `_nv032397rm`: PPC+38 for every PPC (18 on this board), only with Graphics+160c | [A], [T] |
| Row 24 | the LTC and the `0x4180xx` writes with their idle waits (157715-158241) all come from MemorySystem+fa8 `_nv045299rm`, which calls back into Graphics. `_nv033722rm` is not a PGRAPH ZBC routine: it queries an LPWR feature (`_nv042917rm`) and, when supported, repeats the MemorySystem call around a PMU exchange; on the traced board it returns 0 without an access | [A] caller, [D] service |
| Row 26 | `_nv037825rm` calls Graphics+14c8 (`_nv033561rm`, returns 0x56 on GV100) unless dword +38 of the base object at Graphics+100 is -1, which its constructor `_nv037808rm` stores | [D], [E] |
| `_nv033665rm` | returns 0 whatever `_nv033664rm` returned and stores Graphics+1620 = 1 in both cases | [A] |
| Graphics slot table | the slots below +8c0 are bound by `_nv005883rm(object, unused, chip)`, called from the class initializer `_nv005687rm(object, RM, chip)`, which also stores the base pointers at +188..+1b8 | [E] |
| Property initializer argument order | `_nv005782rm` (Graphics), `_nv005822rm` (OBJGMMU) and `_nv005812rm` (OBJBUS) take (object, RM, chip); the others checked take (object, chip, RM). `reports/gv100-engine-hal-bindings.json` ran all of them with (chip, RM), so its property values for these three classes are wrong. Correct Graphics values: +158f, +1590, +159b, +15c0, +15c1, +15c9, +15cc, +15df = 1 | [E] (`--binder-order`), [T] for +15c9 |
| GPC geometry | GPC+2608: bits 4:0 = TPC count (record +0), bits 20:16 -> record +4 (4 on this board, from `0x40028` at +910). The register itself is not in the transcript | [A], [T] for the two fields |
| TPC masks | fuse words `0x21c38 + 4*gpc` through the GPU+1e78 object's +100 function, called by OBJBUS `_nv018518rm`; GPC mask through its +118 function with id 0xff000034 (`_nv018499rm`) | [D], [E], [T] lines 166291-166335 |

### The 3D byte (open question 12)

Graphics+160c cannot be clear on a GV100 through any original path. Stores to +1608..+160f:

| Function | When | GV100 |
|---|---|---|
| `_nv033433rm` (Graphics+1348) | two unconditional dword stores of 0x01010101 [A, REA]; called from PreInitLocked when PMC bit 12 is set and from `_nv033662rm` (after its 0x400100 write, and once more on the path that first resets Graphics); two calls in the emulated preparation | bound |
| `_nv033662rm` | clears +160c, +160d, +160f when GRinfo+548 == 0 [A] | GRinfo+548 counts GPCs accepted by Graphics+cd0; `_nv033254rm` returns 1 for every GPC [A], so never with a GPC present |
| `_nv034047rm` (GraphicsManager+188 on other chips) | sets +160c, +160d, +160f from an argument | GV100 binds `_nv034046rm`, which returns 0x56 [A] |
| `_nv033432rm` (other Graphics+1348 body) | from bits of 0x400614 | not bound |

No registry key and no class or capability check is involved. With the byte cleared by hand the original's load is a subsequence of the traced one: 232 of 1,102 accesses disappear (TPC counts and tile map of row 11, part of row 17, rows 19, 21 and 24, the 3D enables of row 20, and entries of the clock-gating pass). That is a deviation from the original, and whether FECS and a compute channel work without those writes is not established.

### What kernel wiring needs

| Topic | Content |
|---|---|
| Earlier levels | level-3 reset with PMC bit 12; BAR0; the FIFO engine table (for `_nv027871rm`); the two KernelGmmu buffers; `GPU+911` |
| Object state | every field of `gr_load_sequence::Inputs`. Their producers (`_nv031719rm`, `_nv033662rm`, `_nv033193rm`, `_nv033212rm`, `_nv031723rm`) exist only inside the harness; InitLocked reads GPC+2608, GPC+c30/c34/c38, 0x1070, 0x40960c, 0x500920 and writes 0x400100 |
| PMU and firmware | none for the load: FECS and GPCCS stay halted; the traced run has no PMU access inside 156720-158348 |
| Services to provide | FIFO engine status, VBIOS override table, MemorySystem ZBC (or the 3D byte question above), LPWR feature query, `_nv027641rm`, GPCCS +80, `_nv033505rm` (`gpu/clock_gating.rs`), time |
| Left on hardware | interrupt and exception enables (0x400100 cleared, 0x40013c/0x400138/0x400130/0x400118/0x400108 = 0xffffffff, 0x400124 = 2, 0x409c24 = 0xe0002), 0x400500 = 0x10001, buffer addresses in PFB and GPC, per-GPC counts, per-TPC SM enables, gating tables |
| Unload `_nv033671rm` -> `_nv033670rm` [D, not implemented] | 0x400500 = 0; with flag 1 and Graphics+e68: `_nv033702rm`; TPC+508 = +50c = 0; GPC+2c90 = +2c94 = 0; Graphics+da8; 0x40013c, 0x400138, 0x400118, 0x400130, 0x40011c, 0x400134, 0x400124 = 0; Graphics+bf8; `_nv027643rm` (FECS) and GPCCS +88; Graphics+1591 = 0. It turns reporting off and leaves the netlist, address and count writes in place |

Not reproduced in Rust: the ZBC service, `_nv033722rm` past its query, `_nv033633rm`, `_nv033468rm`, VBIOS override entries, MIG, and the branches listed in `gr_load_sequence::Refused`.

## Graphics Init, ZBC and Unload verification (2026-11-19)

Added by the agent that implemented `gpu/gr_init.rs`, `gpu/memsys_zbc.rs`, `gpu/gr_zbc.rs` and `gpu/gr_unload.rs`. Labels as in the head of this file; [E] means original instructions executed by `tools/check_gpu_graphics_{init,zbc,unload}_binary.py`, which reuse the emulator of the load harness. [A] is a capstone listing of the relocated object; `_nv045299rm` was also read with REA Ghidra `procedure_assembly` (ev_6973066b...) and the callers of `_nv033722rm` with `procedure_callers` (ev_9f011d86..., 8 callers). Nothing here ran on hardware. Reports: `reports/gpu-graphics-init-validation.json`, `gpu-graphics-zbc-validation.json`, `gpu-graphics-unload-validation.json`.

### What was settled

| Item | Result | Evidence |
|---|---|---|
| GraphicsManager geometry record | filled by OBJBUS+300 `_nv018541rm`: reads 0x120070, 0x120078 (GPC count), 0x22430 (GPC count for fuse masks), 0x22438 (OBJBUS+664), 0x22434 (TPCs per GPC) | [D], [E], [T] 37599-37603 |
| InitLocked access order on a GV100 | R 0x200; per GPC: R GPC+2608, fuse query 0xff000034 twice, fuse read 0xc38+4*physical; per GPC: R GPC+c30, +c34, +c38; W 0x400100 = 0xffffffff; R 0x1070; R 0x40960c; R 0x500920; then `_nv019166rm` | [E] only: the transcript has lost events there (138651-138667) |
| Record fields | +0 = GPC+2608 bits 4:0; +4 = bits 20:16; +1c = +0 (Graphics+cd0 `_nv033254rm`); +18 = ~fuse word & TPC mask; +8 = PPC units counted while fewer TPCs than +1c were seen; +20../+30.. popcount and low byte of GPC+c30+4n | [A] for `_nv033254rm`, `_nv032945rm`, `_nv033986rm`, `_nv018499rm`; [D], [E] |
| GRinfo+55c | GPU+420(0x16) = 4, stored by `_nv031721rm`; not from a register | [D], [E] |
| GRinfo+528 | 0 on GV100: its writers `_nv031807rm`/`_nv031808rm` are bodies of other chips | [D], [E] |
| Tile map | `_nv033211rm`: GPCs sorted by TPC count (descending, stable), error diffusion with denominator GPCs x largest count x (1 or 2); row offset GRinfo+544 from the prime list at `.rodata`+0x4ce8a88 with the fixed exceptions for 5, 7, 10, 11, 13, 14, 15. Registry `RMFermiScreenTileRowOffset` is overwritten by `_nv033193rm` | [D], [E] 316 rows |
| Registry | 83 keys are read by the constructors and InitLocked; only `RMZcullEqualScreenDistOnFS` changes state the load reads (Graphics+15ca) | [E] each key set to 1 and 5 |
| SM-id step | Graphics+b18 `_nv033220rm` runs between the 0x40960c and 0x500920 reads, has no register access and fails with 0xffff on PPC words that disagree with the TPC counts | [D], [E]; not implemented |
| ZBC service | section 3.3 row 24: all 527 lines come from MemorySystem+fa8 `_nv045299rm`; its chain is in the ZBC report. Default tables are `.rodata` constants (three colours, two depths, three stencils), written to the LTC broadcast unit 0x17e000 (+338 index, +33c..+348 colour, +34c depth, +204 stencil) and to GPC broadcast +c/+3c/+78/+b4, +10c, +158 (+4*index) with format fields in +100.., +14c.., +198.. | [A] `_nv045299rm`, `_nv045294rm`; [E]; [T] 157715-158241 exact |
| FIFO status lines | seven queries in the load range, not one: 14 lines (the six idle waits of the ZBC service add 12) | [E], [T] |
| `_nv033722rm` | called nine times per load; records the ZBC writes as an OBJSEQ script and hands it to the PMU when LPWR control 0 supports feature bit 1; on the traced board no PMU access follows | [D], [T]; the producer of the answer and the PMU request layout are open |
| Unload | `_nv033671rm` waits for idle, clears Graphics+1620 and runs `_nv033670rm` whatever the wait returned; call order of the body read in the listing | [A], [E] 173 rows; no transcript |
| Harness binders | the parent-class binder `_nv005997rm` takes the sub-object (Graphics+100, MemorySystem+100, OBJGMMU+e8, OBJBUS+e8); fixing that and pinning the binder lists left all four oracles byte-identical | [E] |

### Kernel wiring of a "Graphics Init + Load + Unload" bring-up level

| Topic | Content |
|---|---|
| Earlier levels | level-3 engine reset with PMC bit 12 set; BAR0; level 4 BAR2 and placement (for the two fault buffers); level 6 FIFO state for the engine status query. No PMU, ACR or Falcon start is needed: FECS and GPCCS stay halted |
| Register preconditions | 0x200 bit 12 set (else InitLocked resets Graphics, refused); 0x409b00 bit 31 clear or the idle waits poll; the fuse object functions: on the traced board the fuse read is register 0x21000 + offset (0x21c38 + 4*gpc) and the query 0xff000034 answered 0 (all GPCs present); how the query is computed is not established |
| Order | `gr_init::bus_geometry`; `gr_init::init_locked`; `memsys_zbc::Tables::allocated()`; `gr_zbc::load(.., flags 0, done false)`; `gr_unload::unload(.., flags 0, done false)` |
| Allocations | the load needs the two KernelGmmu buffers (KernelGmmu+410 and +408): 0x10000 bytes each on the traced board at 0x7fdf80000 and 0x7fdf90000 (requests already in the placement model's order; this level only needs their addresses, target and size, it does not write them). The MemorySystem ZBC tables and the GRinfo records are CPU state (`Tables`, `Geometry`), no GPU memory. The netlist record comes from the container |
| Services still unavailable | FIFO engine status `_nv027871rm` (reads 0x3080 and 0x2640 on the traced board); the VBIOS override table `_nv000194rm`; the LPWR query `_nv042917rm` (a `true` answer after the ZBC step is refused); `_nv027641rm` and GPCCS +80 at load; `_nv027643rm` and GPCCS +88 at unload (in emulation on constructed-only Falcon objects: read CPU interface word +48, 1 us delay, write +14 = 0xffffffff; not verified); clock gating `_nv033505rm` (`gpu/clock_gating.rs` with its providers); time and yield; the SM-id tables, the `_nv019166rm` registration and the Graphics timer callback of InitLocked |
| Expected on the traced V100 | InitLocked: 28 register reads, 12 fuse queries, 6 fuse reads, one write; geometry 7,7,7,6,7,6. Load: the 1,629 accesses of lines 156720-158348 (given the same read values), status 0, ZBC status 0, feature bytes 1,1,1 / 1,1,1 / 1,1,1 / 1,1,1 / 0,0,0, GRinfo+608 = 0x40. Unload with flags 0: 5 reads of the idle wait, 0x400500 = 0, 92 TPC/GPC writes, read 0x12006c, 32 LTC writes, 8 enable writes, status 0 |
| State left behind after the unload | everything in `leaves_programmed` of the unload report: netlist register values, buffer addresses in PFB and GPC, floorsweep counts and tile map, unit exception enables, the ZBC tables, 0x4188a4 bits, clock-gating tables, 0x400108. Interrupt enables 0x40013c/0x400138/0x400130/0x400124/0x400118/0x40011c/0x400134 and 0x409c24 are zero and 0x400500 is 0. Whether the original driver's own first open is indifferent to that residue is expected (it rewrites all of it in its own Load) but not tested |

Not reproduced in Rust: the SM-id tables, the restore mode of the ZBC service, the PMU path of `_nv033722rm`, both Falcon unload functions, `_nv033702rm`, PreUnload/PostUnload, and the items each module's `Refused` lists.

## Bring-up level wiring (2026-11-19)

Added by the agent that wired `src/nvidia/kernel/gr_bringup.rs` (bring-up level 7: Graphics InitLocked producers, StateLoad with the ZBC service, StateUnload, between the host load and the host unload of level 6). Labels as in the head of this file; [E] means original instructions executed by `tools/check_gpu_graphics_level_binary.py` (rows named by letter) or `tools/check_gpu_graphics_init_binary.py`; [A, REA] is REA Ghidra `procedure_assembly` with its evidence id. Nothing here ran on hardware. Report: `reports/gpu-graphics-level-validation.json`. The ACR level moved from number 7 to number 8 on the same day; `bringup=7` calls no ACR routine.

### What REA and emulation settled, per provider

| Provider | Original function(s) | Result on a GV100 | Evidence |
|---|---|---|---|
| FIFO engine status (seven queries per load, two words each) | `_nv027871rm(gpu, OBJFIFO, 0xd334df00 \| instance, 0, &busy, 0)` with a zero seventh stack word (call site in `_nv033729rm`): `_nv040300rm` (PBDMA list of the engine, column 0), KernelFifo+1b8 `_nv040256rm` (column 3), OBJFIFO+3e8 `_nv027923rm` (reads `0x3080 + 4 * first PBDMA`, nothing else with null outputs), OBJFIFO+400 `_nv027859rm` (column 1, reads `0x2640 + 8 * id`), OBJFIFO+3f8 `_nv028084rm` | `busy` is bit 15 of the engine status word; a failed lookup returns 0x1f and leaves `busy` untouched. On the traced V100: `R 3080`, `R 2640` | [A, REA] `_nv027871rm` (ev_d0a8332b...) and the call site (ev_c4f9ddf7...); [D] the three leaf bodies; [E] 161 rows E on the original engine table of the board (row T); [T] the seven pairs |
| VBIOS override table (step 8) | `_nv000194rm`: offset from `_nv059988rm` = OBJVBIOS+438, plus OBJVBIOS+124c when above OBJVBIOS+1250; version byte through `_nv060166rm`; version >= 0x20: header "4b" (version, header size, entry size, entries), entries "1b2d", only those with a non-zero id byte are returned; older: one "5d5d" record. Zero offset: status 0xffff. OBJVBIOS+438 is dword 24 of the BIT token 'P' version 2 data (`_nv037435rm`, formats "81d".."25d" by data size); +124c is `_nv059989rm` (offset of an image of code type 0xe0 less the length of the legacy image); +1250 the length of the first image of code type 0 (`_nv059933rm`) | The V100 image has such a table: BIT at 0x1b0, 'P' data 0xa0 bytes at 0x2be, dword 24 = 0x21a33, +124c = 0x11800, +1250 = 0xe400, table at image offset 0x33233 = `20 04 09 20` with 32 entries whose id byte is zero. `_nv000194rm` returns status 0, version 0x20, **0 entries**, so `_nv033629rm` writes nothing, as the transcript shows. The earlier assumption "no table" was wrong; the outcome is the same | [A] format strings (REA `read_bytes` ev_3804ba15... and the object's `.rodata`), store `mov %rax,0x438(%r12)` at `_nv037435rm`+0x16ae; [D] the routines; [E] rows V (140), W (120), D (48) and, on the image captured from the board (`target/physical/prom-b3.bin`), rows WP and VP; [T] no write between lines 157077 and 157078. The +1250 rule is [D] only |
| LPWR query behind `_nv033722rm` | `_nv042917rm(gpu, Lpwr+11c0 object, 0, 2)`: bit 0 of the object's dword +e0 and bit 1 of +130. The object is created by the Lpwr constructor (`_nv042751rm` -> `_nv021616rm`), which stores +e0 = 0x1ffff7 and then clears bits; with the Pmu object absent or Pmu+5de clear it clears all of them (`_nv042920rm`). No routine sets a bit of +e0 later | Pmu+5de is never set on a GV100: its writers are bodies of Pmu+330/+340 for other chips; GV100 binds `_nv052503rm` and `_nv052489rm`, which do not store it. So +e0 = 0 from construction on and the query is false whatever +130 (0x53fc9fbe) holds; that is why the traced run took no PMU path. It cannot differ between first opens (no register, registry or PMU reply is involved) | [A, REA] `_nv021616rm` (ev_c1010339...), `_nv014037rm` (ev_a896eb0e...); [E] rows Q (the two Pmu functions leave every tested byte 0) and P (nine cases; the query is true only with the counterfactual Pmu+5de and +5e4 set); [T] no PMU access after line 158241. Not established: whether code outside the Lpwr region writes +e0 through an untraced pointer (no OR-type store to displacement 0xe0 exists in the object) |
| Falcon functions at load | `_nv027641rm(gpu, FECS)` and GPCCS+80 `_nv029884rm`: both `_nv028572rm(gpu, falcon, 0)` | No register access. The routine stores the register base at Falcon+548 (0x409000 / 0x41a000, from Graphics+1858 through Falcon+1a0 `_nv027554rm` / +1b8 `_nv029814rm`), finds no class of the GPU's class list for the engine and, with Falcon+3b7 clear and +3a2 set, returns 0xffff, which `_nv033664rm` does not test | [A, REA] `_nv028572rm` (ev_93216b45...); [E] rows X (L); [T] lines 158244 and 158245 are adjacent |
| Falcon functions at unload | `_nv027643rm(gpu, FECS, flags)` and GPCCS+88 `_nv029887rm`: Falcon+90 `_nv028773rm` -> `_nv028772rm` -> `_nv028467rm(gpu, falcon, 0)` -> `_nv028539rm`, `_nv028746rm` | Per Falcon: read base+48; write it back with bits 1:0 clear only if that changes it; 1 us delay; base+14 = 0xffffffff. Status 0; `flags` selects nothing in this state. So with both Falcons halted and no firmware: interface enables off and every Falcon interrupt masked | [A, REA] `_nv028772rm` (ev_17fb6e67...); [E] rows X (U), 64 cases over interface words and flags; no transcript. `_nv029887rm` itself is [D] |
| Fuse query 0xff000034 and the TPC words | OBJFUSE+118 `_nv029006rm`: id 0xff000034 is fuse word 0xc1c, shift 0, mask 0xffffffff; OBJFUSE+100 `_nv029045rm`: with GPU+4de4 clear the Jtag function `_nv039060rm` (register 0x1373a0; bit 3 clear asserts) and then register 0x21000 + offset | Register 0x21c1c, 0 on the traced V100 (every GPC present); TPC words at 0x21c38 + 4 * GPC | [D]; [E] rows F (96; the OBJFUSE binder `_nv005974rm` binds both); [T] lines 166286-166335 show `R 1373a0`, `R 021c1c`, `R 021c38..` |
| SM-id table step of InitLocked | Graphics+b18 `_nv033220rm`, `_nv033477rm` (score of a TPC removal), Graphics+a90 `_nv032985rm` | Implemented in `gpu/gr_init.rs`: union of the PPC masks per GPC, one round per TPC taking the first TPC with the best score, then the position of each TPC among the fuse-mask bits. InitLocked's status is now right in every oracle row, including the 27 rows where the step fails (0xffff, or 0x40 from Graphics+a90) | [D]; [E] init oracle, 316 N rows with the table of GRinfo+578 compared per TPC |
| Clock-gating pass at the end of the load | `_nv033505rm` | No required parameter is left open: Lpwr+269 (2 bytes), +280 = 0 and +272 = 1 in the corrected bindings report; the Graphics register object's table offsets are BAR0 offsets on this board; Graphics+c78 is the GPC count of the bus query. The remaining statement of the providers report (three unfollowed stores with displacement 0x269 in routines of other objects) is unchanged; the transcript shows the pass writing at Load (158245-158348) | [E] `reports/gpu-clock-gating-providers-validation.json`; [T] |
| The two buffer addresses | The load reads OBJGMMU+410 and +408 (GPU+1f88 is OBJGMMU, not KernelGmmu as the table above labels it). `_nv029562rm` allocates +408 ("MMU read", tag 0x84) first and +410 ("MMU write", tag 0x85) second, 64 KiB each | `placement::Placement::mmu_write_page` (0x7fdf80000 on the traced board) is the first buffer of the load and `mmu_read_page` (0x7fdf90000) the second; target 0 and flag 0 for framebuffer memory (`_nv040815rm`, `_nv043734rm`) | [D]; [E] placement oracle and the load oracle; [T] lines 156726-156737 |
| GPU+22e8 object (Pmgr), row 12 of 3.3 | `_nv051499rm(gpu, Pmgr)`: runs a VBIOS script (`_nv000303rm`) only with Pmgr+21c0 set and Pmgr+2c8 clear | Pmgr exists on a GV100 and its property initializer `_nv005851rm(object, RM, chip)` stores +2c8 = 1, so the call returns 0 at once. The load harness had no Pmgr object, which hid the call | [A, REA] `_nv051499rm` (ev_03e3763c...); [E] rows M; [T] no access between lines 157127 and 157128 |

### Corrections to earlier sections

| Earlier statement | Correction |
|---|---|
| Unload note: the GPCCS sequence read base 0 "because no Falcon PreInit or Init ran" | The cause was the harness: it answers every dynamic cast with its argument, so the Falcon creators read their HAL selector from a word of the Graphics object. With the cast to the two HAL-owner classes answered properly (`tools/check_gpu_graphics_level_binary.py`) both Falcons get their base at the load call. No oracle row depended on it: the load and unload oracles use fixtures for the four functions |
| "KernelGmmu+410 / +408" | OBJGMMU+410 / +408 (GPU+1f88) |
| `_nv000194rm`: "status or table; the traced run shows no override write" | status 0, version 0x20, no entry with a non-zero id |

### The level

| Topic | Content |
|---|---|
| Order | no write: registry and GPU bytes, netlist region 6 from the container, the VBIOS image through the PROM window (0x300000..0x37ffff, reads only) and its override table, `gr_init::bus_geometry`, a dry pass of InitLocked (its write withheld), every refusal of the load and unload; then InitLocked, the load, read-back notes, the unload, read-back notes; then level 6's host unload, BAR2 teardown, PMC enable and bus mask as saved |
| Checked against the transcript | with the level's own providers (engine table of the board, VBIOS table 0x20/0, LPWR false, Falcon no-ops, clock gating) the Rust load equals all 1,629 lines 156720-158348 with no line left to a placeholder (`gpu::gr_init::tests::level::the_level_providers_reproduce_every_line_of_the_traced_load`); the unload makes 8 reads and 135 writes |
| Inputs taken as constants with their evidence | Jtag+108 = 1 [E lsfm report]; OBJMC, Lpwr, Lpwr+11c0, Pmgr present [spine table]; MemorySystem+8cb2 = 1, +1339 = +8cd0 = 0 [E zbc report]; OBJRC+164 = +168 = 0 (no error being reported; [D] writers are the error reporting routines, [T] the traced run took the idle waits); GPU+911 as first open stores it |
| Not reproduced | Graphics PreInitLocked and everything of the original between InitLocked and StateLoad; the FIFO registration and timer callback at the end of InitLocked; entries of a VBIOS override table (refused); the image length OBJVBIOS+2f0 (a table read past the image list is refused); GPU+4de4 fuse answers (refused) |

## Addendum 2026-11-20 (main session, REA): where the golden context is created

Question left open by the channel-slice requirements: is the golden context image created when the
compute object (class 0xc3c0) is allocated, or when UVM binds the channel's resources?

- [A, REA Ghidra `procedure_callers`] `_nv031604rm` (the golden-image builder named in the earlier
  sections) has exactly two resolved callers: `_nv031578rm` and `_nv033820rm`.
  - `_nv031578rm` has one resolved caller, `_nv034089rm` (graphics object construction path; also
    referenced from the class routine `_nv006516rm`).
  - `_nv033820rm` has one resolved caller, `_nv057863rm`, the handler of control `0x2080012b`
    (PROMOTE_CTX), which UVM's `bind_channel_resources` issues.
- [D] Both callers test the same predicate, the function at vtable +0x1a0 of the same kind of object
  (the channel's VA space; in public source this is "externally owned"), with opposite polarity:
  - `_nv031578rm`: `if (predicate == 0) _nv031604rm(...)` — at object allocation, only when the VA
    space is NOT externally owned.
  - `_nv033820rm`: `if (object != NULL && predicate != 0) _nv031604rm(...)` — at PROMOTE, only when
    it IS externally owned.
- Consequence for the workload: libcuda's channel VA space is externally owned (flags 0x48), so the
  0xc3c0 allocation does not build the golden image; the first PROMOTE_CTX from UVM does. The
  traced run agrees in order: the golden-context register burst follows the channel registration.
- Evidence limits: the call graph is Ghidra's resolved references (indirect callers would not
  show); the polarity is decompiler output, not yet read at instruction level; the identity of the
  +0x1a0 predicate is from the public-source analogue.
