//! Replays the script of `tools/oracle_msgq_615.py` on `msgq_gmc.rs` and compares the trace (results and register
//! accesses, in order) with NVIDIA's compiled 615.71.09 `msgq.c` (`msgq615_vectors.rs`).
extern crate std;

use super::*;
use std::format;
use std::string::String;
use std::vec::Vec;

#[allow(dead_code)]
pub(super) enum Step {
    TxCreate {
        ep: usize,
        size: u32,
        msg: u32,
        hdr_align: u32,
        entry_align: u32,
        head: u32,
        tail: u32,
    },
    RxLink {
        ep: usize,
        size: u32,
        msg: u32,
        head: u32,
        tail: u32,
    },
    Free(usize),
    Pending(usize),
    Avail(usize),
    Wbuf(usize, u32),
    Rbuf(usize, u32),
    Submit(usize, u32),
    Consume(usize, u32),
    SetReg(u32, u32),
    Poke16(usize, usize, u16),
    Poke32(usize, usize, u32),
}

mod vectors {
    use super::Step;
    include!("../profile/v615_71_09/vectors/msgq.rs");
}

/// A register file that logs accesses as the reference harness prints them.
struct LogRegs {
    values: [u32; 0x100],
    log: Vec<String>,
}

impl LogRegs {
    fn idx(reg: u32) -> usize {
        ((reg - 0x110c00) / 4) as usize
    }
}

impl Regs for LogRegs {
    fn read(&mut self, reg: u32) -> u32 {
        let v = self.values[Self::idx(reg)];
        self.log.push(format!("R {reg} {v}"));
        v
    }
    fn write(&mut self, reg: u32, value: u32) {
        self.log.push(format!("W {reg} {value}"));
        self.values[Self::idx(reg)] = value;
    }
}

fn offset(o: Option<u32>) -> String {
    o.map_or_else(|| String::from("null"), |v| format!("{v}"))
}

#[test]
fn msgq_matches_reference_trace() {
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let mut store = [[0u8; 256]; 2];
    let mut q = [Msgq::new(), Msgq::new()];
    for step in vectors::SCRIPT {
        match *step {
            Step::TxCreate {
                ep,
                size,
                msg,
                hdr_align,
                entry_align,
                head,
                tail,
            } => {
                let ours = &mut store[ep];
                let r = q[ep].tx_create(
                    &mut regs,
                    size,
                    msg,
                    hdr_align,
                    entry_align,
                    head,
                    tail,
                    |h| {
                        ours[..TX_HEADER_BYTES].copy_from_slice(h);
                        true
                    },
                );
                regs.log.push(format!("tx_create -> {r}"));
            }
            Step::RxLink {
                ep,
                size,
                msg,
                head,
                tail,
            } => {
                let their = TxHeader::from_bytes(&store[1 - ep]).unwrap();
                let r = q[ep].rx_link(&mut regs, &their, size, msg, head, tail);
                regs.log.push(format!("rx_link -> {r}"));
            }
            Step::Free(ep) => {
                let r = q[ep].tx_free_space(&mut regs);
                regs.log.push(format!("free -> {r}"));
            }
            Step::Pending(ep) => {
                let r = q[ep].tx_pending(&mut regs);
                regs.log.push(format!("pending -> {r}"));
            }
            Step::Avail(ep) => {
                let r = q[ep].rx_available(&mut regs);
                regs.log.push(format!("avail -> {r}"));
            }
            Step::Wbuf(ep, n) => {
                let r = q[ep].tx_write_buffer(&mut regs, n);
                regs.log.push(format!("wbuf -> {}", offset(r)));
            }
            Step::Rbuf(ep, n) => {
                let r = q[ep].rx_read_buffer(&mut regs, n);
                regs.log.push(format!("rbuf -> {}", offset(r)));
            }
            Step::Submit(ep, n) => {
                let r = q[ep].tx_submit(&mut regs, n);
                regs.log.push(format!("submit -> {r}"));
            }
            Step::Consume(ep, n) => {
                let r = q[ep].rx_mark_consumed(&mut regs, n);
                regs.log.push(format!("consume -> {r}"));
            }
            Step::SetReg(reg, v) => regs.values[LogRegs::idx(reg)] = v,
            Step::Poke16(ep, off, v) => store[ep][off..off + 2].copy_from_slice(&v.to_le_bytes()),
            Step::Poke32(ep, off, v) => store[ep][off..off + 4].copy_from_slice(&v.to_le_bytes()),
        }
    }
    assert_eq!(regs.log.len(), vectors::TRACE.len(), "trace length");
    for (i, (got, want)) in regs.log.iter().zip(vectors::TRACE.iter()).enumerate() {
        assert_eq!(got, want, "trace line {i}");
    }
}

