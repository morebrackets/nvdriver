//! The GSP message queue library of 615.71.09 (`src/nvidia/src/libraries/msgq/msgq.c`, `msgq_priv.h`).
//!
//! Unlike 580.178.04 (read/write pointers in the shared-memory queue headers), 615 keeps monotonic 32-bit
//! counters in GPU registers: the sender's write counter in its `head` register, the receiver's read counter in
//! the sender's `tail` register; a slot is `counter % msgCount`. On AD10x the RM task queue uses
//! `NV_PGSP_QUEUE_HEAD/TAIL(0)` for the command queue and `NV_PGSP_MSGQ_HEAD/TAIL(0)` for the status queue
//! (`gpuGetGspMsgQueueRegisters_TU102`). The backing store holds a 32-byte `msgqTxHeader` and the entries.
//!
//! This module mirrors every function of `msgq.c` including its return codes and the register-reset recovery in
//! `msgqTxGetFreeSpace` / `msgqRxGetReadAvailable`; it does not touch memory itself: callers write the header
//! bytes and copy entries at the returned offsets. Checked against NVIDIA's compiled `msgq.c` by
//! `tools/oracle_msgq_615.py` (`msgq615_vectors.rs`).

/// `MSGQ_VERSION_MAJOR` / `MSGQ_VERSION_MINOR`
pub const VERSION_MAJOR: u16 = 2;
pub const VERSION_MINOR: u16 = 0;
/// `MSGQ_MSG_SIZE_MIN`
pub const MSG_SIZE_MIN: u32 = 16;
/// `MSGQ_META_MIN_ALIGN` / `MSGQ_META_MAX_ALIGN` (log2)
pub const META_MIN_ALIGN: u32 = 3;
pub const META_MAX_ALIGN: u32 = 12;
/// `sizeof(msgqTxHeader)`
pub const TX_HEADER_BYTES: usize = 32;

/// `NV_PGSP_QUEUE_HEAD(i)` / `NV_PGSP_QUEUE_TAIL(i)` / `NV_PGSP_MSGQ_HEAD(i)` / `NV_PGSP_MSGQ_TAIL(i)`
/// (`dev_gsp.h`, stride 8).
pub const fn gsp_queue_head(i: u32) -> u32 {
    0x110c00 + i * 8
}
pub const fn gsp_queue_tail(i: u32) -> u32 {
    0x110c04 + i * 8
}
pub const fn gsp_msgq_head(i: u32) -> u32 {
    0x110c80 + i * 8
}
pub const fn gsp_msgq_tail(i: u32) -> u32 {
    0x110c84 + i * 8
}

/// `READ_REG` / `WRITE_REG` (`osGpuReadReg032` / `osGpuWriteReg032`).
pub trait Regs {
    fn read(&mut self, reg: u32) -> u32;
    fn write(&mut self, reg: u32, value: u32);
    /// Fallible register write for hosts whose BAR0 write can be refused before hitting hardware
    /// (e.g., PCI device removed or suspend-revoked). Returns `true` when the write was issued.
    fn try_write(&mut self, reg: u32, value: u32) -> bool {
        self.write(reg, value);
        true
    }
}

/// `msgqTxHeader`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TxHeader {
    pub version_major: u16,
    pub version_minor: u16,
    pub size: u32,
    pub msg_size: u32,
    pub msg_count: u32,
    pub entry_off: u32,
}

