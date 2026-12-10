# R1: alloc of class 0xc997 (ADA_A, 3D) on AD106M, stock 580.178.04

Evidence: [S] public open-gpu-kernel-modules 580.178.04 (`kernel_graphics_object.c`); [O] capture `captures/gfx580/gl-vk-probe.1.jsonl`, `vkcube-display.1.jsonl` (single run each); [A] binary: confirmed for the CPU-side chain (see Binary check).

## Observed userspace sequence [O] (gl-vk-probe.1, steps 278-318)
1. Support objects: 0x9072 x4, 0x902d, 0xc7b5 x3, 0xa140 (all status 0).
2. 0x906f0101 control x4 (channel), 0x79 alloc x5 (event objects).
3. **alloc 0xc997**, 16-byte params in the descriptor table (`ResourceDescriptor class 0xc997, parameter_size 16, flags 0xa173, parent KernelChannel group`), status 0.
4. 0x906f0101 x6, then `0x801707` FIFO_GET_ENGINE_CONTEXT_PROPERTIES, `0x20801208` GR_CTXSW_ZCULL_BIND (24 B), `0x20801210` GR_SET_CTXSW_PREEMPTION_MODE (32 B).
`GPU_PROMOTE_CTX` is not in the userspace trace: the kernel issues it internally (to GSP on Ada).

## What the kernel does for the alloc [S]
`kgrobjConstruct_IMPL`: require pKernelChannel; `kgrctxFromKernelChannel` -> add object as dependant of the GR context; per GPU (BC only): route KernelGraphics (MIG handle via `kgrmgrCtrlSetChannelHandle`), then `_kgrAlloc`:
1. static info must exist; GPC mask popcount > 0 (else INSUFFICIENT_RESOURCES);
2. `kgrobjSetComputeMmio` (compute classes only; 3D skips);
3. `kgraphicsInitializeDeferredStaticData`;
4. if `kgrctxShouldManageCtxBuffers`: `kgraphicsAllocKgraphicsBuffers`, `kgrctxAllocCtxBuffers`, `kgrctxMapCtxBuffers`;
5. `kgrctxIncObjectCount(classNum)`;
6. `kgrobjPromoteContext`: `kgrobjGetPromoteIds` -> per id `kgrctxPrepareInitializeCtxBuffer` (+ `kgrctxPreparePromoteCtxBuffer` if bAttemptPromote) -> one `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (engineType = GR(instance), hChanClient, hObject = channel) -> `kgrctxMarkCtxBufferInitialized`.
On failure `_kgrobjDestruct(bDestructor=false)` unwinds. Free path: `kgrobjFreeComputeMmio`, `kgrctxDecObjectCount`, `kgrctxUnmapCtxBuffers` if `kgrobjShouldCleanup`.

## Already in Rust
0xc997 is in `profile/*/class_db.rs` (`Gr(0x1)`), `tables.rs` ResourceDescriptor, `gsp_bringup.rs:2580`, `gsp_route.rs:84`, `ga10x.rs:233`. The existing dossier `analysis/closed-driver-580/graphics.md` covers the GV100 (non-GSP) chain; the Ada GSP chain differs (ctx buffers allocated by CPU-RM, PROMOTE_CTX RPC to GSP).

## Open (not answered here)
- Which promote ids Ada returns (`kgrobjGetPromoteIds_HAL`, ADA/GA10X HAL) and the 3D-only buffers (RTV, PATCH, ZCULL, PM) vs compute.
- Binary check: `nv-kernel.o_binary` is a relocatable object; the built-in lifter gave `_nv041197rm` (0x6aefa0) with unresolved calls, so it did not confirm the constructor. Needs relocation-aware reading (r2/objdump -r) or Ghidra deep engine.
- Does the Rust GSP path issue PROMOTE_CTX with these entries? Compare to `kernel/gsp_bringup.rs`.

## Binary check [A] (2026-12-09, nv-kernel.o_binary sha 5269a23f...)
`_nv041197rm` = `.text+0x6aefa0`, size 0x6ff (nm -S). Callees in relocation order (objdump -dr): `_nv041110rm`, `_nv053877rm`, printf-wrapper `_nv031478rm` (+rodata 0x4cefdf0), HAL thunk, `_nv041001rm`, thunk, `_nv041075rm`, `_nv041132rm`, `_nv041126rm`, `_nv041207rm`, `_nv031424rm` ... Names per the earlier dossier (`analysis/closed-driver-580/rmapi-channel-slice-rea-notes.md` Q1.1):
- `_nv041209rm` = kgrobjSetComputeMmio, `_nv041031rm` = kgraphicsInitializeDeferredStaticData (guarded by `cmpb $0,0x4de3(gpu)`)
- `_nv041001rm` = kgraphicsAllocKgraphicsBuffers, `_nv041075rm`/`_nv041132rm` = kgrctxAllocCtxBuffers/MapCtxBuffers
- `_nv041126rm` = kgrctxIncObjectCount, `_nv041207rm` = kgrobjPromoteContext
Result: the five-call core of `_kgrAlloc` (Alloc/Map ctx buffers, IncObjectCount, PromoteContext) is present in the same order as the public source [S]; the function is class-agnostic (0xc997 reaches it through its descriptor, `class_info_symbol __nvoc_class_def_KernelGraphicsObject`). Confirmed: **source and binary agree on the CPU-side chain**.
Not matched by the public source: a closed-only tail (dossier step 8): after the lock release, internal Alloc of class 0x91 {classNum} via slot `obj+0x200`, handle kept at `obj+0x228`. On a GSP client (Ada) whether this tail runs on the CPU side or is part of what GSP does is NOT established here (only GV100 was traced).
Caveat: my first lifter run on `_nv041197rm` only showed the first block (its call `sub_6af01d` is the `_nv041110rm` relocation); it was truncated, not wrong.