#[test]
fn queue_registers_follow_dev_gsp() {
    assert_eq!((gsp_queue_head(0), gsp_queue_tail(0)), (0x110c00, 0x110c04));
    assert_eq!((gsp_msgq_head(0), gsp_msgq_tail(0)), (0x110c80, 0x110c84));
    // the RM task queue's header and entry layout: entryAlign = RM_PAGE_SHIFT -> entries start one page in
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let mut q = Msgq::new();
    assert_eq!(
        q.tx_create(
            &mut regs,
            0x40000,
            0x1000,
            4,
            12,
            gsp_queue_head(0),
            gsp_queue_tail(0),
            |_| true
        ),
        0
    );
    assert_eq!((q.tx.entry_off, q.tx.msg_count), (0x1000, 63));
}

#[allow(dead_code)]
pub(super) enum ElemStep {
    Send {
        nvdm_type: u8,
        size: u32,
        seed: u32,
        budget: u32,
    },
    Take(u32),
    Recv,
    Post {
        magic: u32,
        total: u32,
        mctp: u32,
        nvdm: u32,
        size: u32,
        seed: u32,
        submit: u32,
    },
}

mod elem_vectors {
    use super::ElemStep;
    include!("../profile/v615_71_09/vectors/msgq_elem.rs");
}