impl TxHeader {
    pub fn to_bytes(&self) -> [u8; TX_HEADER_BYTES] {
        let mut b = [0u8; TX_HEADER_BYTES];
        b[0..2].copy_from_slice(&self.version_major.to_le_bytes());
        b[2..4].copy_from_slice(&self.version_minor.to_le_bytes());
        b[4..8].copy_from_slice(&self.size.to_le_bytes());
        b[8..12].copy_from_slice(&self.msg_size.to_le_bytes());
        b[12..16].copy_from_slice(&self.msg_count.to_le_bytes());
        b[16..20].copy_from_slice(&self.entry_off.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        if b.len() < TX_HEADER_BYTES {
            return None;
        }
        let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        Some(Self {
            version_major: u16::from_le_bytes([b[0], b[1]]),
            version_minor: u16::from_le_bytes([b[2], b[3]]),
            size: u32_at(4),
            msg_size: u32_at(8),
            msg_count: u32_at(12),
            entry_off: u32_at(16),
        })
    }
}

const fn align_up(v: u32, a: u32) -> u32 {
    (v + a - 1) & !(a - 1)
}

/// `msgqMetadata` (one end of a queue pair: our TX ring and their TX ring as our RX).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Msgq {
    pub tx: TxHeader,
    reg_tx_head: u32,
    reg_tx_tail: u32,
    tx_write_ptr: u32,
    tx_read_ptr: u32,
    tx_free: u32,
    tx_linked: bool,
    pub rx: TxHeader,
    reg_rx_head: u32,
    reg_rx_tail: u32,
    rx_write_ptr: u32,
    rx_read_ptr: u32,
    rx_avail: u32,
    rx_linked: bool,
}

impl Msgq {
    /// `msgqInit`: all zero.
    pub const fn new() -> Self {
        Self {
            tx: TxHeader {
                version_major: 0,
                version_minor: 0,
                size: 0,
                msg_size: 0,
                msg_count: 0,
                entry_off: 0,
            },
            reg_tx_head: 0,
            reg_tx_tail: 0,
            tx_write_ptr: 0,
            tx_read_ptr: 0,
            tx_free: 0,
            tx_linked: false,
            rx: TxHeader {
                version_major: 0,
                version_minor: 0,
                size: 0,
                msg_size: 0,
                msg_count: 0,
                entry_off: 0,
            },
            reg_rx_head: 0,
            reg_rx_tail: 0,
            rx_write_ptr: 0,
            rx_read_ptr: 0,
            rx_avail: 0,
            rx_linked: false,
        }
    }

    /// `msgqTxCreate`. `write_header` stores the header bytes at the start of our backing store (the reference's
    /// `fcnBackendRw` write or `portMemCopy`) and returns `false` when it could not; it is called before `regHead`
    /// is reset, and that store must be visible to the peer before the register write (the reference's
    /// `portAtomicMemoryFenceStore`; a Linux `writel` orders it). A failed header write returns -1 without touching
    /// the register; the queue state is then left as the reference leaves it (linked).
    #[allow(clippy::too_many_arguments)]
    pub fn tx_create(
        &mut self,
        regs: &mut impl Regs,
        size: u32,
        msg_size: u32,
        hdr_align: u32,
        entry_align: u32,
        reg_head: u32,
        reg_tail: u32,
        write_header: impl FnOnce(&[u8; TX_HEADER_BYTES]) -> bool,
    ) -> i32 {
        if self.tx_linked {
            return -1;
        }
        if msg_size < MSG_SIZE_MIN || msg_size > size {
            return -1;
        }
        if !(META_MIN_ALIGN..=META_MAX_ALIGN).contains(&hdr_align)
            || !(META_MIN_ALIGN..=META_MAX_ALIGN).contains(&entry_align)
        {
            return -1;
        }
        // portMemSet(&tx) and entryOff happen before the size check, as in the reference
        let entry_off = align_up(TX_HEADER_BYTES as u32, 1 << entry_align);
        self.tx = TxHeader {
            entry_off,
            ..TxHeader::default()
        };
        if size < entry_off.wrapping_add(msg_size) {
            return -1;
        }
        self.tx = TxHeader {
            version_major: VERSION_MAJOR,
            version_minor: VERSION_MINOR,
            size,
            msg_size,
            msg_count: (size - entry_off) / msg_size,
            entry_off,
        };
        self.tx_linked = true;
        self.tx_write_ptr = 0;
        self.rx_avail = 0;
        self.tx_free = self.tx.msg_count;
        self.reg_tx_head = reg_head;
        self.reg_tx_tail = reg_tail;
        if !write_header(&self.tx.to_bytes()) {
            return -1;
        }
        regs.write(reg_head, 0);
        0
    }

