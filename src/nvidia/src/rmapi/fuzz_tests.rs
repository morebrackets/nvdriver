//! Offline robustness harness for the RM control surface (no GPU, no module).
//!
//! Drives `NV_ESC_RM_CONTROL` through the real node (`prepare` + `execute`, the way the OS
//! adapter does) for every exported control method on a client, a device, a subdevice and
//! a BinaryApi object of a modelled GV100, with boundary and random parameter blocks.
//! Checks: no panic, a defined NV_STATUS, deterministic transcript for the same seed.
//! Iterations: `NV_RS_FUZZ_ITERS` (random payloads per case, default 2).
use super::client::UserWrites;
use super::control_table::METHODS;
use super::escape;
use super::gpu::*;
use super::node::{Call, ControlNode, Step, MAX_PARAMS};
use super::server::Caller;
use super::status;
use super::system::Gpu;
use nv_rs_abi::{CardInfo, PciInfo};
extern crate std;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::{boxed::Box, format, string::String, vec, vec::Vec};

type Node = ControlNode<8, 64>;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.next().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

fn iters() -> usize {
    std::env::var("NV_RS_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn v100() -> Gpu {
    Gpu {
        card: CardInfo {
            valid: 0,
            pci_info: PciInfo {
                domain: 0,
                bus: 0xb3,
                slot: 0,
                function: 0,
                vendor_id: 0x10de,
                device_id: 0x1db5,
            },
            gpu_id: 0xb300,
            interrupt_line: 0xd3,
            reg_address: 0xa900_0000,
            reg_size: 0x100_0000,
            fb_address: 0x3870_0000_0000,
            fb_size: 0x4_0000_0000,
            minor_number: 0,
            dev_name: [0; 10],
        },
        extra: 0,
        excluded: false,
        attached: None,
        facts: Some(GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1)),
        opens: 0,
    }
}

fn who() -> Caller {
    Caller {
        owner: 0x1000,
        pid: 0,
        admin: true,
        gpu_access: 1,
        pinned: false,
    }
}

