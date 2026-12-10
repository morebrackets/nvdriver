# R3: surface and render-target allocation (heap) on stock 580.178.04, AD106M

Evidence: [O] `captures/gfx580/{vkcube-display,gl-vk-probe,compute-baseline}.1.jsonl` (single runs); layout [S] `nvos.h` (NVOS32_PARAMETERS, ATTR/ATTR2 fields). Decoded by `/tmp/r3.py`-style script (offsets: function@8, ALLOC_SIZE union@40, type@48, flags@52, attr@56, format@60, comprCovg@64, size@88, attr2@144; checked against sensible sizes/flags). No binary REA.

## Where surfaces come from [O]
- Graphics workloads allocate surfaces with `ioctl nr=0x4a` (NV_ESC_RM_VID_HEAP_CONTROL, whole 0xb8-byte NVOS32_PARAMETERS inline, NOT in the nested "pin" buffer). vkcube: 214 such records, gl-vk-probe: 64. **compute-baseline: 0.** So the heap path is a graphics-only requirement over compute (CUDA uses RM_ALLOC memory classes instead).
- All records decoded as `NVOS32_FUNCTION_ALLOC_SIZE` (function 2) with `type` = IMAGE; every status = 0. Caveat: IMAGE is value 0, so this may just mean "type left default".

## Attribute mix [O]
- Most allocs are ordinary buffers: ATTR PAGE_SIZE 4KB/BIG/HUGE (2MB seen twice), PHYSICALITY contiguous or non-contiguous, LOCATION=PCI (sysmem) with COHERENCY cached or write-combine, or vidmem (no LOCATION=PCI); ATTR2 GPU_CACHEABLE yes/no, ZBC=SKIP_ZBCREFCOUNT.
- Block-linear surfaces (the ones that are render targets or scanout): vkcube 3x flags 0xc100 `DEPTH=32 FORMAT=BLOCK_LINEAR`, ATTR2 `ISO=YES` (display-engine surface); gl-vk-probe 1x flags 0xc000 `DEPTH=32 COMPR=ANY FORMAT=BLOCK_LINEAR` (the GBM bo; stdout shows modifier 0x300000000606014, stride 1024). Four more heavy ones: flags 0x1c10d `PAGE_SIZE=BIG` x3, 0x40ac10d x2.
- RM fills in the output `format` (kind) field: returned `0x6` on the sampled allocs (inputs were 0), `comprCovg` stayed 0 in all sampled rows; the output attr gains placement bits (e.g. 0x4a800000 -> 0x56800000).
- Sizes seen: 0x1000 ... 0x100000, mostly small; no large framebuffer in these short runs.

## Findings
1. R3's required API is `NV_ESC_RM_VID_HEAP_CONTROL` ALLOC_SIZE (and presumably FREE/INFO), with the RM choosing kind/page size/placement from attr+attr2 on an Ada GSP client.
2. COMPR=ANY on the block-linear bo means RM compression (comptags) is exercised once, but `comprCovg`=0 on all rows in this run, so compressed-kind selection is not observed to complete here.
3. Display scanout surfaces carry ATTR2 ISO=YES; that ties R3 to the display work already done (display series PRs).

## Open
- Whether the Rust RM implements ALLOC_SIZE with these attr combinations on AD106 (compare with `src/nvidia/src/rmapi/memory.rs` / `ctrl_ext*`); not checked.
- Kind values and PTE kind for the three heavy block-linear cases, and any `NVOS32_FUNCTION_INFO`/FREE (only function 2 decoded in detail).
- Modifier 0x300000000606014 = NVIDIA block-linear 2D (decode from drm_fourcc.h: k=0x06, g=2, s=1, c=0 by my reading, not verified against the header).
- Larger surfaces (a real window, 4K) were not captured; repeat Phase 1 with a bigger vkcube if sizes matter.

## Rust coverage (grep, [A])
`escape::RM_VID_HEAP_CONTROL` (0x4a) exists with ALLOC_SIZE, INFO (func 5), ALLOC_TILED_PITCH_HEIGHT (func 6), FREE exercised in `src/nvidia/src/rmapi/gpu_tests.rs` (lines ~3586-4960, 7206), including a depth-kind refusal case. Not verified: behaviour on AD106/GSP for the attr/attr2 combinations above (esp. block-linear + ISO, COMPR=ANY, HUGE 2MB), nor that returned `format`=0x6 matches.