    /// `msgqRxLink` with the peer's header already read from its backing store (`their`); 0 or the reference's
    /// negative code. After all of the reference's checks, an `entry_off` inside the peer's 32-byte header or past
    /// `size - msg_size` is refused with -12 (not in the reference, whose peer never sends one; -11 is its failed
    /// backend read): entries there would overlap the header the peer keeps at the start of its store, or lie
    /// outside the store (the reference's 32-bit sums wrap, so its -6 and -10 checks can pass such a header).
    pub fn rx_link(
        &mut self,
        regs: &mut impl Regs,
        their: &TxHeader,
        size: u32,
        msg_size: u32,
        reg_head: u32,
        reg_tail: u32,
    ) -> i32 {
        if self.rx_linked {
            return -1;
        }
        if msg_size < MSG_SIZE_MIN {
            return -2;
        }
        if msg_size > size {
            return -3;
        }
        if !self.tx_linked {
            return -4;
        }
        self.rx = *their;
        if size < self.rx.entry_off.wrapping_add(msg_size) {
            return -6;
        }
        if self.rx.size != size {
            return -7;
        }
        if self.rx.msg_size != msg_size {
            return -8;
        }
        if self.rx.version_major != VERSION_MAJOR {
            return -9;
        }
        // C computes this in unsigned 32-bit arithmetic: a garbage header must not panic here
        if self.rx.msg_count != size.wrapping_sub(self.rx.entry_off) / msg_size {
            return -10;
        }
        // msg_size <= size (-3 above)
        if self.rx.entry_off < TX_HEADER_BYTES as u32 || self.rx.entry_off > size - msg_size {
            return -12;
        }
        self.rx_linked = true;
        self.reg_rx_head = reg_head;
        self.reg_rx_tail = reg_tail;
        self.rx_read_ptr = 0;
        regs.write(reg_tail, 0);
        0
    }

    pub const fn tx_linked(&self) -> bool {
        self.tx_linked
    }

    pub const fn rx_linked(&self) -> bool {
        self.rx_linked
    }

    /// `msgqTxGetFreeSpace`
    pub fn tx_free_space(&mut self, regs: &mut impl Regs) -> u32 {
        if !self.tx_linked {
            return 0;
        }
        let mut read = regs.read(self.reg_tx_tail);
        if self.tx_write_ptr.wrapping_sub(read) > self.tx.msg_count {
            read = if read == 0
                && self.tx_write_ptr.wrapping_sub(self.tx_read_ptr) == self.tx.msg_count
            {
                self.tx_write_ptr
            } else {
                self.tx_read_ptr
            };
        }
        self.tx_read_ptr = read;
        self.tx_free = self
            .tx
            .msg_count
            .wrapping_sub(self.tx_write_ptr.wrapping_sub(self.tx_read_ptr));
        self.tx_free
    }

    /// `msgqTxGetWriteBuffer`: byte offset of pending entry `n` in our backing store.
    pub fn tx_write_buffer(&mut self, regs: &mut impl Regs, n: u32) -> Option<u32> {
        if !self.tx_linked {
            return None;
        }
        if n >= self.tx_free && n >= self.tx_free_space(regs) {
            return None;
        }
        if self.tx.msg_count == 0 {
            return None; // not reachable after a successful msgqTxCreate; no division by zero in the kernel
        }
        let wp = self.tx_write_ptr.wrapping_add(n) % self.tx.msg_count;
        Some(
            self.tx
                .entry_off
                .wrapping_add(wp.wrapping_mul(self.tx.msg_size)),
        )
    }

    /// `msgqTxSubmitBuffers`. Returns `-2` (leaving `tx_write_ptr` and `tx_free` unchanged) when
    /// [`Regs::try_write`] confirms the head-register write was refused before reaching hardware.
    pub fn tx_submit(&mut self, regs: &mut impl Regs, n: u32) -> i32 {
        if !self.tx_linked {
            return -1;
        }
        if n > self.tx_free && n > self.tx_free_space(regs) {
            return -1;
        }
        let next = self.tx_write_ptr.wrapping_add(n);
        if !regs.try_write(self.reg_tx_head, next) {
            return -2;
        }
        self.tx_write_ptr = next;
        self.tx_free = self.tx_free.wrapping_sub(n);
        0
    }

    /// `msgqTxGetPending`
    pub fn tx_pending(&mut self, regs: &mut impl Regs) -> u32 {
        if !self.tx_linked {
            return 0;
        }
        self.tx.msg_count.wrapping_sub(self.tx_free_space(regs))
    }