fn alloc(node: &mut Node, parent: u32, class: u32, params: &[u8]) -> u32 {
    let mut request = [0u8; 0x30];
    request[0..4].copy_from_slice(&0xc1d0_0000u32.to_le_bytes());
    request[4..8].copy_from_slice(&parent.to_le_bytes());
    request[12..16].copy_from_slice(&class.to_le_bytes());
    request[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    let call = Call {
        caller: who(),
        escape: escape::RM_ALLOC,
        control_node: true,
    };
    let mut params = params.to_vec();
    if let Step::Copy { len, .. } = node.prepare(&call, &mut request) {
        params.resize(params.len().max(len), 0);
        node.execute(
            &call,
            &mut request,
            &mut params[..len],
            &mut UserWrites::default(),
        );
    }
    assert_eq!(word(&request, 40), 0, "alloc class {class:#x}");
    word(&request, 8)
}

/// A node with a client, a device, a subdevice and a BinaryApi object; returns the handles.
fn setup() -> (Box<Node>, [u32; 4]) {
    let mut node = Box::new(Node::new());
    node.gpus.add(v100()).unwrap();
    node.gpu_open(0).unwrap();
    let client = alloc(&mut node, 0, 0x41, &[]);
    let mut block = [0u8; 56];
    block[4..8].copy_from_slice(&client.to_le_bytes());
    block[48] = 2;
    let device = alloc(&mut node, client, CLASS_DEVICE, &block);
    let sub = alloc(&mut node, device, CLASS_SUBDEVICE, &[0; 4]);
    let bin = alloc(&mut node, sub, CLASS_BINARY_API, &[0; 4]);
    (node, [client, device, sub, bin])
}

/// One RM_CONTROL escape, lazily filling `params` only when `prepare` requests `Step::Copy`.
/// Callers must overwrite every byte of the slice passed to `fill_payload` because `params`
/// may retain bytes from prior calls.
/// Returns `(escape result, status, copied param length in `params`)`.
#[allow(clippy::too_many_arguments)]
fn control_with_buf(
    node: &mut Node,
    client: u32,
    object: u32,
    cmd: u32,
    flags: u32,
    size: u32,
    nonnull: bool,
    params: &mut Vec<u8>,
    fill_payload: impl FnOnce(&mut [u8]),
) -> (i32, u32, usize) {
    let mut top = [0u8; 0x20];
    top[0..4].copy_from_slice(&client.to_le_bytes());
    top[4..8].copy_from_slice(&object.to_le_bytes());
    top[8..12].copy_from_slice(&cmd.to_le_bytes());
    top[12..16].copy_from_slice(&flags.to_le_bytes());
    top[16..24].copy_from_slice(
        &u64::from(nonnull)
            .wrapping_mul(0x7000_0000_1000)
            .to_le_bytes(),
    );
    top[24..28].copy_from_slice(&size.to_le_bytes());
    let call = Call {
        caller: who(),
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let (result, out_len) = match node.prepare(&call, &mut top) {
        Step::Finish(r) => (r, 0),
        Step::Copy { len, .. } => {
            assert!(len <= MAX_PARAMS, "copy plan {len:#x} above the cap");
            params.resize(len, 0);
            fill_payload(&mut params[..len]);
            let mut writes = UserWrites::default();
            let r = node.execute(&call, &mut top, &mut params[..len], &mut writes);
            assert!(writes.count <= writes.writes.len());
            (r, len)
        }
    };
    (result, word(&top, 28), out_len)
}

/// One RM_CONTROL escape. Returns (escape result, status, params after).
#[allow(clippy::too_many_arguments)]
fn control(
    node: &mut Node,
    client: u32,
    object: u32,
    cmd: u32,
    flags: u32,
    size: u32,
    nonnull: bool,
    payload: &[u8],
) -> (i32, u32, Vec<u8>) {
    let mut params = Vec::new();
    let (result, st, out_len) = control_with_buf(
        node,
        client,
        object,
        cmd,
        flags,
        size,
        nonnull,
        &mut params,
        |dst| {
            let n = dst.len().min(payload.len());
            dst[..n].copy_from_slice(&payload[..n]);
            if n < dst.len() {
                dst[n..].fill(0);
            }
        },
    );
    params.truncate(out_len);
    (result, st, params)
}

fn defined(status: u32) -> bool {
    status < 0x80 || (0x1_0000..0x2_0000).contains(&status) || status == status::UNKNOWN_ESCAPE.0
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash = (*hash ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
}

/// Runs every case once; returns (transcript hash, failures).
fn sweep(seed: u64, iterations: usize) -> (u64, Vec<String>) {
    let (mut node, objects) = setup();
    let mut rng = Rng(seed);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut failures = Vec::new();
    let mut params_buf = Vec::new();
    let mut commands: Vec<(u32, u32)> = METHODS.iter().map(|m| (m.id, m.param_size)).collect();
    commands.dedup();
    // Commands outside the table too (unknown, null, deprecated converters).
    commands.extend([
        (0, 0),
        (0x101, 40),
        (0x80_1b01, 16),
        (0x2080_1802, 16),
        (0xdead_beef, 8),
    ]);
    for (cmd, declared) in commands {
        for (index, &object) in objects.iter().enumerate() {
            let declared = declared as usize;
            let mut sizes = vec![declared, 0, declared.saturating_sub(1), declared + 1];
            sizes.push(MAX_PARAMS + 1);
            sizes.dedup();
            for size in sizes {
                // Rounds 0 and 1 are the zero and 0xff payloads, then `iterations` random ones.
                for round in 0..iterations.saturating_add(2) {
                    let nonnull = size != 0 || rng.next().is_multiple_of(8);
                    let flags = if rng.next().is_multiple_of(16) {
                        rng.next() as u32
                    } else {
                        0
                    };
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        control_with_buf(
                            &mut node,
                            objects[0],
                            object,
                            cmd,
                            flags,
                            size as u32,
                            nonnull,
                            &mut params_buf,
                            |buf| match round {
                                0 => buf.fill(0),
                                1 => buf.fill(0xff),
                                _ => rng.fill(buf),
                            },
                        )
                    }));
                    match outcome {
                        Ok((result, st, out_len)) => {
                            if !defined(st) {
                                failures.push(format!(
                                    "{cmd:#x} obj{index} size {size}: status {st:#x}"
                                ));
                            }
                            fnv(&mut hash, &result.to_le_bytes());
                            fnv(&mut hash, &st.to_le_bytes());
                            fnv(&mut hash, &params_buf[..out_len]);
                        }
                        Err(_) => failures.push(format!(
                            "{cmd:#x} obj{index} size {size} round {round} flags {flags:#x}: PANIC"
                        )),
                    }
                }
            }
        }
    }
    (hash, failures)
}

