# Graphics REA series (AD106M, stock 580.178.04 vs nvidia_rs)

Reports R0-R13 measure what the stock 580 stack does for 3D (Vulkan/GL/PRIME) on an RTX 4070 Laptop (AD106M) and where
`nvidia_rs` differs. Evidence tags: [O] observed stock/nvidia_rs capture, [A] static analysis of `nv-kernel.o_binary`
or the user-space libraries, [S] public 580 source.

- Statements about Rust code (file:line, "not implemented") were made against tree `8f8bb184`; master has moved on.
  Re-verify before acting on them (the fix PRs of this series do).
- The captures (stock 580: 31 MB, nvidia_rs: 8 MB JSONL) are not committed; `reports/graphics-rea/tools/gfx_phase1.sh` and
  `tools/ioctl_capture/capture_stock.sh` regenerate them. Hardware captures need the machine-safety rules of AGENTS.md.
- R10's first section was written before the 580 user-space run; its later sections supersede it.

| Report | Topic |
|---|---|
| R0 | graphics delta vs compute baseline |
| R1 | class 0xc997 alloc chain |
| R2 | channels / TSG / subcontexts |
| R3 | surfaces and heap |
| R4, R4b | user-space stack, library disassembly |
| R5 | RC / Xid path |
| R6 | nvidia-drm / PRIME |
| R7, R8 | gap lists |
| R9 | control routing (GSP vs CPU-local) |
| R10 | first nvidia_rs run, Vulkan crash root cause (stale /dev/nvidia-modeset) |
| R11 | 580 AD10x class database and GET_CLASSLIST_V2 |
| R12 | CPU-local graphics controls |
| R13 | class 0x91 tail and count deltas |