fn fnv(b: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &x in b {
        h ^= u64::from(x);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fill(b: &mut [u8], seed: u32) {
    for (i, x) in b.iter_mut().enumerate() {
        *x = (seed
            .wrapping_mul(31)
            .wrapping_add((i as u32).wrapping_mul(7))) as u8;
    }
}

/// Store A (command queue, ours) and store B (status queue, GSP's) as the CPU end sees them.
struct Stores {
    a: Vec<u8>,
    b: Vec<u8>,
}

impl QueueMem for Stores {
    fn read_status(&mut self, offset: u32, dst: &mut [u8]) -> bool {
        let o = offset as usize;
        dst.copy_from_slice(&self.b[o..o + dst.len()]);
        true
    }
    fn write_status_u32(&mut self, offset: u32, value: u32) -> bool {
        let o = offset as usize;
        self.b[o..o + 4].copy_from_slice(&value.to_le_bytes());
        true
    }
    fn write_command(&mut self, offset: u32, src: &[u8]) -> bool {
        let o = offset as usize;
        self.a[o..o + src.len()].copy_from_slice(src);
        true
    }
}

fn status_of<T>(r: &Result<T, QueueError>) -> u32 {
    r.as_ref().map_or_else(|e| e.nv_status(), |_| 0)
}

#[test]
fn element_framing_matches_reference_trace() {
    use elem_vectors::{CMD_SIZE, SCRIPT, STAT_SIZE, TRACE};
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let mut st = Stores {
        a: std::vec![0u8; CMD_SIZE as usize],
        b: std::vec![0u8; STAT_SIZE as usize],
    };
    let (mut cpu, mut gsp) = (Msgq::new(), Msgq::new());
    let r = cpu.tx_create(
        &mut regs,
        CMD_SIZE,
        0x1000,
        4,
        12,
        gsp_queue_head(0),
        gsp_queue_tail(0),
        |h| {
            st.a[..TX_HEADER_BYTES].copy_from_slice(h);
            true
        },
    );
    regs.log.push(format!("setup {r}"));
    let r = gsp.tx_create(
        &mut regs,
        STAT_SIZE,
        0x1000,
        4,
        12,
        gsp_msgq_head(0),
        gsp_msgq_tail(0),
        |h| {
            st.b[..TX_HEADER_BYTES].copy_from_slice(h);
            true
        },
    );
    regs.log.push(format!("setup {r}"));
    let r = cpu.rx_link(
        &mut regs,
        &TxHeader::from_bytes(&st.b).unwrap(),
        STAT_SIZE,
        0x1000,
        gsp_msgq_head(0),
        gsp_msgq_tail(0),
    );
    regs.log.push(format!("setup {r}"));
    let r = gsp.rx_link(
        &mut regs,
        &TxHeader::from_bytes(&st.a).unwrap(),
        CMD_SIZE,
        0x1000,
        gsp_queue_head(0),
        gsp_queue_tail(0),
    );
    regs.log.push(format!("setup {r}"));
    regs.log.push(format!("hdr {ELEMENT_HDR_BYTES}"));
    let mut staging = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    let mut gbuf = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    for step in SCRIPT {
        match *step {
            ElemStep::Send {
                nvdm_type,
                size,
                seed,
                budget,
            } => {
                staging.fill(0xa5);
                let n = size.min(0xffe8) as usize;
                fill(&mut staging[0x18..0x18 + n], seed);
                // the wait closure logs into the same trace as the register file
                let log = core::cell::RefCell::new(Vec::new());
                let mut left = budget;
                let mut regs2 = SharedLog {
                    inner: &mut regs,
                    extra: &log,
                };
                let r = send_command(
                    &mut cpu,
                    &mut regs2,
                    &mut st,
                    &mut staging,
                    nvdm_type,
                    size,
                    || {
                        log.borrow_mut().push(String::from("T"));
                        let keep = left > 0;
                        left = left.wrapping_sub(1);
                        keep
                    },
                );
                regs2.flush();
                regs.log.push(format!("send -> {}", status_of(&r)));
                regs.log.push(format!("A {} B {}", fnv(&st.a), fnv(&st.b)));
            }
            ElemStep::Take(n) => {
                for i in 0..n {
                    match gsp.rx_read_buffer(&mut regs, i) {
                        Some(off) => {
                            let o = off as usize;
                            regs.log.push(format!("E {}", fnv(&st.a[o..o + 0x1000])));
                        }
                        None => regs.log.push(String::from("E null")),
                    }
                }
                let r = gsp.rx_mark_consumed(&mut regs, n);
                regs.log.push(format!("take -> {r}"));
                regs.log.push(format!("A {} B {}", fnv(&st.a), fnv(&st.b)));
            }
            ElemStep::Recv => {
                staging.fill(0xa5);
                let r = receive_status(&mut cpu, &mut regs, &mut st, &mut staging);
                let (status, t) = match r {
                    Ok(None) => (0x10006, u32::MAX),
                    Ok(Some(t)) => (0, u32::from(t)),
                    Err(e) => (e.nv_status(), u32::MAX),
                };
                regs.log
                    .push(format!("recv -> {status} {t} {}", fnv(&staging)));
                regs.log.push(format!("A {} B {}", fnv(&st.a), fnv(&st.b)));
            }
            ElemStep::Post {
                magic,
                total,
                mctp,
                nvdm,
                size,
                seed,
                submit,
            } => {
                fill(&mut gbuf, seed);
                for (i, w) in [magic, total, mctp, nvdm, size, 0].into_iter().enumerate() {
                    gbuf[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
                }
                for i in 0..submit {
                    let Some(off) = gsp.tx_write_buffer(&mut regs, i) else {
                        regs.log.push(String::from("post: full"));
                        break;
                    };
                    let (o, s) = (off as usize, (i * 0x1000) as usize);
                    st.b[o..o + 0x1000].copy_from_slice(&gbuf[s..s + 0x1000]);
                }
                let r = gsp.tx_submit(&mut regs, submit);
                regs.log.push(format!("post -> {r}"));
                regs.log.push(format!("A {} B {}", fnv(&st.a), fnv(&st.b)));
            }
        }
    }
    assert_eq!(regs.log.len(), TRACE.len(), "trace length");
    for (i, (got, want)) in regs.log.iter().zip(TRACE.iter()).enumerate() {
        assert_eq!(got, want, "trace line {i}");
    }
}

/// Register accesses during a send interleave with the timeout checks; both go to one ordered log.
struct SharedLog<'a> {
    inner: &'a mut LogRegs,
    extra: &'a core::cell::RefCell<Vec<String>>,
}

impl SharedLog<'_> {
    fn flush(&mut self) {
        self.inner.log.append(&mut self.extra.borrow_mut());
    }
}

impl Regs for SharedLog<'_> {
    fn read(&mut self, reg: u32) -> u32 {
        self.flush();
        self.inner.read(reg)
    }
    fn write(&mut self, reg: u32, value: u32) {
        self.flush();
        self.inner.write(reg, value);
    }
}