/// A panic is caught and reported as a failure; the process-wide panic hook is left alone, so
/// tests running in parallel keep their messages.
#[test]
fn fuzz_control_never_panics_and_is_deterministic() {
    let first = sweep(0x9e37_79b9_7f4a_7c15, iters());
    let second = sweep(0x9e37_79b9_7f4a_7c15, iters());
    assert!(
        first.1.is_empty(),
        "{} failures:\n{}",
        first.1.len(),
        first.1.join("\n")
    );
    assert_eq!(first.0, second.0, "same seed, different transcript");
}

#[test]
fn fuzz_wrong_buffer_length_is_rejected() {
    // The adapter always copies what `prepare` asked for, so a block whose length differs from
    // the declared size is an internal case with no stock counterpart. It must be refused with a
    // defined status other than OK, never answered and never an out-of-range slice.
    let (mut node, objects) = setup();
    let call = Call {
        caller: who(),
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let mut rng = Rng(7);
    for m in METHODS
        .iter()
        .filter(|m| m.param_size > 0 && (m.param_size as usize) < 4096)
    {
        for len in [
            0usize,
            1,
            m.param_size as usize - 1,
            m.param_size as usize + 1,
        ] {
            if len == m.param_size as usize {
                continue; // a 1-byte method: length 1 is the right one
            }
            let mut top = [0u8; 0x20];
            top[0..4].copy_from_slice(&objects[0].to_le_bytes());
            top[4..8].copy_from_slice(&objects[2].to_le_bytes());
            top[8..12].copy_from_slice(&m.id.to_le_bytes());
            top[16..24].copy_from_slice(&0x7000_0000_1000u64.to_le_bytes());
            top[24..28].copy_from_slice(&m.param_size.to_le_bytes());
            let mut params = vec![0u8; len];
            rng.fill(&mut params);
            let r = catch_unwind(AssertUnwindSafe(|| {
                node.execute(&call, &mut top, &mut params, &mut UserWrites::default())
            }));
            assert!(r.is_ok(), "{:#x} len {len} panicked", m.id);
            // Which status is not pinned: GPU_GET_PIDS (0x2080018d) checks the block itself
            // first (`pid_info::pid_query`, INVALID_PARAM_STRUCT), the others answer
            // INVALID_ARGUMENT.
            let st = word(&top, 28);
            assert!(st != 0 && defined(st), "{:#x} len {len}: {st:#x}", m.id);
        }
    }
}

#[test]
fn fuzz_repeated_calls_are_stable() {
    let (mut node, objects) = setup();
    let mut rng = Rng(99);
    for m in METHODS
        .iter()
        .filter(|m| (m.param_size as usize) < 512)
        .take(400)
    {
        let mut payload = vec![0u8; m.param_size as usize];
        rng.fill(&mut payload);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(control(
                &mut node,
                objects[0],
                objects[2],
                m.id,
                0,
                m.param_size,
                m.param_size != 0,
                &payload,
            ));
        }
        let statuses = [seen[0].1, seen[1].1, seen[2].1];
        assert!(
            ok_after_refusal(&statuses).is_none(),
            "{:#x}: status regained OK after refusal: {statuses:#x?}",
            m.id
        );
    }
}

/// Index of the first call that answered OK after an earlier call of the same case was
/// refused. A refusal is final: state-changing commands may legitimately move from OK to a
/// refusal on a repeat, but never back.
fn ok_after_refusal(statuses: &[u32]) -> Option<usize> {
    let refused = statuses.iter().position(|&s| s != 0)?;
    statuses[refused..]
        .iter()
        .position(|&s| s == 0)
        .map(|i| refused + i)
}

#[test]
fn ok_after_refusal_checks_every_repeat() {
    let refused = status::INVALID_ARGUMENT.0;
    assert_eq!(ok_after_refusal(&[refused, 0, 0]), Some(1));
    assert_eq!(ok_after_refusal(&[refused, 0, refused]), Some(1));
    assert_eq!(ok_after_refusal(&[0, refused, refused]), None);
    assert_eq!(ok_after_refusal(&[0, 0, 0]), None);
    assert_eq!(ok_after_refusal(&[0, refused, 0]), Some(2));
}

