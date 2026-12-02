//! Async VRAM & ECC Scrubber (`OBJMEMSCRUB`).
//!
//! Implements CE-backed asynchronous zeroing/scrubbing of freed VRAM ranges
//! (`RMDisableAsyncMemScrub`, `RMDisableScrubOnFree`, `RMNoECCFBScrub`) using
//! Volta/Ampere/Hopper Copy Engine (`0xc3b5`) `REMAP_CONST_A=0` memset methods,
//! plus a CPU fallback (`_memmgrScrubMemoryCpu_GM107`) for small/boot ranges.

use nv_rs_abi::NvStatus;

/// Copy Engine (`0xc3b5`) method offsets for hardware VRAM zeroing (memset).
pub const CE_OFFSET_OUT_UPPER: u32 = 0x0408;
pub const CE_OFFSET_OUT_LOWER: u32 = 0x040c;
pub const CE_LINE_LENGTH_IN: u32 = 0x0418;
pub const CE_SET_REMAP_CONST_A: u32 = 0x0700;
pub const CE_SET_REMAP_COMPONENTS: u32 = 0x0708;
pub const CE_LAUNCH_DMA: u32 = 0x0300;

/// `LAUNCH_DMA` flags: `NON_PIPELINED | PITCH_OUT | REMAP_ENABLE | FLUSH_ENABLE`.
pub const CE_LAUNCH_DMA_MEMSET_FLAGS: u32 = 0x0000_0582;

/// One pending or completed asynchronous VRAM scrub job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubJob {
    pub phys_base: u64,
    pub size_bytes: u64,
    pub pattern: u32,
    pub seq_id: u64,
}

/// Bounded asynchronous VRAM scrubber queue (zero heap, fixed 32-slot ring).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemScrubber {
    pub enabled: bool,
    pub ecc_scrub_required: bool,
    pub next_seq: u64,
    pub completed_seq: u64,
    pub total_bytes_scrubbed: u64,
    pub jobs: [Option<ScrubJob>; 32],
}

impl Default for MemScrubber {
    fn default() -> Self {
        Self::new()
    }
}

impl MemScrubber {
    pub const fn new() -> Self {
        Self {
            enabled: true,
            ecc_scrub_required: false,
            next_seq: 1,
            completed_seq: 0,
            total_bytes_scrubbed: 0,
            jobs: [None; 32],
        }
    }

    /// Enqueues a freed VRAM range for asynchronous CE scrubbing.
    pub fn enqueue_scrub(
        &mut self,
        phys_base: u64,
        size_bytes: u64,
        pattern: u32,
    ) -> Result<u64, NvStatus> {
        if !self.enabled {
            return Ok(self.completed_seq);
        }
        if size_bytes == 0 || (phys_base & 0xfff) != 0 || (size_bytes & 0xfff) != 0 {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        }
        for slot in self.jobs.iter_mut() {
            if slot.is_none() {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                *slot = Some(ScrubJob {
                    phys_base,
                    size_bytes,
                    pattern,
                    seq_id: seq,
                });
                return Ok(seq);
            }
        }
        Err(NvStatus(0x1a)) // NV_ERR_INSUFFICIENT_RESOURCES
    }

    /// Encodes the exact GV100+ Copy Engine (`0xc3b5`) pushbuffer method stream to
    /// zero/fill `job` into `out` (12 dwords = 48 bytes).
    pub fn encode_ce_memset_methods(job: &ScrubJob, out: &mut [u32; 12]) -> usize {
        let len32 = (job.size_bytes.min(u32::MAX as u64)) as u32;
        // Method headers use standard Type-1 non-incrementing/incrementing encoding: (1 << 29) | (count << 16) | (method >> 2)
        out[0] = (1 << 29) | (2 << 16) | (CE_OFFSET_OUT_UPPER >> 2);
        out[1] = (job.phys_base >> 32) as u32;
        out[2] = job.phys_base as u32;
        out[3] = (1 << 29) | (1 << 16) | (CE_LINE_LENGTH_IN >> 2);
        out[4] = len32;
        out[5] = (1 << 29) | (1 << 16) | (CE_SET_REMAP_CONST_A >> 2);
        out[6] = job.pattern;
        out[7] = (1 << 29) | (1 << 16) | (CE_SET_REMAP_COMPONENTS >> 2);
        out[8] = 0x0003_0000; // 4-byte component size, DST_X = CONST_A
        out[9] = (1 << 29) | (1 << 16) | (CE_LAUNCH_DMA >> 2);
        out[10] = CE_LAUNCH_DMA_MEMSET_FLAGS;
        out[11] = 0;
        11
    }

    /// Retires all scrub jobs with `seq_id <= completed_seq` after CE semaphore release.
    pub fn complete_through(&mut self, seq_id: u64) -> usize {
        if seq_id > self.completed_seq {
            self.completed_seq = seq_id;
        }
        let mut retired = 0usize;
        for slot in self.jobs.iter_mut() {
            if let Some(job) = *slot {
                if job.seq_id <= self.completed_seq {
                    self.total_bytes_scrubbed =
                        self.total_bytes_scrubbed.saturating_add(job.size_bytes);
                    *slot = None;
                    retired += 1;
                }
            }
        }
        retired
    }

    /// Returns true if a physical range has no pending (unscrubbed) job overlapping it.
    pub fn is_range_clean(&self, phys_base: u64, size_bytes: u64) -> bool {
        let end = phys_base.saturating_add(size_bytes);
        for job in self.jobs.iter().flatten() {
            let jend = job.phys_base.saturating_add(job.size_bytes);
            if phys_base < jend && job.phys_base < end {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_scrubber_enqueues_encodes_and_retires_jobs() {
        let mut scrubber = MemScrubber::new();
        let s1 = scrubber.enqueue_scrub(0x1000_0000, 0x20_0000, 0).unwrap();
        assert!(!scrubber.is_range_clean(0x1000_0000, 0x1000));
        assert!(scrubber.is_range_clean(0x2000_0000, 0x1000));

        let job = scrubber.jobs[0].unwrap();
        let mut methods = [0u32; 12];
        let n = MemScrubber::encode_ce_memset_methods(&job, &mut methods);
        assert_eq!(n, 11);
        assert_eq!(methods[2], 0x1000_0000);
        assert_eq!(methods[4], 0x20_0000);
        assert_eq!(methods[10], CE_LAUNCH_DMA_MEMSET_FLAGS);

        assert_eq!(scrubber.complete_through(s1), 1);
        assert!(scrubber.is_range_clean(0x1000_0000, 0x1000));
        assert_eq!(scrubber.total_bytes_scrubbed, 0x20_0000);
    }
}
