//! Live GSP-RM Hardware Bring-up (Turing–Blackwell–Rubin):
//! `cmdq`/`msgq` DMA ring sync, `LIBOS` log ring decoder, and Confidential Compute (`CC`).
//!
//! Complements `gsp_boot.rs`, `gsp_rpc.rs`, and `gsp_transport.rs` with live hardware
//! queue pointer synchronization, doorbell notification (`NV_PGSP_QUEUE_HEAD/TAIL`),
//! `LIBOS` firmware log ring extraction, and Hopper/Blackwell CC (`0xcb33`) state.

use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// GSP RISC-V command/message queue doorbell registers (`NV_PGSP_QUEUE_HEAD/TAIL`).
pub const NV_PGSP_QUEUE_HEAD_0: u32 = 0x0011_0c00;
pub const NV_PGSP_QUEUE_TAIL_0: u32 = 0x0011_0c04;
/// `NV_PFB_PRI_MMU_CC_CTL` (Hopper/Blackwell Confidential Compute hardware enable bit).
pub const NV_PFB_PRI_MMU_CC_CTL: u32 = 0x0010_0e00;
pub const MMU_CC_CTL_ENABLE_BIT: u32 = 1 << 0;

/// Live `cmdq`/`msgq` shared-memory ring synchronization state (4 KiB elements).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspLiveQueue {
    pub elem_count: u32,
    pub write_ptr: u32,
    pub read_ptr: u32,
    pub tx_seq: u32,
}

impl GspLiveQueue {
    pub const fn new(elem_count: u32) -> Self {
        Self {
            elem_count,
            write_ptr: 0,
            read_ptr: 0,
            tx_seq: 0,
        }
    }

    /// Number of free slots available in the ring.
    pub const fn free_slots(&self) -> u32 {
        if self.elem_count <= 1 {
            return 0;
        }
        let used = (self
            .write_ptr
            .wrapping_add(self.elem_count)
            .wrapping_sub(self.read_ptr))
            % self.elem_count;
        self.elem_count - 1 - used
    }

    /// Advances `write_ptr` by `elements` and rings the GSP hardware doorbell (`NV_PGSP_QUEUE_HEAD_0`).
    pub fn submit_and_ring(
        &mut self,
        io: &mut impl RegisterIo,
        elements: u32,
    ) -> Result<u32, NvStatus> {
        if elements == 0 || elements > self.free_slots() {
            return Err(NvStatus(0x1a)); // NV_ERR_INSUFFICIENT_RESOURCES
        }
        self.write_ptr = (self.write_ptr + elements) % self.elem_count;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        io.write32(NV_PGSP_QUEUE_HEAD_0, self.write_ptr)?;
        Ok(self.tx_seq)
    }

    /// Synchronizes `read_ptr` from the GSP hardware tail register (`NV_PGSP_QUEUE_TAIL_0`).
    pub fn sync_tail(&mut self, io: &mut impl RegisterIo) -> Result<u32, NvStatus> {
        let tail = io.read32(NV_PGSP_QUEUE_TAIL_0)?;
        if self.elem_count > 0 {
            self.read_ptr = tail % self.elem_count;
        }
        Ok(self.read_ptr)
    }
}

/// `LIBOS` circular firmware log ring reader (`LOGINIT`, `LOGINTR`, `LOGRM`).
///
/// The first 8 bytes of a LIBOS log buffer hold the monotonic 64-bit `put` word index;
/// subsequent 8-byte words carry structured log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibosLogCursor {
    pub last_put: u64,
}

impl Default for LibosLogCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl LibosLogCursor {
    pub const fn new() -> Self {
        Self { last_put: 0 }
    }

    /// Extracts newly written 64-bit log words from `ring_bytes` into `out`,
    /// advancing `last_put` and returning the number of words copied.
    pub fn drain_words(&mut self, ring_bytes: &[u8], out: &mut [u64]) -> usize {
        if ring_bytes.len() < 16 || out.is_empty() {
            return 0;
        }
        let put = u64::from_le_bytes([
            ring_bytes[0],
            ring_bytes[1],
            ring_bytes[2],
            ring_bytes[3],
            ring_bytes[4],
            ring_bytes[5],
            ring_bytes[6],
            ring_bytes[7],
        ]);
        if put <= self.last_put {
            return 0;
        }
        let data_words = (ring_bytes.len() - 8) / 8;
        if data_words == 0 {
            return 0;
        }
        let mut copied = 0usize;
        let mut cursor = self.last_put;
        while cursor < put && copied < out.len() {
            let slot = (cursor as usize) % data_words;
            let off = 8 + slot * 8;
            out[copied] = u64::from_le_bytes([
                ring_bytes[off],
                ring_bytes[off + 1],
                ring_bytes[off + 2],
                ring_bytes[off + 3],
                ring_bytes[off + 4],
                ring_bytes[off + 5],
                ring_bytes[off + 6],
                ring_bytes[off + 7],
            ]);
            cursor += 1;
            copied += 1;
        }
        self.last_put = cursor;
        copied
    }
}