#[test]
fn fuzz_oversized_plan_is_capped() {
    let (mut node, objects) = setup();
    for size in [
        MAX_PARAMS as u32,
        MAX_PARAMS as u32 + 1,
        u32::MAX,
        0x8000_0000,
    ] {
        let (_, st, params) = control(
            &mut node,
            objects[0],
            objects[2],
            0xdead_beef,
            0,
            size,
            true,
            &[],
        );
        assert!(defined(st));
        assert!(params.len() <= MAX_PARAMS);
    }
}

mod codec {
    use super::{iters, Rng};
    use crate::gpu::gsp_rpc::*;
    use crate::mmu::*;
    extern crate std;
    use std::{vec, vec::Vec};

    const ARCHS: [Architecture; 8] = [
        Architecture::Maxwell,
        Architecture::Pascal,
        Architecture::Volta,
        Architecture::Turing,
        Architecture::Ampere,
        Architecture::Hopper,
        Architecture::Blackwell,
        Architecture::BlackwellIntegrated,
    ];

    fn rounds() -> usize {
        500 * iters()
    }

    fn random_pte(rng: &mut Rng, page: u64) -> Pte {
        let aperture = match rng.next() % 5 {
            0 => Aperture::Video,
            1 => Aperture::SystemCoherent,
            2 => Aperture::SystemNonCoherent,
            3 => Aperture::Peer((rng.next() % 8) as u8),
            _ => Aperture::Peer((rng.next() % 256) as u8),
        };
        let width = 20 + rng.next() % 40;
        Pte {
            address: (rng.next() & ((1u64 << width) - 1)) & !(page - 1),
            aperture,
            protection: match rng.next() % 3 {
                0 => Protection::ReadOnly,
                1 => Protection::ReadWrite,
                _ => Protection::ReadWriteAtomic,
            },
            cached: rng.next() & 1 == 0,
            access_counters_disabled: rng.next() & 1 == 0,
        }
    }

