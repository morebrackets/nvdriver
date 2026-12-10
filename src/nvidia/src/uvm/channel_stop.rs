//! Stopping a user channel that lives in GSP-RM, and what UVM may conclude from it.
//!
//! NVIDIA's UVM stops a channel "before we start unmapping its allocations ... to prevent
//! spurious MMU faults during teardown" (580.178.04 `uvm_user_channel.c:875-876`), through
//! `nvGpuOpsStopChannel` (`nv_gpu_ops.c:10920-10992`): `NVA06F_CTRL_CMD_STOP_CHANNEL` on the
//! channel, then `NV2080_CTRL_CMD_GPU_EVICT_CTX` for a graphics channel. Each control is only
//! `NV_ASSERT_OK` (`:10961-10988`), and `nvUvmInterfaceStopChannel` returns `void`
//! (`kernel-open/nvidia/nv_uvm_interface.c:1431-1438`), so stock UVM unmaps whatever RM
//! answered. Stock kernel RM also carries on after a GSP-RM reply wait times out
//! (`src/nvidia/src/kernel/gpu/gsp/kernel_gsp.c:2470-2471`, "we will soldier on if GSP
//! times out").
//!
//! Here the reply wait can end before GSP-RM is done with the stop (a fixed RPC deadline).
//! When neither control was answered, nothing shows that the channel left the GPU, and
//! [`ChannelStop::Unconfirmed`] tells the VA space to keep what the channel may still reach
//! instead of unmapping it: from the stop on, memory its GPU VA space maps is not freed
//! (`va_space::Backend::hold_gpu_va_space`), and when the GPU VA space goes it is kept whole
//! (`va_space::Backend::keep_gpu_va_space`). Stock would carry on and unmap; with no answer to
//! show the channel stopped, keeping mappings and memory rather than freeing them is the
//! fail-safe choice. This is a deliberate difference from stock.
use super::ioctl::put32;

/// What a channel stop established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ChannelStop {
    /// RM finished the stop, or there was no channel to stop.
    Stopped,
    /// No reply shows that RM finished the stop: the channel may still run in its GPU VA
    /// space and use what is mapped there.
    Unconfirmed,
}

/// Retention state for a backend with one page tree per GPU VA space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreeHold {
    /// Every channel stop in the GPU VA space was confirmed.
    #[default]
    Normal,
    /// A channel in it was not confirmed stopped while the GPU VA space is still registered
    /// (`va_space::Backend::hold_gpu_va_space`). The tree stays in use as before.
    Unstopped,
    /// The GPU VA space went after that (`va_space::Backend::keep_gpu_va_space`): the tree
    /// and every mapping in it stay as they were while the GPU may still walk it.
    Kept,
    PendingUnset,
    PendingRootRetirement,
    /// RM detached the root, but stale translations may still reach its semaphore pools.
    PendingInvalidation,
}

impl TreeHold {
    /// Memory the tree may map is not freed, from the unconfirmed stop on: a semaphore pool of
    /// the file is left allocated, owned by no file (`va_space::Backend::semaphore_pool_free`).
    pub fn keeps_memory(self) -> bool {
        self != Self::Normal
    }

    /// Only registered trees participate in eager managed mappings and their rollback.
    pub fn takes_new_mappings(self) -> bool {
        matches!(self, Self::Normal | Self::Unstopped)
    }
}

/// `NVA06F_CTRL_CMD_STOP_CHANNEL`.
pub const STOP_CHANNEL: u32 = 0xa06f_0112;
/// `NV2080_CTRL_CMD_GPU_EVICT_CTX`.
pub const EVICT_CTX: u32 = 0x2080_012c;

/// The replies to the controls of [`gsp_stop_channel`]: the RM status of an answer, or the
/// errno when no answer came (the control was not sent, or the wait for it ended).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspStop {
    pub stop: Result<u32, i32>,
    /// `None`: EVICT_CTX was not sent (not a graphics channel, or no subdevice).
    pub evict: Option<Result<u32, i32>>,
}

impl GspStop {
    /// GSP-RM answers in order (620.73.04 `kernel_gsp.c:3957-3961`), so an answer to
    /// STOP_CHANNEL, or to the EVICT_CTX sent after it, means GSP-RM is done with the stop. A
    /// stop it carries out takes the channel off its runlist, or RCs the channel when that
    /// fails (580.178.04 `ctrla06fgpfifo.h:221-223`). An RM error is an answer too, and stock
    /// carries on after one as well. With neither answered, nothing shows that GSP-RM is done.
    pub fn outcome(&self) -> ChannelStop {
        if self.stop.is_ok() || matches!(self.evict, Some(Ok(_))) {
            ChannelStop::Stopped
        } else {
            ChannelStop::Unconfirmed
        }
    }
}