/// Hopper/Blackwell Confidential Compute (`0xcb33`) hardware & SPDM session state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfidentialComputeState {
    pub hw_cc_enabled: bool,
    pub spdm_session_ready: bool,
    pub key_rotation_epoch: u32,
}

impl Default for ConfidentialComputeState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfidentialComputeState {
    pub const fn new() -> Self {
        Self {
            hw_cc_enabled: false,
            spdm_session_ready: false,
            key_rotation_epoch: 0,
        }
    }

    /// Probes `NV_PFB_PRI_MMU_CC_CTL` to detect hardware Confidential Compute mode.
    pub fn probe_hw(&mut self, io: &mut impl RegisterIo) -> Result<bool, NvStatus> {
        let ctl = io.read32(NV_PFB_PRI_MMU_CC_CTL)?;
        self.hw_cc_enabled = (ctl & MMU_CC_CTL_ENABLE_BIT) != 0;
        Ok(self.hw_cc_enabled)
    }

    /// Marks the SPDM attestation & bounce-buffer encryption session active.
    pub fn complete_spdm_handshake(&mut self) -> NvStatus {
        if !self.hw_cc_enabled {
            return NvStatus(0x56); // NV_ERR_NOT_SUPPORTED
        }
        self.spdm_session_ready = true;
        self.key_rotation_epoch = self.key_rotation_epoch.saturating_add(1);
        NvStatus::OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockGspRegs {
        head: u32,
        tail: u32,
        cc_ctl: u32,
    }

    impl RegisterIo for MockGspRegs {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            match offset {
                NV_PGSP_QUEUE_TAIL_0 => Ok(self.tail),
                NV_PFB_PRI_MMU_CC_CTL => Ok(self.cc_ctl),
                _ => Ok(0),
            }
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if offset == NV_PGSP_QUEUE_HEAD_0 {
                self.head = value;
            }
            Ok(())
        }
    }

    #[test]
    fn gsp_live_queue_libos_log_and_cc_work() {
        let mut regs = MockGspRegs {
            head: 0,
            tail: 0,
            cc_ctl: MMU_CC_CTL_ENABLE_BIT,
        };
        let mut q = GspLiveQueue::new(16);
        assert_eq!(q.free_slots(), 15);
        assert_eq!(q.submit_and_ring(&mut regs, 3).unwrap(), 1);
        assert_eq!(regs.head, 3);
        regs.tail = 2;
        assert_eq!(q.sync_tail(&mut regs).unwrap(), 2);
        assert_eq!(q.free_slots(), 14);

        // LIBOS log ring with 2 new words.
        let mut ring = [0u8; 40]; // 8B put + 4 words
        ring[0..8].copy_from_slice(&2u64.to_le_bytes());
        ring[8..16].copy_from_slice(&0x1111_2222_3333_4444u64.to_le_bytes());
        ring[16..24].copy_from_slice(&0x5555_6666_7777_8888u64.to_le_bytes());
        let mut cursor = LibosLogCursor::new();
        let mut out = [0u64; 4];
        assert_eq!(cursor.drain_words(&ring, &mut out), 2);
        assert_eq!(out[0], 0x1111_2222_3333_4444);
        assert_eq!(out[1], 0x5555_6666_7777_8888);
        assert_eq!(cursor.drain_words(&ring, &mut out), 0);

        // Confidential Compute probe + SPDM handshake.
        let mut cc = ConfidentialComputeState::new();
        assert!(cc.probe_hw(&mut regs).unwrap());
        assert_eq!(cc.complete_spdm_handshake(), NvStatus::OK);
        assert!(cc.spdm_session_ready);
        assert_eq!(cc.key_rotation_epoch, 1);
    }
}
