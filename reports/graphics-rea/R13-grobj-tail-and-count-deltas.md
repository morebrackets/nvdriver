# R13: closed graphics-object tail (class 0x91) and stock-vs-nvidia_rs count deltas

Tags: [O] observed (capture / disassembly bytes), [A] static analysis, [S] source of nvidia_rs. Read-only: no hardware, no module, no driver edits.

## 1. Class 0x91 and the kgrobj tail

- [A] `kgrobjConstruct_IMPL` (`_nv041197rm`) calls vtable slot 0x200. `_nv005918rm` (0xc1f810) fills slots 0x1f8/0x200/0x208/0x210 by rmVariantHal index.
- [A] Slot 0x200 is `_nv041195rm` (0x621a40) only for HalVarIdx 2 (PF_MONOLITHIC). It allocates the closed-only class 0x91 child (params `{classNum}`, 4 bytes; handle kept at obj+0x228) and slot 0x208 `_nv041199rm` (0x621b80) frees it.
- [A] For HalVarIdx 1 (PF_KERNEL_ONLY = isFwClient, i.e. every GSP client incl. Ada AD106M) slot 0x200 is the stub `_nv041193rm` (returns 0). So the class-0x91 alloc is never made on Ada. Class 0x91 is a member of the generic engine class list A (R11) and is not an RM-API object a client can allocate.
- [S] nvidia_rs: `src/nvidia/src/resources.rs:3114` only has the resource descriptor (`parameter_size: 4`, `required: true`). `gsp_route.rs` and `ga10x*.rs` never allocate or forward 0x91 (no hits). Not a divergence for the GSP path. Not verified: whether the pre-GSP (Volta) Rust path should allocate 0x91 on a monolithic-style GV100 kgrobj; no capture shows it.

## 2. Count deltas (gl-vk-probe / eglinfo / vulkaninfo-summary, stock `captures/gfx580/*.1` vs `captures/gfx-rs580/*.2`)

[O] Ordered diff (difflib on `dev:nr:cmd:status`), gl-vk-probe:
- rs-only: one `0x20801301` (FB_GET_INFO, listSize 2) at rs seq 153.
- stock-only, one block at stock seq 488-495: `0x202, 0x201, 0x202, ioctl 0xd4, control 0x3d05 (EXPORT_OBJECT_TO_FD, 24 B), NVKMS x3 (cmds 0x11, 0x3d, 0x12)`; one more NVKMS (cmd 0x3e) at 540; one `0x4f` at 634.
- That block explains 0x201 11 vs 10, 0x202 15 vs 13, 0x3d05 3 vs 2, 0xd4 3 vs 2, NVKMS 6 vs 2 (eglinfo identical shape). All allocs (0x2b) are an identical multiset in both: no class is allocated differently.
- vulkaninfo-summary: the same stock block, plus rs does `0x2080a0d1` x4 (seq 1122, 1215, 1256 and one more) and 7 NVKMS ioctls where stock does 8 NVKMS ioctls elsewhere. So 0x2080a0d1 1 vs 5 and 0x20801301 6 vs 8 are order/placement of the same display-info probing, not extra allocations.

Earlier answers that differ (aligned equal ops, pointers/handles masked) [O]:
1. `0x202`/`0x205` `gpuFlags` (+4): stock 0x5 (IN_USE | MOBILE), nvidia_rs 0x0 on the first ask and 0x1 later. MOBILE (bit 2) is never set by nvidia_rs: `IdFlags::default()` at `src/nvidia/src/rmapi/system.rs:178`; the `mobile` field (`client.rs:589`, set into the word at `client.rs:613`) has no producer. BOOT_MASTER (bit 3) is also never set. Stock sets IN_USE already at the first ask; nvidia_rs sets it only after the device alloc.
2. `0x0080180d` (DEV_DMA_GET_CAPS), seq 53/112: stock `0x19`, nvidia_rs `0x18` (bit 0 missing). The Rust handler `ctrl_ext.rs:284-296` returns 0x19 (GV100 OBJDMA flags), but on Ada the live answer is 0x18, so this control goes to GSP-RM on Ada instead of the CPU-RM handler stock uses.
3. `0x20802a03` index 0xb/0xc values 0x3e2 vs 0x3e6/0x3ea and `0x08016fc3` (5,6,7 vs 8,9,10): look like counters/timing, [A] noise, not verified.
4. `0x800292` class list: 121 vs 112; stock-only 0xf 0xe0 0xfe 0x90e8 0x90cf 0xf3 0xf1 0xf8 0xfb 0xf9 0x503c 0xa081 0xa084; rs-only 0xcbcc 0x90ec 0xc58b 0xc310.

## 3. Is the delta caused by a different earlier answer?

- [O] The stock-only block is an optional step (dma-buf style export `0x3d05` on handle 0xbeef0003 followed by NVKMS): it sits in the middle of an otherwise equal sequence.
- [A] `0x3d05` is built in libnvidia-allocator (0x11562, 0x1607f) and libnvidia-eglcore (0xa0e401, 0xa0e73c, 0xa0e925, 0xad10be, 0xb39571). I did not trace the caller condition, so the exact branch input is NOT established. Leading candidates, in order: (a) `gpuFlags` MOBILE/IN_USE (item 1); (b) `0x80180d` caps bit 0 (item 2). A flags-first fix is cheap to test.
- Class-list suspect (0x800292) is mostly ruled out as the branch cause: allocation multiset is identical, and static consumers of the stock-only classes are one cmp each (`0x503c` is a literal object-class used by `NvRmShimOpenGpuInstance` in allocator at 0x1408b, `0x90e8` is a class switch in eglcore 0xadbe52 / glcore / vksc-core), `0xa084`, `0xa083` have none in the 8 libs. The 9 missing classes are still a parity gap (R11), not the cause of these deltas.

## 4. Divergences with Rust locations

- `src/nvidia/src/rmapi/system.rs:178` `flags: IdFlags::default()`: need MOBILE (bit 2) from the chip/board (the laptop dGPU is mobile in stock) and IN_USE at first ask [O: stock 0x5].
- `src/nvidia/src/rmapi/ctrl_ext.rs:284` + the Ada route (`gsp_route.rs`): 0x80180d should return the CPU-RM value (0x19 on this card) instead of GSP's 0x18.
- `src/nvidia/kernel/gsp_route.rs:836, 1418, 1958-2000`: class lists forwarded to GSP (112 vs 121), see R11.

## 5. Not done / risk

No userspace branch proven; no hardware run; GV100 pre-GSP 0x91 not checked; MOBILE source in stock (GPU+0x94c producer) not decompiled.