#[test]
fn element_header_is_mctp_nvdm() {
    // 100-byte GMCAPI-type record: magic, mctpPayloadSize = 0x18 + 100, SOM|EOM|v1, vendor PCI 0x10de type 0x55
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let mut q = Msgq::new();
    assert_eq!(
        q.tx_create(
            &mut regs,
            0x7000,
            0x1000,
            4,
            12,
            gsp_queue_head(0),
            gsp_queue_tail(0),
            |_| true
        ),
        0
    );
    let mut st = Stores {
        a: std::vec![0u8; 0x7000],
        b: Vec::new(),
    };
    let mut staging = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    send_command(&mut q, &mut regs, &mut st, &mut staging, 0x55, 100, || {
        false
    })
    .unwrap();
    let w =
        |i: usize| u32::from_le_bytes(st.a[0x1000 + i * 4..0x1000 + i * 4 + 4].try_into().unwrap());
    assert_eq!(
        (w(0), w(1), w(2), w(3), w(4), w(5)),
        (0x4d43_5450, 124, 0xc000_0001, 0x5510_de7e, 100, 0)
    );
    assert_eq!(
        send_command(
            &mut q,
            &mut regs,
            &mut st,
            &mut staging,
            0x55,
            0x10000 - 0x17,
            || false
        ),
        Err(QueueError::InvalidParamStruct)
    );
}

#[test]
fn rx_link_refuses_entries_inside_the_peer_header() {
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let (size, msg) = (112u32, 16u32);
    // 0xffff_fff0: entry_off + msg_size wraps to 0 and (size - entry_off) / msg_size to 8, so the reference's own
    // checks pass a store offset far past the queue
    for (entry_off, want) in [
        (0u32, -12),
        (31, -12),
        (32, 0),
        (size - msg, 0),
        (0xffff_fff0, -12),
    ] {
        let mut q = Msgq::new();
        assert_eq!(
            q.tx_create(
                &mut regs,
                size,
                msg,
                4,
                3,
                gsp_queue_head(0),
                gsp_queue_tail(0),
                |_| true
            ),
            0
        );
        // a header that passes every check of msgqRxLink, msg_count included
        let their = TxHeader {
            version_major: VERSION_MAJOR,
            version_minor: VERSION_MINOR,
            size,
            msg_size: msg,
            msg_count: size.wrapping_sub(entry_off) / msg,
            entry_off,
        };
        regs.log.clear();
        let r = q.rx_link(
            &mut regs,
            &their,
            size,
            msg,
            gsp_msgq_head(0),
            gsp_msgq_tail(0),
        );
        assert_eq!(r, want, "entry_off {entry_off}");
        assert_eq!(q.rx_linked(), want == 0, "entry_off {entry_off}");
        if want != 0 {
            // refused before linking: the tail register is not reset
            assert!(regs.log.is_empty(), "entry_off {entry_off}: {:?}", regs.log);
        }
    }
}