    /// `msgqRxGetReadAvailable`
    pub fn rx_available(&mut self, regs: &mut impl Regs) -> u32 {
        if !self.rx_linked {
            return 0;
        }
        let write = self.rx_write_from(regs.read(self.reg_rx_head));
        self.rx_write_ptr = write;
        self.rx_avail = self.rx_write_ptr.wrapping_sub(self.rx_read_ptr);
        self.rx_avail
    }

    /// The write pointer `msgqRxGetReadAvailable` uses for a head register value `head`: an out-of-window value
    /// falls back to the cached one (or, at a wrap to 0 with the queue full, to the read pointer).
    fn rx_write_from(&self, head: u32) -> u32 {
        if head.wrapping_sub(self.rx_read_ptr) > self.rx.msg_count {
            if head == 0 && self.rx_write_ptr.wrapping_sub(self.rx_read_ptr) == self.rx.msg_count {
                self.rx_read_ptr
            } else {
                self.rx_write_ptr
            }
        } else {
            head
        }
    }

    /// Whether [`Self::rx_available`] would report entries, as a read-only hint (the cached write pointer is used
    /// for the same out-of-window decision but not updated), for a caller that only decides whether to drain.
    pub fn rx_maybe_available(&self, regs: &mut impl Regs) -> bool {
        self.rx_linked && self.rx_write_from(regs.read(self.reg_rx_head)) != self.rx_read_ptr
    }

    /// `msgqRxGetReadBuffer`: byte offset of available entry `n` in their backing store.
    pub fn rx_read_buffer(&mut self, regs: &mut impl Regs, n: u32) -> Option<u32> {
        if !self.rx_linked {
            return None;
        }
        if n >= self.rx_avail && n >= self.rx_available(regs) {
            return None;
        }
        if self.rx.msg_count == 0 {
            return None; // only a peer header that is garbage gets here (C would divide by zero)
        }
        let rp = self.rx_read_ptr.wrapping_add(n) % self.rx.msg_count;
        Some(
            self.rx
                .entry_off
                .wrapping_add(rp.wrapping_mul(self.rx.msg_size)),
        )
    }

    /// `msgqRxMarkConsumed`
    pub fn rx_mark_consumed(&mut self, regs: &mut impl Regs, n: u32) -> i32 {
        if !self.rx_linked {
            return -1;
        }
        if n > self.rx_avail && n > self.rx_available(regs) {
            return -1;
        }
        self.rx_read_ptr = self.rx_read_ptr.wrapping_add(n);
        regs.write(self.reg_rx_tail, self.rx_read_ptr);
        self.rx_avail = self.rx_avail.wrapping_sub(n);
        0
    }
}

// ---- GSP_MSG_QUEUE_ELEMENT framing on top of the queue (message_queue_cpu.c, without Confidential Computing) ----

/// `queueElementHdrSize` without CC (`GSP_MSG_QUEUE_ELEMENT_SIZE_NO_ENCRYPTION`).
pub const ELEMENT_HDR_BYTES: u32 = crate::gpu::gsp_rpc::MSG_ELEM_HDR_620_NO_ENC as u32;
/// `queueElementSizeMin` (one queue entry) and `queueElementSizeMax` (one record) of the RM task queue.
pub const ELEMENT_SIZE_MIN: u32 = 0x1000;
pub const ELEMENT_SIZE_MAX: u32 = 0x10000;

use crate::gpu::gsp_rpc::{MCTP_MAGIC, MCTP_MAGIC_SEEN, MCTP_MSG_HEADER_VENDOR_ID_NV};
use crate::le::idx;