/// `nvGpuOpsStopChannel` (580.178.04 `nv_gpu_ops.c:10920-10992`) for a channel in GSP-RM:
/// STOP_CHANNEL (`bImmediate`: one `NvBool`, `ctrla06fgpfifo.h:241-243`, set at `:10960`) on
/// the channel, then for a graphics channel with a subdevice EVICT_CTX (engineType GR0,
/// hClient, ChID 0, hChanClient, hObject; 20 bytes) on the subdevice, whatever STOP_CHANNEL
/// returned. `control(object, cmd, params)` sends one control on `client` and returns the RM
/// status, or the errno when no answer came.
pub fn gsp_stop_channel(
    control: &mut impl FnMut(u32, u32, &mut [u8]) -> Result<u32, i32>,
    client: u32,
    subdevice: u32,
    handle: u32,
    graphics: bool,
    immediate: bool,
) -> GspStop {
    let mut params = [u8::from(immediate)];
    let stop = control(handle, STOP_CHANNEL, &mut params);
    let evict = if graphics && subdevice != 0 {
        let mut params = [0u8; 20];
        for (at, value) in [(0usize, 1u32), (4, client), (12, client), (16, handle)] {
            put32(&mut params, at, value);
        }
        Some(control(subdevice, EVICT_CTX, &mut params))
    } else {
        None
    };
    GspStop { stop, evict }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    const ETIMEDOUT: i32 = -110;
    const TIMEOUT: Result<u32, i32> = Err(ETIMEDOUT);

    /// Runs `gsp_stop_channel` against injected replies (STOP_CHANNEL's, then EVICT_CTX's)
    /// and returns the result with every control sent: (object, cmd, params).
    fn run(
        replies: [Result<u32, i32>; 2],
        subdevice: u32,
        graphics: bool,
        immediate: bool,
    ) -> (GspStop, Vec<(u32, u32, Vec<u8>)>) {
        let mut sent = Vec::new();
        let mut control = |object: u32, cmd: u32, params: &mut [u8]| {
            sent.push((object, cmd, params.to_vec()));
            if cmd == STOP_CHANNEL {
                replies[0]
            } else {
                replies[1]
            }
        };
        let result = gsp_stop_channel(
            &mut control,
            0xc1d0_0001,
            subdevice,
            0x60,
            graphics,
            immediate,
        );
        (result, sent)
    }

    #[test]
    fn both_replies_timing_out_leave_the_stop_unconfirmed() {
        let (result, sent) = run([TIMEOUT, TIMEOUT], 0x2080, true, false);
        // EVICT_CTX goes out after a STOP_CHANNEL without an answer, as in stock.
        assert_eq!(
            sent,
            [
                (0x60, STOP_CHANNEL, std::vec![0]),
                (
                    0x2080,
                    EVICT_CTX,
                    std::vec![
                        1, 0, 0, 0, 1, 0, 0xd0, 0xc1, 0, 0, 0, 0, 1, 0, 0xd0, 0xc1, 0x60, 0, 0, 0
                    ]
                ),
            ]
        );
        assert_eq!(
            result,
            GspStop {
                stop: TIMEOUT,
                evict: Some(TIMEOUT)
            }
        );
        assert_eq!(result.outcome(), ChannelStop::Unconfirmed);
    }

    #[test]
    fn any_answer_confirms_the_stop() {
        // EVICT_CTX answered after STOP_CHANNEL timed out: GSP-RM finished the stop first.
        let (result, _) = run([TIMEOUT, Ok(0)], 0x2080, true, false);
        assert_eq!(result.outcome(), ChannelStop::Stopped);
        // An RM error is still an answer: stock carries on after it too.
        let (result, _) = run([TIMEOUT, Ok(0x1f)], 0x2080, true, false);
        assert_eq!(result.outcome(), ChannelStop::Stopped);
        let (result, _) = run([Ok(0x1f), TIMEOUT], 0x2080, true, false);
        assert_eq!(result.outcome(), ChannelStop::Stopped);
        let (result, sent) = run([Ok(0), Ok(0)], 0x2080, true, true);
        assert_eq!(result.outcome(), ChannelStop::Stopped);
        assert_eq!(sent[0].2, [1]);
    }

    #[test]
    fn without_eviction_only_the_stop_reply_counts() {
        // Not a graphics channel, or no subdevice: no EVICT_CTX, so a STOP_CHANNEL without
        // an answer is not confirmed by anything.
        for (subdevice, graphics) in [(0x2080, false), (0, true)] {
            let (result, sent) = run([TIMEOUT, Ok(0)], subdevice, graphics, false);
            assert_eq!(sent.len(), 1);
            assert_eq!(result.evict, None);
            assert_eq!(result.outcome(), ChannelStop::Unconfirmed);
            let (result, _) = run([Ok(0), Ok(0)], subdevice, graphics, false);
            assert_eq!(result.outcome(), ChannelStop::Stopped);
        }
    }
}