    #[test]
    fn fuzz_pte_encode_decode_round_trip() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        for arch in ARCHS {
            for &page in arch.capability().page_sizes {
                for _ in 0..rounds() {
                    let pte = random_pte(&mut rng, page);
                    if let Ok(bits) = encode_pte(arch, pte, page) {
                        // Peer ids and flags the format cannot carry are rejected at encode
                        // time, so what encodes must decode to the same entry.
                        let back = decode_pte(arch, bits, page).expect("encoded entry decodes");
                        // Maxwell has one writable encoding: ReadWrite decodes as atomic.
                        if arch != Architecture::Maxwell {
                            assert_eq!(back, pte, "{arch:?} {page:#x}");
                        }
                        assert_eq!(
                            encode_pte(arch, back, page),
                            Ok(bits),
                            "{arch:?} {page:#x} {pte:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn fuzz_pte_decode_random_bits_is_canonical() {
        let mut rng = Rng(42);
        for arch in ARCHS {
            for &page in arch.capability().page_sizes {
                for _ in 0..rounds() {
                    let bits = rng.next() | 1;
                    if let Ok(pte) = decode_pte(arch, bits, page) {
                        assert_eq!(encode_pte(arch, pte, page), Ok(bits));
                    }
                    let _ = decode_pte(arch, rng.next(), page);
                }
            }
        }
    }

    #[test]
    fn fuzz_pde_and_leaf_plan_never_panic() {
        let mut rng = Rng(5);
        for _ in 0..rounds() {
            let _ = encode_volta_pde(
                rng.next(),
                Aperture::Video,
                (rng.next() % 8) as u8,
                rng.next() & 1 == 0,
            );
            let _ = encode_volta_pde(
                rng.next(),
                Aperture::SystemCoherent,
                (rng.next() % 8) as u8,
                true,
            );
            let arch = ARCHS[(rng.next() % 8) as usize];
            let pages = arch.capability().page_sizes;
            let page = if rng.next().is_multiple_of(8) {
                rng.next()
            } else {
                pages[(rng.next() as usize) % pages.len()]
            };
            if page == 0 {
                continue;
            }
            let entries: Vec<u64> = (0..(rng.next() % 8)).map(|_| rng.next()).collect();
            let mut journal = vec![
                PageWrite {
                    va: 0,
                    old: 0,
                    new: 0
                };
                (rng.next() % 10) as usize
            ];
            let mapping = (rng.next() & 1 == 0).then(|| random_pte(&mut rng, 4096));
            let _ = plan_leaf_update(
                arch,
                &entries,
                rng.next(),
                (rng.next() % 12) as usize,
                page,
                mapping,
                &mut journal,
            );
        }
    }

    #[test]
    fn fuzz_gsp_message_round_trip_and_corruption() {
        let mut rng = Rng(77);
        for _ in 0..rounds() / 4 {
            let n = (rng.next() % 300) as usize;
            let mut payload = vec![0u8; n];
            rng.fill(&mut payload);
            let seq = rng.next() as u32;
            let rpc = RpcHeader::request(rng.next() as u32, n as u32, seq, 0);
            let mut frame =
                vec![
                    0u8;
                    MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + n + (rng.next() % 16) as usize
                ];
            let (total, count) = pack_message(&mut frame, seq, &rpc, &payload).unwrap();
            assert_eq!(total, MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES + n);
            assert_eq!(count as usize, total.div_ceil(MSG_PAGE_BYTES));
            let (s, hdr, body) = unpack_message(&frame[..total]).unwrap();
            assert_eq!((s, hdr, body), (seq, rpc, &payload[..]));
            // One flipped bit anywhere in the checked range breaks the fold or a field.
            let at = (rng.next() as usize) % total;
            frame[at] ^= 1 << (rng.next() % 8);
            assert!(unpack_message(&frame[..total]).is_err(), "flip at {at}");
            // Random frames and truncations never panic.
            let mut junk = vec![0u8; (rng.next() % 200) as usize];
            rng.fill(&mut junk);
            let _ = unpack_message(&junk);
            let _ = unpack_message(&frame[..at]);
            let _ = RpcHeader::decode(&junk);
        }
    }

    #[test]
    fn fuzz_rm_headers_round_trip() {
        let mut rng = Rng(11);
        for _ in 0..rounds() / 4 {
            let n = (rng.next() % 200) as usize;
            let mut params = vec![0u8; n];
            rng.fill(&mut params);
            let mut out = vec![0xaa; RM_CONTROL_HEADER_BYTES + n + 3];
            let ctl = RmControlHeader {
                client: rng.next() as u32,
                object: rng.next() as u32,
                cmd: rng.next() as u32,
                status: rng.next() as u32,
                params_size: n as u32,
            };
            let total = ctl.encode(&params, &mut out).unwrap();
            assert_eq!(
                RmControlHeader::decode(&out[..total]),
                Ok((ctl, &params[..]))
            );
            assert!(
                RmControlHeader::decode(&out[..total - n.max(1).min(total)]).is_err() || n == 0
            );
            let mut out = vec![0xaa; RM_ALLOC_HEADER_BYTES + n];
            let alloc = RmAllocHeader {
                client: rng.next() as u32,
                parent: rng.next() as u32,
                object: rng.next() as u32,
                class: rng.next() as u32,
                status: rng.next() as u32,
                params_size: n as u32,
            };
            let total = alloc.encode(&params, &mut out).unwrap();
            assert_eq!(
                RmAllocHeader::decode(&out[..total]),
                Ok((alloc, &params[..]))
            );
            let mut junk = vec![0u8; (rng.next() % 100) as usize];
            rng.fill(&mut junk);
            let _ = RmControlHeader::decode(&junk);
            let _ = RmAllocHeader::decode(&junk);
        }
    }

    #[test]
    fn fuzz_firmware_and_nvml_decoders_never_panic() {
        use crate::gpu::{crashcat, ga10x_gsp, gsp_gmc, nvkv};
        let mut rng = Rng(2024);
        let mut static_info = std::boxed::Box::new(gsp_gmc::StaticInfo::ZERO);
        for _ in 0..rounds() {
            let mut junk = vec![0u8; (rng.next() % 600) as usize];
            rng.fill(&mut junk);
            let _ = crashcat::decode_crashcat_packet(&junk);
            let words = (junk.len() / 8) as u64;
            let _ = nvkv::decode(&junk, words, |_| true);
            let _ = gsp_gmc::decode_static_info(&junk, words, &mut static_info);
            let mut info = vec![0u8; ga10x_gsp::static_info::BYTES];
            rng.fill(&mut info);
            let _ = ga10x_gsp::parse_static_info(&info);
            let _ = ga10x_gsp::parse_static_info(&junk);
        }
    }
}