/// The queue backing stores as the CPU sees them: the command queue (written by us) and the status queue
/// (written by GSP). Offsets are the ones `Msgq` returns, relative to the start of each store.
/// Each copy returns `false` when it could not be done (the reference's `portMemCopy` cannot fail; nvdriver's
/// DMA accessors can): the queue then stops before it publishes or consumes anything built on that copy. The one
/// exception is `write_status_u32`, used only for the `MCTP_MAGIC_SEEN` mark of a record already read whole: a
/// failed mark is ignored and the record is consumed, losing only the stale-record hint for that slot.
pub trait QueueMem {
    #[must_use]
    fn read_status(&mut self, offset: u32, dst: &mut [u8]) -> bool;
    #[must_use]
    fn write_status_u32(&mut self, offset: u32, value: u32) -> bool;
    #[must_use]
    fn write_command(&mut self, offset: u32, src: &[u8]) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    /// `NV_ERR_INVALID_PARAM_STRUCT`: a record too long to send, or a received size out of range.
    InvalidParamStruct,
    /// `NV_ERR_BUSY_RETRY`: no room in the command queue before `wait` gave up.
    BusyRetry,
    /// `NV_ERR_INVALID_STATE`: `msgqTxSubmitBuffers` refused.
    InvalidState,
    /// `NV_ERR_NOT_READY`: only part of a multi-element record was available.
    NotReady,
    /// `NV_ERR_INVALID_DATA`: bad MCTP version, vendor or magic, or only already-seen records.
    InvalidData,
    /// `NV_ERR_GENERIC`: `msgqRxMarkConsumed` refused.
    Generic,
    /// nvdriver only: a copy to or from the queue memory failed (`QueueMem`); nothing was published or consumed.
    Memory,
    /// nvdriver only: the command-head BAR0 write was refused before publishing; queue pointers are unchanged.
    RegWrite,
}

impl QueueError {
    pub const fn nv_status(self) -> u32 {
        match self {
            QueueError::InvalidParamStruct => 0x3a,
            QueueError::BusyRetry => 0x03,
            QueueError::InvalidState => 0x40,
            QueueError::NotReady => 0x55,
            QueueError::InvalidData => 0x25,
            QueueError::Generic | QueueError::Memory | QueueError::RegWrite => 0xffff,
        }
    }
}

/// `gspMsgQueueBytesToElements`
pub const fn bytes_to_elements(bytes: u32) -> u32 {
    bytes.div_ceil(ELEMENT_SIZE_MIN)
}

/// `GspMsgQueueSendCommand` (`message_queue_cpu.c:483`). `staging` is the working copy of the command queue
/// element (`pCmdQueueElement`, `ELEMENT_SIZE_MAX` bytes) whose payload, `size` bytes at `ELEMENT_HDR_BYTES`,
/// the caller has filled. The element header is written here; whole elements are copied, as the reference
/// does. `wait` stands for the reference's 1 s `gpuCheckTimeout` loop per element: `true` keeps waiting for
/// room, `false` means the timeout expired.
pub fn send_command(
    q: &mut Msgq,
    regs: &mut impl Regs,
    mem: &mut impl QueueMem,
    staging: &mut [u8],
    nvdm_type: u8,
    size: u32,
    mut wait: impl FnMut() -> bool,
) -> Result<(), QueueError> {
    use crate::gpu::gsp_rpc::{mctp_create_nvdm_header, mctp_create_transport_header};
    if u64::from(ELEMENT_HDR_BYTES) + u64::from(size) > u64::from(ELEMENT_SIZE_MAX) {
        return Err(QueueError::InvalidParamStruct);
    }
    let total = ELEMENT_HDR_BYTES + size;
    idx::put_u32(staging, 0, MCTP_MAGIC);
    idx::put_u32(staging, 4, total);
    idx::put_u32(staging, 8, mctp_create_transport_header(1, 1, 0, 0, 0));
    idx::put_u32(staging, 12, mctp_create_nvdm_header(nvdm_type));
    let n = bytes_to_elements(total);
    idx::put_u32(staging, 16, size); // noEncryption.nvdmPayloadSize
    idx::put_u32(staging, 20, 0); // noEncryption.reserved
    for i in 0..n {
        let off = loop {
            // one at a time: consecutive elements may wrap
            if let Some(off) = q.tx_write_buffer(regs, i) {
                break Some(off);
            }
            if !wait() {
                break None;
            }
        };
        let Some(off) = off else {
            return Err(QueueError::BusyRetry);
        };
        let s = (i * ELEMENT_SIZE_MIN) as usize;
        if !mem.write_command(off, &staging[s..s + ELEMENT_SIZE_MIN as usize]) {
            // before msgqTxSubmitBuffers: the write pointer has not moved, GSP sees nothing
            return Err(QueueError::Memory);
        }
    }
    match q.tx_submit(regs, n) {
        0 => Ok(()),
        -2 => Err(QueueError::RegWrite),
        _ => Err(QueueError::InvalidState),
    }
}

