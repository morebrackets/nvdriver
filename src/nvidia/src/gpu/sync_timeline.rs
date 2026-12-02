//! Explicit Sync / `dma_fence` Timeline Semaphores (`0x00da` `NV_SEMAPHORE_SURFACE`).
//!
//! Tracks monotonic 64-bit GPU timeline semaphores and pending waiters so GPU semaphore
//! completions can signal cross-driver Linux `dma_fence` / `DRM_SYNCOBJ` timelines
//! for Vulkan, Wayland, DRM KMS, and GPUDirect RDMA explicit synchronization.

use nv_rs_abi::NvStatus;

/// RM class ID for `NV_SEMAPHORE_SURFACE`.
pub const CLASS_SEMAPHORE_SURFACE: u32 = 0x00da;

/// One pending timeline waiter (`target_value` + opaque OS fence/callback token).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineWaiter {
    pub target_value: u64,
    pub fence_token: u64,
}

/// Monotonic 64-bit GPU timeline semaphore (`0x00da`, fixed 16-waiter queue, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncTimeline {
    pub current_value: u64,
    pub max_submitted_value: u64,
    pub waiters: [Option<TimelineWaiter>; 16],
}

impl Default for SyncTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncTimeline {
    pub const fn new() -> Self {
        Self {
            current_value: 0,
            max_submitted_value: 0,
            waiters: [None; 16],
        }
    }

    /// Registers a waiter for `target_value`. Returns `Ok(true)` if already signaled,
    /// `Ok(false)` if queued awaiting GPU completion.
    pub fn register_waiter(
        &mut self,
        target_value: u64,
        fence_token: u64,
    ) -> Result<bool, NvStatus> {
        if fence_token == 0 {
            return Err(NvStatus(0x1f));
        }
        if self.current_value >= target_value {
            return Ok(true);
        }
        if target_value > self.max_submitted_value {
            self.max_submitted_value = target_value;
        }
        for slot in self.waiters.iter_mut() {
            if slot.is_none() {
                *slot = Some(TimelineWaiter {
                    target_value,
                    fence_token,
                });
                return Ok(false);
            }
        }
        Err(NvStatus(0x1a)) // NV_ERR_INSUFFICIENT_RESOURCES
    }

    /// Advances the timeline to `new_value` (from GPU semaphore payload) and collects
    /// all newly signaled `fence_token`s into `signaled_out`, returning the count.
    pub fn advance(&mut self, new_value: u64, signaled_out: &mut [u64]) -> usize {
        if new_value > self.current_value {
            self.current_value = new_value;
        }
        let mut count = 0usize;
        for slot in self.waiters.iter_mut() {
            if let Some(w) = *slot {
                if self.current_value >= w.target_value {
                    if count < signaled_out.len() {
                        signaled_out[count] = w.fence_token;
                        count += 1;
                    }
                    *slot = None;
                }
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_semaphore_signals_waiters_monotonically() {
        let mut tl = SyncTimeline::new();
        assert!(!tl.register_waiter(5, 0x101).unwrap());
        assert!(!tl.register_waiter(10, 0x202).unwrap());

        let mut out = [0u64; 4];
        assert_eq!(tl.advance(4, &mut out), 0);
        assert_eq!(tl.advance(7, &mut out), 1);
        assert_eq!(out[0], 0x101);
        assert!(tl.register_waiter(5, 0x303).unwrap()); // already signaled

        assert_eq!(tl.advance(10, &mut out), 1);
        assert_eq!(out[0], 0x202);
    }
}