#[test]
fn incomplete_status_record_stays_queued_until_whole() {
    // GSP publishes a 3-element record one element at a time: peek_status keeps it queued (no tail write) until all
    // three are published, then receive_status reads it whole, once
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let size = 0x8000u32;
    let mut st = Stores {
        a: Vec::new(),
        b: std::vec![0u8; size as usize],
    };
    let (mut cpu, mut gsp) = (Msgq::new(), Msgq::new());
    let (head, tail) = (gsp_msgq_head(0), gsp_msgq_tail(0));
    let b = &mut st.b;
    assert_eq!(
        gsp.tx_create(&mut regs, size, 0x1000, 4, 12, head, tail, |h| {
            b[..TX_HEADER_BYTES].copy_from_slice(h);
            true
        }),
        0
    );
    // msgqRxLink links only behind the CPU's own command queue
    assert_eq!(
        cpu.tx_create(
            &mut regs,
            size,
            0x1000,
            4,
            12,
            gsp_queue_head(0),
            gsp_queue_tail(0),
            |_| true
        ),
        0
    );
    let hdr = TxHeader::from_bytes(&st.b).unwrap();
    assert_eq!(cpu.rx_link(&mut regs, &hdr, size, 0x1000, head, tail), 0);
    let payload = 0x2000u32;
    let total = ELEMENT_HDR_BYTES + payload;
    assert_eq!(bytes_to_elements(total), 3);
    let mut rec = std::vec![0u8; 3 * 0x1000];
    fill(&mut rec, 7);
    for (i, w) in [MCTP_MAGIC, total, 0xc000_0001, 0x1010_de7e, payload, 0]
        .into_iter()
        .enumerate()
    {
        rec[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let tail_reg = |r: &LogRegs| r.values[LogRegs::idx(tail)];
    let tail_before = tail_reg(&regs);
    let mut staging = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    assert_eq!(
        peek_status(&mut cpu, &mut regs, &mut st),
        Ok(StatusPeek::Empty)
    );
    for i in 0..3usize {
        let off = gsp.tx_write_buffer(&mut regs, 0).unwrap() as usize;
        st.b[off..off + 0x1000].copy_from_slice(&rec[i * 0x1000..(i + 1) * 0x1000]);
        assert_eq!(gsp.tx_submit(&mut regs, 1), 0);
        let want = if i < 2 {
            StatusPeek::Incomplete
        } else {
            StatusPeek::Ready
        };
        assert_eq!(
            peek_status(&mut cpu, &mut regs, &mut st),
            Ok(want),
            "element {i}"
        );
        assert_eq!(
            tail_reg(&regs),
            tail_before,
            "nothing consumed after element {i}"
        );
    }
    assert_eq!(
        receive_status(&mut cpu, &mut regs, &mut st, &mut staging),
        Ok(Some(0x10))
    );
    assert_eq!(&staging[0x18..3 * 0x1000], &rec[0x18..]);
    assert_eq!(tail_reg(&regs), tail_before.wrapping_add(3));
    assert_eq!(
        peek_status(&mut cpu, &mut regs, &mut st),
        Ok(StatusPeek::Empty)
    );
    assert_eq!(
        receive_status(&mut cpu, &mut regs, &mut st, &mut staging),
        Ok(None)
    );
}

#[test]
fn stale_record_before_an_incomplete_one_retires_only_the_stale_one() {
    // a stale (MCTP_MAGIC_SEEN) 1-element record at the head, then a 3-element record GSP publishes one element at a
    // time: receive_status_whole retires the stale record, leaves the next one queued until it is whole, then reads
    // it once
    let mut regs = LogRegs {
        values: [0; 0x100],
        log: Vec::new(),
    };
    let size = 0x8000u32;
    let mut st = Stores {
        a: Vec::new(),
        b: std::vec![0u8; size as usize],
    };
    let (mut cpu, mut gsp) = (Msgq::new(), Msgq::new());
    let (head, tail) = (gsp_msgq_head(0), gsp_msgq_tail(0));
    let b = &mut st.b;
    assert_eq!(
        gsp.tx_create(&mut regs, size, 0x1000, 4, 12, head, tail, |h| {
            b[..TX_HEADER_BYTES].copy_from_slice(h);
            true
        }),
        0
    );
    // msgqRxLink links only behind the CPU's own command queue
    assert_eq!(
        cpu.tx_create(
            &mut regs,
            size,
            0x1000,
            4,
            12,
            gsp_queue_head(0),
            gsp_queue_tail(0),
            |_| true
        ),
        0
    );
    let hdr = TxHeader::from_bytes(&st.b).unwrap();
    assert_eq!(cpu.rx_link(&mut regs, &hdr, size, 0x1000, head, tail), 0);
    let header = |rec: &mut [u8], magic: u32, payload: u32| {
        for (i, w) in [
            magic,
            ELEMENT_HDR_BYTES + payload,
            0xc000_0001,
            0x1010_de7e,
            payload,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            rec[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
    };
    let mut stale = std::vec![0u8; 0x1000];
    fill(&mut stale, 3);
    header(&mut stale, MCTP_MAGIC_SEEN, 8);
    let mut rec = std::vec![0u8; 3 * 0x1000];
    fill(&mut rec, 7);
    header(&mut rec, MCTP_MAGIC, 0x2000);
    let tail_reg = |r: &LogRegs| r.values[LogRegs::idx(tail)];
    let mut staging = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    let mut publish = |regs: &mut LogRegs, st: &mut Stores, elem: &[u8]| {
        let off = gsp.tx_write_buffer(regs, 0).unwrap() as usize;
        st.b[off..off + 0x1000].copy_from_slice(elem);
        assert_eq!(gsp.tx_submit(regs, 1), 0);
    };
    publish(&mut regs, &mut st, &stale);
    for i in 0..3usize {
        publish(&mut regs, &mut st, &rec[i * 0x1000..(i + 1) * 0x1000]);
        let r = receive_status_whole(&mut cpu, &mut regs, &mut st, &mut staging);
        if i < 2 {
            assert_eq!(r, Ok(Received::Incomplete), "element {i}");
            // the stale record (1 element) is retired, nothing of the incomplete one
            assert_eq!(tail_reg(&regs), 1, "element {i}");
        } else {
            assert_eq!(r, Ok(Received::Record(0x10)));
            assert_eq!(tail_reg(&regs), 4);
        }
    }
    assert_eq!(&staging[0x18..3 * 0x1000], &rec[0x18..]);
    assert_eq!(
        receive_status_whole(&mut cpu, &mut regs, &mut st, &mut staging),
        Ok(Received::Empty)
    );
    assert_eq!(tail_reg(&regs), 4);
}

#[test]
fn failed_head_write_rolls_back_tx_state_and_returns_reg_write() {
    struct FallibleRegs {
        inner: LogRegs,
        fail_head_writes: bool,
    }
    impl Regs for FallibleRegs {
        fn read(&mut self, reg: u32) -> u32 {
            self.inner.read(reg)
        }
        fn write(&mut self, reg: u32, value: u32) {
            self.inner.write(reg, value);
        }
        fn try_write(&mut self, reg: u32, value: u32) -> bool {
            if self.fail_head_writes && reg == gsp_queue_head(0) {
                return false;
            }
            self.inner.write(reg, value);
            true
        }
    }

    let mut regs = FallibleRegs {
        inner: LogRegs {
            values: [0; 0x100],
            log: Vec::new(),
        },
        fail_head_writes: false,
    };
    let size = 0x8000u32;
    let mut st = Stores {
        a: std::vec![0u8; size as usize],
        b: Vec::new(),
    };
    let mut cpu = Msgq::new();
    let (head, tail) = (gsp_queue_head(0), gsp_queue_tail(0));
    let a = &mut st.a;
    assert_eq!(
        cpu.tx_create(&mut regs, size, 0x1000, 4, 12, head, tail, |h| {
            a[..TX_HEADER_BYTES].copy_from_slice(h);
            true
        }),
        0
    );
    let initial_pending = cpu.tx_pending(&mut regs);
    let first_off = cpu.tx_write_buffer(&mut regs, 0).unwrap();

    // Confirmed no-write on command head must fail with QueueError::RegWrite and leave
    // tx_write_ptr / tx_free rolled back so no phantom element is published later.
    regs.fail_head_writes = true;
    let mut staging = std::vec![0u8; ELEMENT_SIZE_MAX as usize];
    staging[0x18..0x20].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    assert_eq!(
        send_command(&mut cpu, &mut regs, &mut st, &mut staging, 0x25, 8, || {
            false
        }),
        Err(QueueError::RegWrite)
    );
    assert_eq!(regs.inner.values[LogRegs::idx(head)], 0);
    assert_eq!(cpu.tx_pending(&mut regs), initial_pending);
    assert_eq!(cpu.tx_write_buffer(&mut regs, 0), Some(first_off));

    // Once BAR0 writes succeed again, submission publishes cleanly at the exact same slot.
    regs.fail_head_writes = false;
    assert_eq!(
        send_command(&mut cpu, &mut regs, &mut st, &mut staging, 0x25, 8, || {
            false
        }),
        Ok(())
    );
    assert_eq!(regs.inner.values[LogRegs::idx(head)], 1);
    assert_eq!(cpu.tx_pending(&mut regs), 1);
}