/// `GspMsgQueueReceiveStatus` (`message_queue_cpu.c:634`): copies the next status record into `staging`
/// (`ELEMENT_SIZE_MAX` bytes) and returns its NVDM type, or `Ok(None)` when the queue is empty
/// (`NV_WARN_NOTHING_TO_DO`). A record that was read is marked `MCTP_MAGIC_SEEN` in shared memory; up to 16
/// already-seen records are skipped, and every attempt that does not return early consumes its elements, as
/// in the reference.
///
/// That includes a record whose continuation was still missing after the retries (`NotReady`): the reference's
/// `exit:` path retires the declared element count all the same (580.178.04, 615.71.09, 620.85.02, 621.73.03), so
/// elements that arrive between the last read and the retirement are consumed unread. The CPU side of the
/// reference publishes a record whole (one `msgqTxSubmitBuffers` for all its elements, after the copies); that
/// GSP-RM does the same is not shown here. This function stays the reference (its trace is checked against the
/// compiled 615.71.09 code); the production receiver is [`receive_status_whole`], which leaves an incomplete record
/// queued and reads it once it is whole, as `gsp_transport::recv_rpc_620` does. The GA10x drain (`ga10x_gsp.rs`,
/// `recv_gmc`) uses it.
pub fn receive_status(
    q: &mut Msgq,
    regs: &mut impl Regs,
    mem: &mut impl QueueMem,
    staging: &mut [u8],
) -> Result<Option<u8>, QueueError> {
    let mut max_retries = 3u32;
    let mut seen_ignores = 16u32;
    let mut n_elements = 1u32;
    let mut status: Result<(), QueueError> = Ok(());
    let mut nvdm_type = 0u8;
    let mut retries = 0u32;
    'retry: while retries < max_retries {
        status = Ok(());
        n_elements = 1;
        let mut first_off = 0u32;
        let mut i = 0u32;
        while i < n_elements {
            let Some(off) = q.rx_read_buffer(regs, i) else {
                if i == 0 {
                    return Ok(None);
                }
                status = Err(QueueError::NotReady); // the rest is still in flight
                break;
            };
            let s = (i * ELEMENT_SIZE_MIN) as usize;
            if !mem.read_status(off, &mut staging[s..s + ELEMENT_SIZE_MIN as usize]) {
                // nothing parsed from a copy that did not happen, and nothing consumed: the record stays queued
                return Err(QueueError::Memory);
            }
            if i == 0 {
                let payload = idx::u32(staging, 4);
                if !(ELEMENT_HDR_BYTES..=ELEMENT_SIZE_MAX).contains(&payload) {
                    status = Err(QueueError::InvalidParamStruct);
                    break;
                }
                n_elements = bytes_to_elements(payload);
                first_off = off;
            }
            i += 1;
        }
        if status.is_err() {
            retries += 1;
            continue;
        }
        let magic = idx::u32(staging, 0);
        let mctp_header = idx::u32(staging, 8);
        let nvdm_header = idx::u32(staging, 12);
        if mctp_header & 0xf != 1                                       // MCTP_HEADER_VERSION 3:0
            || (nvdm_header >> 8) & 0xffff != MCTP_MSG_HEADER_VENDOR_ID_NV // MCTP_MSG_HEADER_VENDOR_ID 23:8
            || (magic != MCTP_MAGIC && magic != MCTP_MAGIC_SEEN)
        {
            status = Err(QueueError::InvalidData);
            retries += 1;
            continue;
        }
        nvdm_type = (nvdm_header >> 24) as u8; // MCTP_MSG_HEADER_NVDM_TYPE 31:24
        if magic == MCTP_MAGIC_SEEN {
            // a stale record: skip it
            status = Err(QueueError::InvalidData);
            if seen_ignores > 0 {
                seen_ignores -= 1;
                max_retries += 1;
                if q.rx_mark_consumed(regs, n_elements) < 0 {
                    status = Err(QueueError::Generic);
                    break 'retry;
                }
            } else {
                max_retries = 0;
            }
            retries += 1;
            continue;
        }
        // the record was read whole; a failed seen-mark only loses the stale-record hint, as the tail moves past it
        let _ = mem.write_status_u32(first_off, MCTP_MAGIC_SEEN);
        break;
    }
    // exit:
    if q.rx_mark_consumed(regs, n_elements) < 0 {
        status = Err(QueueError::Generic);
    }
    status.map(|()| Some(nvdm_type))
}

