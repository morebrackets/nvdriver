# R2: channel / TSG / subcontext topology for a graphics context, stock 580.178.04 on AD106M

Evidence: [O] `captures/gfx580/vkcube-display.1.jsonl` (single run; handles/params not compared); [S] control names from public 580.178.04 headers. No binary REA yet.

## Object topology observed [O] (vkcube-display.1)
- Per graphics context: one `0x9067` (FERMI_CONTEXT_SHARE_A = subcontext) + three `0xc56f` (AMPERE_CHANNEL_GPFIFO_A) channels in the same TSG, then on the first/graphics channel: `0x902d` (2D), `0xc7b5` x3 (copy B), `0xa140` (inline-to-memory), `0xc997` (3D). Compute context additionally allocs `0xc9c0` (ADA_COMPUTE_A) on its own channels.
- Totals over the run: 12 x 0xc56f, 4 x 0xc997, 3 x 0xc9c0, 12 x 0xc7b5, 5 x 0x9067, 4 x each of 0x9072/0x902d/0xa140.
- The 0xc997 context is created before the channels of later contexts; after each 0xc997: 6 x `0x906f0101`, `0x801707`, `0x20801208`, `0x20801210` (R1).

## Per-channel control sequence [O] (steps 797-823, identical for each of the 3 channels)
1. alloc 0xc56f
2. `NVA06F_CTRL_CMD_BIND` (0xa06f0104, 4 B)
3. `NVA06F_CTRL_CMD_GPFIFO_SCHEDULE` (0xa06f0103, 3 B)
4. `NV_SEMAPHORE_SURFACE_CTRL_CMD_BIND_CHANNEL` (0xda0002, 40 B)
5. `NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX` (0xc36f010a, 4 B)
6. 0xc36f0108 (get work-submit token, 4 B) 
First channel only: `GPU_GET_ENGINE_PARTNERLIST` (0x20800147, 144 B), `0x20800170` (340 B), then CE queries 0x20802a03/0x20802a02 repeated.

## Findings
- The graphics channel path = the compute channel path + the 3D class object + 2D/I2M/copy objects. Channel/TSG controls are the same as compute, all 12 channels succeed with status 0.
- Doorbell: the work-submit-token pair (0xc36f010a/0xc36f0108) is how userspace gets its doorbell on Ada (usermode class 0xc361 allocated once).
- Not observed anywhere in the graphics runs: `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` from userspace (internal), any CILP/preemption-buffer control beyond `GR_SET_CTXSW_PREEMPTION_MODE`.

## Open
- Payload of `0x20801210` (which preempt mode the 3D path asks for) and whether it differs from compute: decode the 32-byte `in` bytes from the raw jsonl.
- `0x20800170` (340 B) meaning (not named by the header scan).
- Binary REA of the controls physical handlers: not started.
## Decoded payloads [O] (params words from the raw capture; field names from the 580 header [S])
`GR_SET_CTXSW_PREEMPTION_MODE` = {flags, hChannel, gfxpPreemptMode, cilpPreemptMode, routeInfo}:
- graphics (vkcube): flags=1 (CILP_SET), gfxp=0 (GFX_WFI), cilp=1 (COMPUTE_CTA).
- compute (cuda_basic): flags=1, gfxp=0, cilp=2 (COMPUTE_CILP).
So stock does not ask for GFXP (graphics mid-draw preemption) on this laptop with these workloads, and uses CTA, not CILP, preemption for compute work done on a graphics context. All status 0.
`GR_CTXSW_ZCULL_BIND` = 24 B, flags 2 -> bound with a VA (0x4290000 / 0x47c0000 / 0x50a0000 in three contexts) [O]. `0x20800170` (340 B) is all zeros in, status 0 in graphics; compute sends first word 0x54 [O]; meaning unresolved.
