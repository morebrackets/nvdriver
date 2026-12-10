# R5: robust-channel (RC) errors and Xid on graphics channels, stock 580.178.04, GSP clients (AD106M)

Evidence: [S] open 580.178.04 `kernel_gsp.c` (`_kgspRpcRCTriggered`), `nverror.h`; [O] captures + `phase1.log`; [A] grep of the Rust tree. No binary REA, and no RC was ever triggered on hardware, so **no observed RC/Xid behaviour exists**.

## Observed [O]
- `captures/gfx580/phase1.log`: no Xid line during any workload (compute, vulkaninfo, eglinfo, vulkan-smoke, gl-vk-probe, vkcube); the `check()` step in the script only greps the journal and prints none.
- Only RC-adjacent control in graphics traces: NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION (0x20800301, 20 B): 2x in vkcube-display, 0 in compute-baseline, gl-vk-probe and eglinfo (counted over all records). It is the vkcube display path, not an RC arming step.

## Source flow on a GSP client [S]
GSP-RM detects the fault and sends async event `RC_TRIGGERED` (0x1004, `rpc_rc_triggered_v17_02`) to CPU-RM. `_kgspRpcRCTriggered`:
1. `krcCheckBusError_HAL`.
2. `exceptType == ROBUST_CHANNEL_FAST_PATH_ERROR`: ack via ECC-notifier-write RPC, return.
3. Find the CHID manager by `nv2080EngineType`; if `gfid` is PF, look up the KernelChannel by `chid`; missing -> `NV_ERR_INVALID_CHANNEL`.
4. Import `rcJournalBuffer` records (`RmRcDiag`) into the RC DB (`rcdbAddRcDiagRecFromGsp`), tagged with the owning client's pid; warns "Lost RC diagnostic record" if full.
5. Only if Confidential Computing is on: `krcErrorSetNotifier`.
6. `krcErrorSendEventNotifications_HAL(channel, exceptType, scope, partitionAttributionId)` -> client notifiers (the error notifier written to the channel's error context DMA + `NV906F_NOTIFIERS_RC` event).
The Xid log line itself is printed by GSP firmware/RM log path, not by this function. Graphics-relevant `exceptType`s in `nverror.h`: `GR_EXCEPTION` 13, `FIFO_ERROR_MMU_ERR_FLT` 31, `PBDMA_ERROR` 32, `GR_FAULT_DURING_CTXSW` 44, `PREEMPTIVE_REMOVAL` 45, `GR_CLASS_ERROR` 69.

## Rust coverage [A]
- Decode: `RC_TRIGGERED` is decoded (`gpu/gsp_rpc_codec.rs`, test at ~2627; engine@0, chid@4, exceptType@16).
- Handling: `kernel/ga10x_gsp.rs:1876` only **logs** `GSP-RM: RC triggered (engine, chid, type, fault address)` (needs n >= 0x2c). It does not: look up the channel, set/write the channel error notifier, signal the client event, ack `FAST_PATH_ERROR`, or import the RC journal.
- Consequence: a GR exception, class error or MMU fault on a graphics channel would be logged but the application's channel would never get its error notifier or event (it would wait/hang until the process is killed). Compute channels have the same gap, but 3D apps hit it much more readily (bad shader/driver bug -> GR_EXCEPTION is routine).

## Open
- Not triggered on hardware (needs a deliberate-fault workload under the stock driver, e.g. a Vulkan app writing an invalid address; hazardous only to the user session, not to the machine, but needs your go-ahead per the safety rules). 
- What `krcErrorSendEventNotifications` writes into the channel's error context (layout of `NvNotification` for `NV_CHANNELGPFIFO_NOTIFICATION_TYPE_ERROR`) must be matched against the closed binary for exact parity [A pending].