/// What [`peek_status`] found at the head of the status queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusPeek {
    /// No record (`receive_status` would return `Ok(None)`).
    Empty,
    /// The head record declares more elements than GSP has published so far: not read yet, nothing consumed.
    Incomplete,
    /// A whole record already marked `MCTP_MAGIC_SEEN` with a header the reference accepts: a stale one the reference
    /// skips by retiring its elements (the count given).
    Stale(u32),
    /// The head record is whole, or its size is out of range (then `receive_status` refuses and retires it).
    Ready,
}

/// Not part of the reference: whether the record at the head of the status queue can be handed to
/// [`receive_status`] without that consuming elements it has not read. Reads the head element's MCTP header and
/// compares the element count `mctpPayloadSize` declares with the published ones; moves no read pointer and writes
/// no register. `Err(QueueError::Memory)` when the header copy failed (nothing consumed).
pub fn peek_status(
    q: &mut Msgq,
    regs: &mut impl Regs,
    mem: &mut impl QueueMem,
) -> Result<StatusPeek, QueueError> {
    let Some(off) = q.rx_read_buffer(regs, 0) else {
        return Ok(StatusPeek::Empty);
    };
    let mut hdr = [0u8; 16];
    if !mem.read_status(off, &mut hdr) {
        return Err(QueueError::Memory);
    }
    let payload = idx::u32(&hdr, 4);
    if !(ELEMENT_HDR_BYTES..=ELEMENT_SIZE_MAX).contains(&payload) {
        return Ok(StatusPeek::Ready);
    }
    let n = bytes_to_elements(payload);
    if n > q.rx_available(regs) {
        return Ok(StatusPeek::Incomplete);
    }
    // the reference's header checks, then its stale-record test
    let (magic, mctp_header, nvdm_header) =
        (idx::u32(&hdr, 0), idx::u32(&hdr, 8), idx::u32(&hdr, 12));
    if magic == MCTP_MAGIC_SEEN
        && mctp_header & 0xf == 1
        && (nvdm_header >> 8) & 0xffff == MCTP_MSG_HEADER_VENDOR_ID_NV
    {
        return Ok(StatusPeek::Stale(n));
    }
    Ok(StatusPeek::Ready)
}

/// What [`receive_status_whole`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    /// A record was read into `staging` and retired: its NVDM type.
    Record(u8),
    /// The queue is empty.
    Empty,
    /// The head record is not yet published whole: left queued, nothing consumed.
    Incomplete,
}

/// Not part of the reference: [`receive_status`] for production callers. Every new head of the queue is checked with
/// [`peek_status`] before anything of it is consumed: stale (`MCTP_MAGIC_SEEN`) records are retired here, as the
/// reference retires them (16 skipped, the 17th retired with `InvalidData`), and `receive_status` is called only for
/// a whole, unseen head, so it neither skips into nor retires a record whose elements are still being published.
pub fn receive_status_whole(
    q: &mut Msgq,
    regs: &mut impl Regs,
    mem: &mut impl QueueMem,
    staging: &mut [u8],
) -> Result<Received, QueueError> {
    let mut seen_ignores = 16u32;
    loop {
        match peek_status(q, regs, mem)? {
            StatusPeek::Empty => return Ok(Received::Empty),
            StatusPeek::Incomplete => return Ok(Received::Incomplete),
            StatusPeek::Stale(n) => {
                if q.rx_mark_consumed(regs, n) < 0 {
                    return Err(QueueError::Generic);
                }
                if seen_ignores == 0 {
                    return Err(QueueError::InvalidData);
                }
                seen_ignores -= 1;
            }
            StatusPeek::Ready => {
                return receive_status(q, regs, mem, staging)
                    .map(|r| r.map_or(Received::Empty, Received::Record));
            }
        }
    }
}

#[cfg(test)]
#[path = "msgq_gmc_tests.rs"]
mod tests;
