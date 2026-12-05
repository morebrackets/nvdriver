//! Replays the record of the original's escape path on a GPU object built by its own probe
//! and attach routines (`tools/check_rmapi_binary.py`, `target/rmapi/original-rmapi-gpu.txt`)
//! against the node. Every status, reply byte, parameter byte, destruction order, peeked
//! word, class descriptor and class database record of the record must be reproduced;
//! nothing is masked. Not compared: the diagnostics column (assertion and log numbers of
//! the original). Since slice 3 the original's control cache runs in its normal mode and
//! the node's cache (`rmapi::cache`) has to give the same replies, hits included; the
//! record's `flush` and `cache` steps are the original's own invalidation and mode word.
//!
//! The original's own internal client holds handle 0xc1d00000 in the record; here that
//! handle is consumed and released before each case, so the generator is at the same index.
use super::client::UserWrites;
use super::escape::{self, Route, Target};
use super::gpu::*;
use super::node::{register_fd, Call, ControlNode, FileRole, Step};
use super::providers::class_db::{self, DisplayFuse};
use super::providers::kernel_ce::{self, CeMapping};
use super::providers::kernel_rc::Watchdog;
use super::server::Caller;
use super::status;
use super::system::Gpu;
use nv_rs_abi::{CardInfo, PciInfo};
extern crate std;
use std::{boxed::Box, string::String, vec::Vec};

type Node = ControlNode<8, 64>;

fn hex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[2 * index..2 * index + 2], 16).unwrap())
        .collect()
}
fn number(text: &str) -> u64 {
    u64::from_str_radix(text, 16).unwrap()
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn caller(file: u64, admin: bool, gpu_access: u32) -> Caller {
    Caller {
        owner: 0x1000 + file,
        pid: 0,
        admin,
        gpu_access,
        pinned: false,
    }
}

/// One escape through the node, as the OS adapter drives it.
fn escape_call(
    node: &mut Node,
    call: &Call,
    request: &[u8],
    params: &mut Vec<u8>,
) -> (i32, Vec<u8>) {
    let mut top = request.to_vec();
    let mut writes = UserWrites::default();
    let result = match node.prepare(call, &mut top) {
        Step::Finish(result) => result,
        Step::Copy { len, .. } => {
            // The oracle's user buffer is followed by zeroed slack.
            params.resize(params.len().max(len), 0);
            node.execute(call, &mut top, &mut params[..len], &mut writes)
        }
    };
    (result, top)
}

fn v100(minor: u32) -> Gpu {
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
            minor_number: minor,
            dev_name: [0; 10],
        },
        extra: 0,
        excluded: false,
        attached: None,
        facts: Some(GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1)),
        opens: 0,
    }
}

fn root(node: &mut Node, who: &Caller) -> u32 {
    let call = Call {
        caller: *who,
        escape: escape::RM_ALLOC,
        control_node: true,
    };
    let (result, top) = escape_call(node, &call, &[0u8; 0x30], &mut Vec::new());
    assert_eq!((result, word(&top, 40)), (0, 0));
    word(&top, 8)
}

fn alloc(node: &mut Node, who: &Caller, parent: u32, class: u32, params: &[u8]) -> (u32, u32) {
    let client: u32 = 0xc1d0_0000;
    let mut request = [0u8; 0x30];
    request[0..4].copy_from_slice(&client.to_le_bytes());
    request[4..8].copy_from_slice(&parent.to_le_bytes());
    request[12..16].copy_from_slice(&class.to_le_bytes());
    request[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    let call = Call {
        caller: *who,
        escape: escape::RM_ALLOC,
        control_node: true,
    };
    let (result, top) = escape_call(node, &call, &request, &mut params.to_vec());
    assert_eq!(result, 0);
    (word(&top, 40), word(&top, 8))
}

fn device_block(client: u32) -> [u8; 56] {
    let mut block = [0u8; 56];
    block[4..8].copy_from_slice(&client.to_le_bytes());
    block[48] = 2;
    block
}

#[test]
fn device_node_open_attaches_and_last_close_frees_devices() {
    let mut node = Box::new(Node::new());
    node.gpus.add(v100(0)).unwrap();
    let who = caller(0, false, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    // Bound but no device node open: not attached, so no device.
    assert_eq!(
        alloc(&mut node, &who, client, CLASS_DEVICE, &block).0,
        status::INVALID_STATE.0
    );
    assert_eq!(node.gpu_open(1), Err(super::system::ENOENT));
    node.gpu_open(0).unwrap();
    node.gpu_open(0).unwrap();
    // A process without the node open is refused.
    let stranger = caller(0, true, 0);
    assert_eq!(
        alloc(&mut node, &stranger, client, CLASS_DEVICE, &block).0,
        status::INSUFFICIENT_PERMISSIONS.0
    );
    let (result, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(result, 0);
    let (result, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(result, 0);
    assert_eq!(
        alloc(&mut node, &who, subdevice, CLASS_BINARY_API, &[0; 4]).0,
        0
    );
    // A class without a constructor is still unavailable.
    assert_eq!(
        alloc(&mut node, &who, subdevice, 0xa081, &[]).0,
        status::NOT_SUPPORTED.0
    );
    assert_eq!((node.classes.len(), node.server.resource_count()), (3, 3));
    assert_eq!(node.gpu_release(0), 0);
    assert_eq!(node.classes.len(), 3);
    // Last close: the GPU is detached and its devices go, whoever owns them.
    assert_eq!(node.gpu_release(0), 1);
    assert_eq!((node.classes.len(), node.server.resource_count()), (0, 0));
    assert!(node.gpus.attached_device(0).is_none());
    assert_eq!(node.close(who.owner), 1);
}

#[test]
fn every_unavailable_command_is_exported_and_has_no_body() {
    for (command, handler, _) in UNAVAILABLE {
        let method = super::server::control_info(command).expect("exported by its class");
        assert_eq!(method.handler, handler, "{command:#x}");
        assert!(!IMPLEMENTED.contains(&command));
        assert!(!super::client::IMPLEMENTED.contains(&command));
    }
    for command in IMPLEMENTED {
        assert!(
            super::server::control_info(command).is_some(),
            "{command:#x}"
        );
    }
}

#[test]
fn register_fd_rules() {
    let fresh = FileRole::default();
    let registered = FileRole {
        registered: true,
        referenced: false,
    };
    assert_eq!(register_fd(&fresh, Some(&fresh), false), status::OK);
    assert_eq!(
        register_fd(&registered, Some(&fresh), false),
        status::INVALID_STATE
    );
    assert_eq!(register_fd(&fresh, None, false), status::INVALID_ARGUMENT);
    assert_eq!(
        register_fd(&fresh, Some(&fresh), true),
        status::INVALID_ARGUMENT
    );
    assert_eq!(
        register_fd(&fresh, Some(&registered), false),
        status::INVALID_ARGUMENT
    );
    let referenced = FileRole {
        registered: false,
        referenced: true,
    };
    assert_eq!(
        register_fd(&referenced, Some(&fresh), false),
        status::IN_USE
    );
}

/// The value the model holds for a word the record peeks.
fn peek(node: &mut Node, target: &str, offset: u64) -> u64 {
    if let Some(index) = target.strip_prefix("oce") {
        // OBJCE+0x488: the stubbed byte of logical copy engine `index`.
        assert_eq!(offset, 0x488);
        let index: u32 = index.parse().unwrap();
        return match node.gpus.facts_mut(0xb300).unwrap().ce {
            CeState::Loaded(mapping) => u64::from(mapping.stubbed() >> index & 1),
            CeState::NotLoaded => 0,
            CeState::Unknown => panic!("copy-engine state unknown"),
        };
    }
    let chipset = node.gpus.props.chipset;
    let props = node.gpus.facts_mut(0xb300).unwrap().props;
    let Watchdog {
        enable_requests,
        disable_requests,
        soft_disable_requests,
        flags,
    } = props.watchdog;
    match (target, offset) {
        ("gpu", 0x1e34) => u64::from(props.compute_reservation),
        ("gpu", 0x93f) => u64::from(props.byte_93f),
        ("cl", 0x6a) => u64::from(chipset.io_coherent),
        ("cl", 0xaa) => u64::from(chipset.bridge_vendor),
        ("cl", 0xa8) => u64::from(chipset.bridge_device),
        ("krc", 0x220) => u64::from(enable_requests as u32),
        ("krc", 0x224) => u64::from(disable_requests as u32),
        ("krc", 0x228) => u64::from(soft_disable_requests as u32),
        ("krc", 0x148) => u64::from(flags),
        other => panic!("no model for peek {other:?}"),
    }
}

fn pairs(fields: &[&str]) -> Vec<(u32, u32)> {
    fields
        .iter()
        .map(|field| {
            let (class, engine) = field.split_once(':').unwrap();
            (number(class) as u32, number(engine) as u32)
        })
        .collect()
}

fn poke(node: &mut Node, target: &str, offset: u64, value: u64) {
    if target == "cl" {
        let chipset = &mut node.gpus.props.chipset;
        match offset {
            0x6a => chipset.io_coherent = value != 0,
            0xaa => chipset.bridge_vendor = value as u16,
            0xa8 => chipset.bridge_device = value as u16,
            other => panic!("no model for chipset offset {other:#x}"),
        }
        return;
    }
    if target == "bif" {
        let atomics = &mut node.gpus.facts_mut(0xb300).unwrap().props.atomics;
        let index = ((offset - 0xbf0) / 8) as usize;
        match (offset - 0xbf0) % 8 {
            0 => atomics.records[index].0 = value as u8,
            4 => atomics.records[index].1 = value as u32,
            other => panic!("no model for OBJBIF record byte {other}"),
        }
        return;
    }
    if target == "krc" {
        let watchdog = &mut node.gpus.facts_mut(0xb300).unwrap().props.watchdog;
        match offset {
            0x220 => watchdog.enable_requests = value as i32,
            0x224 => watchdog.disable_requests = value as i32,
            0x228 => watchdog.soft_disable_requests = value as i32,
            0x148 => watchdog.flags = value as u32,
            other => panic!("no model for KernelRc offset {other:#x}"),
        }
        return;
    }
    if target == "sys" {
        let props = &mut node.gpus.props;
        let flag = value != 0;
        match offset {
            0x67 => props.memop = flag,
            0x6c => props.fabric[0] = flag,
            0x6d => props.fabric[1] = flag,
            0x6e => props.fabric[2] = flag,
            0xa4 => props.cc[0] = flag,
            0xa5 => props.cc[1] = flag,
            0xa7 => props.cc[2] = flag,
            0xa8 => props.cc[3] = flag,
            other => panic!("no model for system offset {other:#x}"),
        }
        return;
    }
    let props = &mut node.gpus.facts_mut(0xb300).unwrap().props;
    let flag = value != 0;
    match offset {
        0xe00 => props.is_virtual = flag,
        0x4de6 => props.passthru = flag,
        0x4de3 => props.simulation[0] = flag,
        0x4de4 => props.simulation[1] = flag,
        0x4de5 => props.simulation[2] = flag,
        0x90e => props.simulation[3] = flag,
        0x4de2 => props.simulation[4] = flag,
        0xd38 => props.subrevision = value as u8,
        0x541f => props.byte_541f = value as u8,
        0x1e2c => props.compute_mode_rules = value as u32,
        0x1e34 => props.compute_reservation = value as u32,
        0x93f => props.byte_93f = flag,
        offset if (0x6d66..0x6d66 + BYTE_TABLE_ENTRIES as u64).contains(&offset) => {
            props.byte_table[(offset - 0x6d66) as usize] = value as u8
        }
        other => panic!("no model for GPU offset {other:#x}"),
    }
}

#[test]
#[ignore = "needs NV_RS_RMAPI_GPU_ORACLE (target/rmapi/original-rmapi-gpu.txt)"]
fn original_gpu_object_record() {
    let path = std::env::var("NV_RS_RMAPI_GPU_ORACLE").expect("NV_RS_RMAPI_GPU_ORACLE");
    let text = std::fs::read_to_string(path).unwrap();
    let mut node = Box::new(Node::new());
    let (mut admin, mut access) = (false, 1u32);
    let mut roles = [FileRole::default(); 6];
    let (mut allocs, mut frees, mut controls, mut registers, mut peeks) = (0, 0, 0, 0, 0);
    let (mut cached, mut tables, mut stages) = (0, 0, 0);
    let mut purge_expected = 0;
    let mut case = String::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let context = std::format!("case {case}: {line}");
        if fields[0] == "case" {
            case = fields[1].into();
            *node = Node::new();
            (admin, access) = (false, 1);
            roles = [FileRole::default(); 6];
            // The RM's internal client: consume its handle index.
            let kernel = caller(0xffff, true, 0);
            let handle = root(&mut node, &kernel);
            assert_eq!(handle, 0xc1d0_0000);
            assert_eq!(node.close(kernel.owner), 1);
            continue;
        }
        match fields[0] {
            // What the original's sweep read and wrote besides the display fuse, and the
            // engines it removed: the sizes of the class database below depend on them.
            "#" | "attach-reads" | "attach-writes" | "sweep-registers" | "sweep-writes" => {}
            // An original stage body ran (diagnostics column not compared) and wrote
            // registers the fixture did not apply; neither is state of the model.
            "stage" => stages += 1,
            "stage-writes" => {}
            "stage-reads" => {
                // What the body read from the GPU: the model takes its inputs from the
                // same registers. Only the copy-engine load reads any that a control here
                // depends on (`kernel_ce::REGISTERS`).
                if fields[1] == "kce-load" {
                    let mut words = [0u32; kernel_ce::REGISTERS.len()];
                    for (word, register) in words.iter_mut().zip(kernel_ce::REGISTERS) {
                        let prefix = std::format!("{register:x}=");
                        let field = fields[2..]
                            .iter()
                            .find(|field| field.starts_with(&prefix))
                            .unwrap_or_else(|| panic!("{context}: no read of {register:#x}"));
                        *word = number(&field[prefix.len()..]) as u32;
                    }
                    let mapping = CeMapping::from_registers(&words).expect("register words");
                    node.gpus.facts_mut(0xb300).unwrap().ce = CeState::Loaded(mapping);
                }
            }
            "engine-table" => {
                let table: Vec<(u32, u32, bool, u32)> = fields[1..]
                    .iter()
                    .map(|field| {
                        let parts: Vec<u32> =
                            field.split(':').map(|part| number(part) as u32).collect();
                        (parts[0], parts[1], parts[2] != 0, parts[3])
                    })
                    .collect();
                assert_eq!(table, kernel_ce::ENGINE_TABLE, "{context}");
                tables += 1;
            }
            "sweep-removed" => {
                // Only KernelDisplay owns class records; the model removes exactly it.
                let removed: Vec<u32> =
                    fields[1..].iter().map(|text| number(text) as u32).collect();
                let facts = node.gpus.facts_mut(0xb300).unwrap();
                let fuse = facts.display_fuse.expect("fuse registers of the case");
                assert_eq!(
                    removed.contains(&class_db::ENGINE_KERNEL_DISPLAY),
                    !fuse.display_present(),
                    "{context}"
                );
            }
            "sweep" => {
                assert_eq!(fields[1], "0", "{context}");
                node.gpus.facts_mut(0xb300).unwrap().swept = true;
                // The pass allocates the GPU's internal client: one client handle index
                // (its handle has another prefix and is not visible to user clients).
                let kernel = caller(0xfffe, true, 0);
                let handle = root(&mut node, &kernel);
                assert_eq!(
                    handle & 0xfffff,
                    number(fields[2]) as u32 & 0xfffff,
                    "{context}"
                );
            }
            "descriptors" => {
                assert_eq!(
                    pairs(&fields[1..]),
                    super::providers::class_db_gv100::DESCRIPTORS,
                    "{context}"
                );
                tables += 1;
            }
            "classdb" => {
                let stage = node.gpus.facts_mut(0xb300).unwrap().class_stage().unwrap();
                let model: Vec<(u32, u32)> = class_db::records(stage).collect();
                assert_eq!(pairs(&fields[1..]), model, "{context}");
                tables += 1;
            }
            "flush" => {
                node.cache.flush(0);
                node.cache.flush(super::cache::SYSTEM_INSTANCE);
            }
            "cache" => node.cache.mode = number(fields[1]) as u32,
            "gpu" => {
                let mut gpu = v100(0);
                gpu.facts = None;
                let pci = &mut gpu.card.pci_info;
                pci.domain = number(fields[1]) as u32;
                (pci.bus, pci.slot, pci.function) = (
                    number(fields[2]) as u8,
                    number(fields[3]) as u8,
                    number(fields[4]) as u8,
                );
                (pci.vendor_id, pci.device_id) =
                    (number(fields[5]) as u16, number(fields[6]) as u16);
                gpu.card.gpu_id = pci.domain << 16 | u32::from(pci.bus) << 8 | u32::from(pci.slot);
                assert_eq!(gpu.card.gpu_id, 0xb300, "{context}");
                node.gpus.add(gpu).unwrap();
            }
            "registers" => {
                let value = |offset: &str| {
                    let prefix = std::format!("{offset}=");
                    let field = fields[1..]
                        .iter()
                        .find(|field| field.starts_with(&prefix))
                        .unwrap();
                    number(&field[prefix.len()..]) as u32
                };
                // What the kernel side knows at probe time: PMC_BOOT_0 and the PCI ids,
                // which the original reads back through the BAR0 mirror of the config space.
                let facts = GpuFacts::new(
                    value("0"),
                    value("88000"),
                    value("8802c"),
                    value("88008") as u8,
                );
                assert!(facts.is_gv100(), "{context}");
                let mut facts = facts;
                // The two registers the attach-time fuse query of the display engines read.
                facts.display_fuse = Some(DisplayFuse {
                    jtag: value("1373a0"),
                    fuse: value("21c04"),
                });
                node.gpus.set_facts(0xb300, facts).unwrap();
            }
            "initialized" => {
                if fields[1] == "1" {
                    node.gpus.open(0).unwrap();
                } else {
                    // The property alone is cleared: existing objects stay.
                    node.gpus.release(0);
                }
            }
            "accessible" => access = number(fields[1]) as u32,
            "admin" => admin = fields[1] == "1",
            "poke" => poke(&mut node, fields[1], number(fields[2]), number(fields[4])),
            "peek" => {
                let model = peek(&mut node, fields[1], number(fields[2]));
                assert_eq!(model, number(fields[5]), "{context}");
                peeks += 1;
            }
            "purged" => assert_eq!(number(fields[1]), purge_expected, "{context}"),
            "freed" => {
                let expected: Vec<u32> = if fields[1] == "-" {
                    Vec::new()
                } else {
                    fields[1]
                        .split(',')
                        .map(|text| number(text) as u32)
                        .collect()
                };
                assert_eq!(node.classes.destroyed, expected, "{context}");
            }
            "R" => {
                let (file, descriptor, size) = (
                    number(fields[2]) as usize,
                    number(fields[3]) as usize,
                    number(fields[4]) as usize,
                );
                let returned = number(fields[6]) as u32;
                let result = match escape::route(escape::REGISTER_FD, size, fields[1] == "ctl", 0) {
                    Route::Fail(status) => status,
                    Route::Accept { target, .. } => {
                        assert_eq!(target, Target::RegisterFd);
                        // Descriptors 10..12 are the control files 0..2; 20..22 are device
                        // files and anything else is no file of the driver.
                        let named = (10..13).contains(&descriptor).then(|| descriptor - 10);
                        let result = register_fd(
                            &roles[file],
                            named.map(|index| &roles[index]),
                            named == Some(file),
                        );
                        if result == status::OK {
                            roles[file].registered = true;
                        }
                        result
                    }
                };
                assert_eq!(result.0, returned, "{context}");
                registers += 1;
            }
            "A" | "L" | "F" | "C" => {
                let who = caller(number(fields[2]), admin, access);
                let request = hex(fields[3]);
                let mut params = hex(fields[4]);
                let (returned, reply_expected, params_expected) =
                    (number(fields[6]) as u32, hex(fields[7]), hex(fields[8]));
                let call = Call {
                    caller: who,
                    escape: match fields[0] {
                        "F" => escape::RM_FREE,
                        "C" => escape::RM_CONTROL,
                        _ => escape::RM_ALLOC,
                    },
                    control_node: fields[1] == "ctl",
                };
                node.classes.destroyed.clear();
                let clients_before = node.server.client_count();
                let stored = node.cache.len();
                let (result, reply) = escape_call(&mut node, &call, &request, &mut params);
                cached += usize::from(fields[0] == "C" && node.cache.len() > stored);
                assert_eq!(result, if returned == 0 { 0 } else { -22 }, "{context}");
                assert_eq!(reply, reply_expected, "{context}");
                assert_eq!(
                    &params[..params_expected.len()],
                    &params_expected[..],
                    "{context}"
                );
                match fields[0] {
                    "F" => {
                        frees += 1;
                        purge_expected = (clients_before - node.server.client_count()) as u64;
                    }
                    "C" => controls += 1,
                    _ => allocs += 1,
                }
            }
            other => panic!("unknown record {other}"),
        }
    }
    assert!(allocs >= 430 && frees >= 250 && controls >= 300 && registers >= 10);
    assert!(peeks >= 210 && cached >= 30 && tables >= 17 && stages >= 32);
    std::println!(
        "rmapi GPU oracle: {allocs} allocations, {frees} frees, {controls} controls, \
         {registers} fd registrations, {peeks} peeked words, {tables} class and engine tables \
         compared, {stages} original stage bodies in front; {cached} replies entered the \
         control cache; nothing skipped"
    );
}

#[test]
fn rm_control_watchdog_perf_util_and_gpu_cache_info() {
    let mut node = Box::new(Node::new());
    node.gpus.add(v100(0)).unwrap();
    node.gpu_open(0).unwrap();
    let who = caller(0, false, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    let (res, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(res, 0);
    let (res, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(res, 0);

    let ctrl = |node: &mut Node, cmd: u32, params: &mut Vec<u8>| -> u32 {
        let mut req = [0u8; 0x20];
        req[0..4].copy_from_slice(&client.to_le_bytes());
        req[4..8].copy_from_slice(&subdevice.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        let ptr: u64 = if params.is_empty() { 0 } else { 0x1000 };
        req[16..24].copy_from_slice(&ptr.to_le_bytes());
        req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let (rc, top) = escape_call(node, &call, &req, params);
        assert_eq!(rc, 0);
        word(&top, 28)
    };

    // 1. CMD_RC_GET_WATCHDOG_INFO (0x20802209): default flags=0 -> out=0.
    let mut wd = std::vec![0xffu8; 4];
    assert_eq!(ctrl(&mut node, CMD_RC_GET_WATCHDOG_INFO, &mut wd), 0);
    assert_eq!(word(&wd, 0), 0);

    // 2. CMD_FB_GET_GPU_CACHE_INFO (0x20801315): L2 enabled (1), bypass disabled (0).
    let mut cache = std::vec![0xffu8; 16];
    assert_eq!(ctrl(&mut node, CMD_FB_GET_GPU_CACHE_INFO, &mut cache), 0);
    assert_eq!(word(&cache, 0), 0);
    assert_eq!(word(&cache, 4), 1);
    assert_eq!(word(&cache, 8), 0);
    assert_eq!(word(&cache, 12), 0);

    // 3. CMD_PERF_GET_UTILIZATION (0x20802069): domain 1 (GPU) & 2 (FB) OK, domain 99 NOT_SUPPORTED.
    let mut util = std::vec![0u8; 8];
    util[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_UTILIZATION, &mut util), 0);
    assert_eq!(word(&util, 4), 0);

    util[0..4].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_UTILIZATION, &mut util), 0);
    assert_eq!(word(&util, 4), 0);

    util[0..4].copy_from_slice(&99u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_UTILIZATION, &mut util),
        status::NOT_SUPPORTED.0
    );

    // 4. CMD_ECC_GET_CLIENT_EXPOSED_COUNTERS_INFO (0x20803404, _nv057612rm): 2 bytes.
    let mut ecc = std::vec![0xffu8; 2];
    assert_eq!(
        ctrl(
            &mut node,
            CMD_ECC_GET_CLIENT_EXPOSED_COUNTERS_INFO,
            &mut ecc
        ),
        0
    );
    assert_eq!(ecc, [1, 0]);

    // 5. CMD_GPU_GET_ID (0x20800142, _nv057815rm): 4-byte GPU ID.
    let mut gpu_id = std::vec![0xffu8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_ID, &mut gpu_id), 0);
    assert_eq!(word(&gpu_id, 0), v100(0).card.gpu_id);

    // 6. CMD_GPU_GET_SUBDEVICE_MASK (0x20800118, _nv057841rm): single subdevice -> 1.
    let mut mask = std::vec![0u8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_SUBDEVICE_MASK, &mut mask), 0);
    assert_eq!(word(&mask, 0), 1);

    // 7. CMD_GPU_GET_COMPUTE_MODE_RESERVATION_STATE (0x20800128, _nv057880rm): idle -> 1.
    let mut cmode = std::vec![0u8; 4];
    assert_eq!(
        ctrl(
            &mut node,
            CMD_GPU_GET_COMPUTE_MODE_RESERVATION_STATE,
            &mut cmode
        ),
        0
    );
    assert_eq!(word(&cmode, 0), 1);

    // 8. CMD_RC_GET_WATCHDOG_TIMEOUT (0x20802205, _nv058613rm): RC recovery enabled (1).
    let mut rc_to = std::vec![0u8; 4];
    assert_eq!(ctrl(&mut node, CMD_RC_GET_WATCHDOG_TIMEOUT, &mut rc_to), 0);
    assert_eq!(word(&rc_to, 0), 1);

    // 9. CMD_RC_DISABLE_WATCHDOG (0x2080220a) / CMD_RC_ENABLE_WATCHDOG (0x2080220b) /
    //    CMD_RC_RESET_COUNTER (0x20802207).
    let mut empty = std::vec![];
    assert_eq!(ctrl(&mut node, CMD_RC_DISABLE_WATCHDOG, &mut empty), 0);
    assert_eq!(ctrl(&mut node, CMD_RC_GET_WATCHDOG_INFO, &mut wd), 0);
    assert_eq!(word(&wd, 0), 1); // FLAG_DISABLED -> bit 0 set in GET_WATCHDOG_INFO
                                 // Enabling while disabled returns STATE_IN_USE (0x3e) until released.
    assert_eq!(
        ctrl(&mut node, CMD_RC_ENABLE_WATCHDOG, &mut empty),
        status::STATE_IN_USE.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_RC_RELEASE_WATCHDOG_REQUESTS, &mut empty),
        0
    );
    assert_eq!(ctrl(&mut node, CMD_RC_ENABLE_WATCHDOG, &mut empty), 0);
    assert_eq!(ctrl(&mut node, CMD_RC_RESET_COUNTER, &mut empty), 0);

    // 10. CMD_GPU_QUERY_SW_STATE_PERSISTENCE (0x800288, _nv022215rm) &
    //     CMD_GPU_MODIFY_SW_STATE_PERSISTENCE (0x800287, _nv022214rm) on Device handle.
    let dev_ctrl = |node: &mut Node, cmd: u32, params: &mut Vec<u8>| -> u32 {
        let mut req = [0u8; 0x20];
        req[0..4].copy_from_slice(&client.to_le_bytes());
        req[4..8].copy_from_slice(&device.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        let ptr: u64 = if params.is_empty() { 0 } else { 0x1000 };
        req[16..24].copy_from_slice(&ptr.to_le_bytes());
        req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let (rc, top) = escape_call(node, &call, &req, params);
        assert_eq!(rc, 0);
        word(&top, 28)
    };
    let mut persist = std::vec![0xffu8; 4];
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_QUERY_SW_STATE_PERSISTENCE, &mut persist),
        0
    );
    assert_eq!(word(&persist, 0), 1); // disabled by default
    persist.copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_MODIFY_SW_STATE_PERSISTENCE, &mut persist),
        0
    );
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_QUERY_SW_STATE_PERSISTENCE, &mut persist),
        0
    );
    assert_eq!(word(&persist, 0), 0); // enabled
    persist.copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_MODIFY_SW_STATE_PERSISTENCE, &mut persist),
        status::INVALID_ARGUMENT.0
    );

    // 11. CMD_GPU_SET_COMPUTE_PROHIBITED (0x20800143, _nv057903rm) &
    //     CMD_GPU_GET_COMPUTE_PROHIBITED (0x20800144, _nv057811rm).
    let mut cproh = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_COMPUTE_PROHIBITED, &mut cproh),
        0
    );
    assert_eq!(word(&cproh, 0), 2); // disabled by default
    cproh.copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_COMPUTE_PROHIBITED, &mut cproh),
        0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_COMPUTE_PROHIBITED, &mut cproh),
        0
    );
    assert_eq!(word(&cproh, 0), 1); // enabled
    cproh.copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_COMPUTE_PROHIBITED, &mut cproh),
        0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_COMPUTE_PROHIBITED, &mut cproh),
        0
    );
    assert_eq!(word(&cproh, 0), 2); // disabled again
    cproh.copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_COMPUTE_PROHIBITED, &mut cproh),
        status::INVALID_ARGUMENT.0
    );

    // 12. CMD_GPU_GET_FERMI_GPC_INFO (0x20800137, _nv057803rm) &
    //     CMD_GPU_GET_FERMI_TPC_INFO (0x20800138, _nv057805rm).
    let mut gpc_info = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_FERMI_GPC_INFO, &mut gpc_info),
        status::NOT_SUPPORTED.0
    );
    let mut tpc_info = std::vec![0u8; 8];
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_FERMI_TPC_INFO, &mut tpc_info),
        status::NOT_SUPPORTED.0
    );

    // 13. CMD_SET_COMPUTE_MODE_RULES (0x20800130, _nv057895rm) -> QUERY (0x20800131),
    //     CMD_GPU_QUERY_GCX_PRESENT (0x2080013c, _nv057856rm),
    //     CMD_GPU_SET_FB_422 (0x2080014c, _nv057905rm).
    let mut set_rules = std::vec![0u8; 8];
    set_rules[0..4].copy_from_slice(&3u32.to_le_bytes()); // EXCLUSIVE_PROCESS
    assert_eq!(
        ctrl(&mut node, CMD_SET_COMPUTE_MODE_RULES, &mut set_rules),
        0
    );
    let mut q_rules = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_QUERY_COMPUTE_MODE_RULES, &mut q_rules),
        0
    );
    assert_eq!(word(&q_rules, 0), 3);
    set_rules[0..4].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_SET_COMPUTE_MODE_RULES, &mut set_rules),
        status::INVALID_ARGUMENT.0
    );
    let mut gcx_q = std::vec![0u8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_QUERY_GCX_PRESENT, &mut gcx_q), 0);
    let mut fb422 = std::vec![1u8; 1];
    assert_eq!(ctrl(&mut node, CMD_GPU_SET_FB_422, &mut fb422), 0);

    // 14. Device controls 0x800281 (_nv022212rm), 0x800282 (_nv022216rm),
    //     0x800283 (_nv022204rm), 0x800285 (_nv022220rm).
    let mut submasks = std::vec![0xffu8; 36];
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_GET_SUBDEVICE_MASKS, &mut submasks),
        0
    );
    assert_eq!(word(&submasks, 0), 1);
    assert_eq!(word(&submasks, 4), 1);
    assert_eq!(word(&submasks, 8), 0);
    let mut disp_owner = std::vec![0xffu8; 4];
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_GET_DISPLAY_OWNER, &mut disp_owner),
        0
    );
    assert_eq!(word(&disp_owner, 0), 0);
    disp_owner.copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_SET_DISPLAY_OWNER, &mut disp_owner),
        status::INVALID_ARGUMENT.0
    );
    disp_owner.copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_SET_DISPLAY_OWNER, &mut disp_owner),
        status::INVALID_STATE.0
    );
    assert_eq!(
        dev_ctrl(&mut node, CMD_GPU_SET_VIDLINK, &mut disp_owner),
        status::INVALID_STATE.0
    );

    // 15. Controls 0x801308, 0x20801341, 0x20801706, 0x20801707, 0x2080170c, 0x2080182c (100th control).
    let mut zbc = std::vec![0u8; 4];
    zbc.copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(dev_ctrl(&mut node, CMD_FB_SET_ZBC_REFERENCED, &mut zbc), 0);
    zbc.copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        dev_ctrl(&mut node, CMD_FB_SET_ZBC_REFERENCED, &mut zbc),
        status::INVALID_ARGUMENT.0
    );
    let mut b1 = std::vec![1u8; 1];
    assert_eq!(ctrl(&mut node, CMD_FB_SET_MEMSYS_8C49, &mut b1), 0);
    assert_eq!(ctrl(&mut node, CMD_MC_SET_GMMU_200, &mut b1), 0);
    assert_eq!(
        ctrl(&mut node, CMD_BUS_SET_KBIF_PCIE_GEN, &mut b1),
        status::NOT_SUPPORTED.0
    );
    let mut pg_q = std::vec![0u8; 16];
    assert_eq!(
        ctrl(&mut node, CMD_MC_QUERY_POWERGATING_PARAMETER, &mut pg_q),
        status::NOT_SUPPORTED.0
    );
    let mut pg_s = std::vec![0u8; 24];
    assert_eq!(
        ctrl(&mut node, CMD_MC_SET_POWERGATING_PARAMETER, &mut pg_s),
        status::NOT_SUPPORTED.0
    );

    // 16. Controls 0x20800189, 0x20800183, 0x20800190, 0x20800192, 0x2080206e,
    //     0x2080a005, 0x2080a006, 0x2080a00e, 0x2080a00f (109 implemented controls).
    let mut fab = std::vec![0xffu8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_FABRIC_STATE, &mut fab), 0);
    assert_eq!(word(&fab, 0), 0);
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_MIG_MODE, &mut fab),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_VGPU_BAR1_P2P, &mut b1),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_SET_VGPU_BAR1_MODE, &mut fab),
        status::INVALID_STATE.0
    );
    let mut pdec = std::vec![0u8; 12];
    pdec[0..4].copy_from_slice(&4u32.to_le_bytes());
    pdec[4..8].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_PERF_DECREASE_INFO, &mut pdec),
        0
    );
    assert_eq!(word(&pdec, 4), 0);
    pdec[0..4].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_PERF_DECREASE_INFO, &mut pdec),
        status::INVALID_ARGUMENT.0
    );
    let mut act = std::vec![0xffu8; 8];
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_ACTIVE_CLOCKING, &mut act), 0);
    assert_eq!(word(&act, 0), 0);
    assert_eq!(word(&act, 4), 1);
    act[0..4].copy_from_slice(&0u32.to_le_bytes());
    act[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_SET_ACTIVE_CLOCKING, &mut act), 0);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_ACTIVE_CLOCKING, &mut act), 0);
    assert_eq!(word(&act, 4), 2);
    act[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_SET_ACTIVE_CLOCKING, &mut act), 0);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_ACTIVE_CLOCKING, &mut act), 0);
    assert_eq!(word(&act, 4), 1);
    act[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_ACTIVE_CLOCKING, &mut act),
        status::INVALID_ARGUMENT.0
    );
    let mut aux = std::vec![0xffu8; 8];
    aux[0..4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_AUX_POWER_STATE, &mut aux),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(aux[4], 0);
    let mut aux_get = std::vec![0xffu8; 8];
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_AUX_POWER_STATE, &mut aux_get),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(word(&aux_get, 0), 0);
    assert_eq!(aux_get[5], 0);

    // 17. Controls 0x20801234, 0x20801237, 0x20800139, 0x2080300c, 0x2080300e, 0x20803023, 0x2080303a (116 controls).
    let mut zc = std::vec![0u8; 8];
    assert_eq!(ctrl(&mut node, CMD_GR_ZCULL_MASK, &mut zc), 0);
    assert_eq!(word(&zc, 4), 0x7f);
    zc[0..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GR_ZCULL_MASK, &mut zc),
        status::INVALID_ARGUMENT.0
    );
    let mut pes = std::vec![0u8; 8];
    assert_eq!(ctrl(&mut node, CMD_GR_PES_MASK, &mut pes), 0);
    assert_eq!(word(&pes, 4), 0x7);
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_FERMI_ZCULL_INFO, &mut pes), 0);
    assert_eq!(word(&pes, 4), 0x7);
    pes[0..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GR_PES_MASK, &mut pes),
        status::INVALID_ARGUMENT.0
    );
    let mut nvl = std::vec![0u8; 8];
    assert_eq!(ctrl(&mut node, CMD_NVLINK_SET_LINK_POWER, &mut nvl), 0);
    nvl[4..8].copy_from_slice(&0x55u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_NVLINK_GET_LINK_POWER, &mut nvl), 0);
    assert_eq!(word(&nvl, 4), 0);
    nvl[4] = 6;
    assert_eq!(ctrl(&mut node, CMD_NVLINK_SET_POWER_STATE, &mut nvl), 0);
    nvl[4] = 7;
    assert_eq!(
        ctrl(&mut node, CMD_NVLINK_SET_POWER_STATE, &mut nvl),
        status::NOT_SUPPORTED.0
    );
    nvl[0..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_NVLINK_GET_LINK_POWER, &mut nvl),
        status::INVALID_ARGUMENT.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_NVLINK_SYNC_LINKS, &mut std::vec::Vec::new()),
        0
    );

    // 18. Controls 0x20802211, 0x20808163, 0x20808164, 0x20808165, 0x80028e, 0x800290, 0x800298 (123 controls).
    let mut rc_hist = std::vec![0u8; 8];
    rc_hist[0..4].copy_from_slice(&1u32.to_le_bytes());
    rc_hist[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_RC_SET_CLEAN_ERROR_HISTORY, &mut rc_hist),
        0
    );
    rc_hist[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_RC_SET_CLEAN_ERROR_HISTORY, &mut rc_hist),
        status::INVALID_ARGUMENT.0
    );
    let mut rlock = std::vec![0u8; 4];
    rlock.copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GPU_ACQUIRE_RESOURCE_LOCK, &mut rlock),
        0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_ACQUIRE_RESOURCE_LOCK, &mut rlock),
        0x69
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_RELEASE_RESOURCE_LOCK, &mut rlock),
        0
    );
    assert_eq!(
        ctrl(&mut node, CMD_GPU_ACQUIRE_RESOURCE_LOCK, &mut rlock),
        0
    );
    rlock.copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_GPU_ACQUIRE_RESOURCE_LOCK, &mut rlock),
        status::INVALID_ARGUMENT.0
    );
    let mut b_6d65 = std::vec![0xffu8; 1];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_BYTE_6D65, &mut b_6d65), 0);
    assert_eq!(b_6d65[0], 0);
    let mut b_541d = std::vec![0xffu8; 1];
    assert_eq!(dev_ctrl(&mut node, CMD_GPU_GET_BYTE_541D, &mut b_541d), 0);
    assert_eq!(b_541d[0], 0);
    assert_eq!(
        dev_ctrl(
            &mut node,
            CMD_GPU_SYNC_DISPLAY_OWNER,
            &mut std::vec::Vec::new()
        ),
        0
    );
    let mut b_96a = std::vec![0xffu8; 8];
    assert_eq!(dev_ctrl(&mut node, CMD_GPU_GET_BYTE_96A, &mut b_96a), 0);
    assert_eq!(b_96a[0], 0);

    // 19. Controls 0x208081ea, 0x20800167, 0x208001b2, 0x208001e4, 0x20801817, 0x20803086, 0x20803087, 0x2080a02a (131 controls).
    let mut vbm = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_GPU_GET_VIRT_BAREMETAL_MODE, &mut vbm),
        0
    );
    assert_eq!(word(&vbm, 0), 1);
    assert_eq!(
        ctrl(&mut node, CMD_GPU_NOOP_0167, &mut std::vec::Vec::new()),
        0
    );
    let mut q_b2 = std::vec![0u8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_QUERY_STATE_01B2, &mut q_b2), 0xf);
    let mut u_e4 = std::vec![0u8; 1];
    assert_eq!(
        ctrl(&mut node, CMD_GPU_UNSUPPORTED_01E4, &mut u_e4),
        status::NOT_SUPPORTED.0
    );
    let mut bif_f = std::vec![0xffu8; 12];
    assert_eq!(
        ctrl(&mut node, CMD_BUS_GET_BIF_CHIPSET_FLAGS, &mut bif_f),
        0
    );
    assert_eq!((bif_f[0], bif_f[1]), (0, 0));
    let mut nvl_mig = std::vec![0u8; 1];
    assert_eq!(
        ctrl(&mut node, CMD_NVLINK_SET_MIG_FABRIC, &mut nvl_mig),
        status::NOT_SUPPORTED.0
    );
    let mut nvl_1660 = std::vec![0xffu8; 1];
    assert_eq!(ctrl(&mut node, CMD_NVLINK_GET_BYTE_1660, &mut nvl_1660), 0);
    assert_eq!(nvl_1660[0], 0);
    let mut perf_88221 = std::vec![0xffu8; 1];
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_BYTE_88221, &mut perf_88221), 0);
    assert_eq!(perf_88221[0], 0);

    // 20. Controls 0x20802212, 0x20809065, 0x2080a02b, 0x2080a02f, 0x2080a030, 0x2080a03a, 0x2080a06c (138 controls).
    let mut rc_get = std::vec![0u8; 8];
    assert_eq!(
        ctrl(&mut node, CMD_RC_GET_CLEAN_ERROR_HISTORY, &mut rc_get),
        0
    );
    assert_eq!((word(&rc_get, 0), word(&rc_get, 4)), (1, 1));
    let mut clk65 = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_CLK_SET_PUBLIC_DOMAIN_65, &mut clk65),
        status::INVALID_ARGUMENT.0
    );
    clk65.copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_CLK_SET_PUBLIC_DOMAIN_65, &mut clk65), 0);
    let mut b1 = std::vec![0xffu8; 1];
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_BYTE_88222, &mut b1), 0);
    assert_eq!(b1[0], 0);
    b1[0] = 0xff;
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_BYTE_353, &mut b1), 0);
    assert_eq!(b1[0], 0);
    let mut f337 = std::vec![0xffu8; 4];
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_FLAG_337, &mut f337), 0);
    assert_eq!(word(&f337, 0), 0);
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_BYTE_88223, &mut b1),
        status::NOT_SUPPORTED.0
    );
    b1[0] = 0xff;
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_BYTE_8DA2C, &mut b1), 0);
    assert_eq!(b1[0], 0);

    // 21. Controls 0x20803092, 0x20809038/9039, 0x2080a053/a054/a05e/a063/a06e/a06f/a074/a085/a08c (150 controls).
    b1[0] = 1;
    assert_eq!(ctrl(&mut node, CMD_NVLINK_SET_BYTE_30678, &mut b1), 0);
    let mut w4 = std::vec![0u8; 4];
    assert_eq!(
        ctrl(&mut node, CMD_CLK_GET_FLAG_7F6, &mut w4),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_CLK_SET_FLAG_7F6, &mut w4),
        status::NOT_SUPPORTED.0
    );
    let mut w8 = std::vec![0xffu8; 8];
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_FLAG_340, &mut w8),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_FLAG_33B, &mut w8), 0);
    assert_eq!(word(&w8, 4), 1);
    w8.fill(0xff);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_COUNTERS_88210, &mut w8), 0);
    assert_eq!((word(&w8, 0), word(&w8, 4)), (0, 0));
    w8.fill(0xff);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_WORD_1B70, &mut w8), 0);
    assert_eq!((word(&w8, 0), word(&w8, 4)), (0, 0));
    b1[0] = 0xff;
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_BYTE_378, &mut b1), 0);
    assert_eq!(b1[0], 0);
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_FLAG_378, &mut w4),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_FLAG_881F0, &mut b1),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_BYTE_8F208, &mut b1),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_PERF_QUERY_357, &mut w4),
        status::NOT_SUPPORTED.0
    );
    // 22. Controls 0x2080a031 (stateful paired with 0x2080a030) and 0x20803041 (152 controls).
    let mut s337 = std::vec![0u8; 8];
    s337[0..4].copy_from_slice(&0x1234_0000u32.to_le_bytes());
    s337[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_FLAG_337, &mut s337),
        status::INVALID_ARGUMENT.0
    );
    s337[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_SET_FLAG_337, &mut s337), 0);
    assert_eq!(word(&s337, 0), 0x1234_0000);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_FLAG_337, &mut f337), 0);
    assert_eq!(word(&f337, 0), 1);
    s337[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_SET_FLAG_337, &mut s337), 0);
    assert_eq!(word(&s337, 0), 0x1234_0001);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_FLAG_337, &mut f337), 0);
    assert_eq!(word(&f337, 0), 0);
    assert_eq!(
        ctrl(&mut node, CMD_NVLINK_GET_BYTE_30540, &mut w8),
        status::NOT_SUPPORTED.0
    );
    // 23. Controls 0x2080a08d/a08e/a0a0/a0ba/a0bb/a0f4 (158 controls).
    assert_eq!(
        ctrl(&mut node, CMD_PERF_SET_357, &mut w8),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_357_BYTE, &mut b1),
        status::NOT_SUPPORTED.0
    );
    w8.fill(0xff);
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_WORDS_1B98, &mut w8), 0);
    assert_eq!((word(&w8, 0), word(&w8, 4)), (0, 0));
    b1[0] = 0x55;
    assert_eq!(ctrl(&mut node, CMD_PERF_NOOP_A0BA, &mut b1), 0);
    assert_eq!(b1[0], 0x55);
    b1[0] = 0xff;
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_CLK_BYTE_179, &mut b1), 0);
    assert_eq!(b1[0], 0);
    let mut b6 = std::vec![0xaa; 6];
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_BYTE_88226, &mut b6),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(b6, [0x00, 0xaa, 0xff, 0x00, 0xff, 0x00]);
    assert_eq!(
        ctrl(&mut node, CMD_VGPU_UNSUPPORTED_4002, &mut w4),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        ctrl(&mut node, CMD_VGPU_UNSUPPORTED_4008, &mut w4),
        status::NOT_SUPPORTED.0
    );
}

#[test]
fn hardware_fuse_sha1_uuid_matches_gv100_b3_silicon() {
    // Exact fuses recorded from physical Tesla V100 0000:b3:00.0 (target/trace/b3-bar0.txt)
    // and verified against stock nvidia.ko cuDeviceGetUuid inside VFIO VM.
    let uuid = compute_gpu_uuid_from_fuses(
        0x1,         // 0x2125c OPT_VENDOR_CODE
        0x19,        // 0x21260 OPT_FAB_CODE
        0x1172_1089, // 0x21264 OPT_LOT_CODE_0
        0x0,         // 0x21268 OPT_LOT_CODE_1
        0x12,        // 0x2126c OPT_WAFER_ID
        0x1fd,       // 0x21270 OPT_X_COORDINATE
        0x3,         // 0x21274 OPT_Y_COORDINATE
        0x1400_00a1, // 0x00000 PMC_BOOT_0
        0x140a_1000, // 0x00a00 PMC_BOOT_42
    );
    assert_eq!(
        uuid,
        [
            0xe0, 0x25, 0x06, 0xf1, 0x56, 0x52, 0x85, 0xf5, 0x99, 0x9e, 0x65, 0xc8, 0xe8, 0xde,
            0xe0, 0x30
        ]
    );
}

#[test]
fn try_compute_gpu_uuid_from_fuses_rejects_failed_or_sentinel_reads() {
    let healthy = |off: u64| -> Option<u32> {
        Some(match off {
            0x2_125c => 0x1,
            0x2_1260 => 0x19,
            0x2_1264 => 0x1172_1089,
            0x2_1268 => 0x0,
            0x2_126c => 0x12,
            0x2_1270 => 0x1fd,
            0x2_1274 => 0x3,
            0x0 => 0x1400_00a1,
            0xa00 => 0x140a_1000,
            _ => return None,
        })
    };
    assert_eq!(
        try_compute_gpu_uuid_from_fuses(healthy),
        Some([
            0xe0, 0x25, 0x06, 0xf1, 0x56, 0x52, 0x85, 0xf5, 0x99, 0x9e, 0x65, 0xc8, 0xe8, 0xde,
            0xe0, 0x30
        ])
    );
    // Any failed fuse read must return None so facts.uuid stays zeroed for fallback.
    assert_eq!(
        try_compute_gpu_uuid_from_fuses(|off| if off == 0x2_1264 { None } else { healthy(off) }),
        None
    );
    // Any 0xbad-prefixed PRI error word must be rejected.
    assert_eq!(
        try_compute_gpu_uuid_from_fuses(|off| {
            if off == 0x2_126c {
                Some(0xbadf_5040)
            } else {
                healthy(off)
            }
        }),
        None
    );
    // Bus-loss 0xffff_ffff must also be rejected.
    assert_eq!(
        try_compute_gpu_uuid_from_fuses(|off| {
            if off == 0x0 {
                Some(u32::MAX)
            } else {
                healthy(off)
            }
        }),
        None
    );
}

#[test]
fn nv50_p2p_alloc_and_free_matches_nv049876rm() {
    use crate::rmapi::client::UserWrites;
    use crate::rmapi::escape;
    use crate::rmapi::node::{Call, ControlNode};
    use crate::rmapi::server::Caller;
    use crate::rmapi::system::Gpu;
    use nv_rs_abi::{CardInfo, PciInfo};

    let mut node = ControlNode::<8, 64>::new();
    for (minor, bus) in [(0u32, 0x1au8), (1u32, 0x1bu8)] {
        let gpu_id = u32::from(bus) << 8;
        let card = CardInfo {
            valid: 0,
            pci_info: PciInfo {
                domain: 0,
                bus,
                slot: 0,
                function: 0,
                vendor_id: 0x10de,
                device_id: 0x1db5,
            },
            gpu_id,
            interrupt_line: 0,
            reg_address: 0,
            reg_size: 0,
            fb_address: 0x100_0000_0000 + u64::from(minor) * 0x10_0000_0000,
            fb_size: 0x8_0000_0000,
            minor_number: minor,
            dev_name: [0; 10],
        };
        node.gpus
            .add(Gpu {
                card,
                extra: 0,
                excluded: false,
                attached: None,
                facts: Some(GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0, 0xa1)),
                opens: 0,
            })
            .unwrap();
        node.gpu_open(minor).unwrap();
    }

    let call = |esc: u32| Call {
        caller: Caller {
            owner: 1,
            pid: 1,
            admin: false,
            gpu_access: 0b11,
            pinned: false,
        },
        escape: esc,
        control_node: true,
    };
    let alloc = |node: &mut ControlNode<8, 64>,
                 root: u32,
                 parent: u32,
                 new: u32,
                 class: u32,
                 params: &mut [u8]|
     -> (u32, u32) {
        let mut top = [0u8; 0x30];
        top[0..4].copy_from_slice(&root.to_le_bytes());
        top[4..8].copy_from_slice(&parent.to_le_bytes());
        top[8..12].copy_from_slice(&new.to_le_bytes());
        top[12..16].copy_from_slice(&class.to_le_bytes());
        let ptr_val: u64 = if params.is_empty() { 0 } else { 0x1000 };
        top[16..24].copy_from_slice(&ptr_val.to_le_bytes());
        let mut writes = UserWrites::default();
        assert_eq!(
            node.execute(&call(escape::RM_ALLOC), &mut top, params, &mut writes),
            0
        );
        (
            u32::from_le_bytes(top[40..44].try_into().unwrap()),
            u32::from_le_bytes(top[8..12].try_into().unwrap()),
        )
    };
    let free = |node: &mut ControlNode<8, 64>, root: u32, parent: u32, obj: u32| -> u32 {
        let mut top = [0u8; 0x10];
        top[0..4].copy_from_slice(&root.to_le_bytes());
        top[4..8].copy_from_slice(&parent.to_le_bytes());
        top[8..12].copy_from_slice(&obj.to_le_bytes());
        let mut writes = UserWrites::default();
        assert_eq!(
            node.execute(&call(escape::RM_FREE), &mut top, &mut [], &mut writes),
            0
        );
        u32::from_le_bytes(top[12..16].try_into().unwrap())
    };

    // Allocate root client, two devices, and two subdevices.
    let (st, client) = alloc(&mut node, 0, 0, 0, 0x41, &mut [0u8; 4]);
    assert_eq!(st, 0);
    let mut dev0 = [0u8; 56];
    dev0[0..4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0xd0, CLASS_DEVICE, &mut dev0).0,
        0
    );
    let mut dev1 = [0u8; 56];
    dev1[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0xd1, CLASS_DEVICE, &mut dev1).0,
        0
    );
    assert_eq!(
        alloc(
            &mut node,
            client,
            0xd0,
            0x50,
            CLASS_SUBDEVICE,
            &mut [0u8; 4]
        )
        .0,
        0
    );
    assert_eq!(
        alloc(
            &mut node,
            client,
            0xd1,
            0x51,
            CLASS_SUBDEVICE,
            &mut [0u8; 4]
        )
        .0,
        0
    );

    // Invalid subdevice handle -> INVALID_ARGUMENT (0x1f).
    let mut bad_sub = [0u8; 72];
    bad_sub[0..4].copy_from_slice(&0x50u32.to_le_bytes());
    bad_sub[4..8].copy_from_slice(&0x999u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0x5000, CLASS_P2P, &mut bad_sub).0,
        status::INVALID_ARGUMENT.0
    );

    // Non-power-of-two peerIdMask -> INVALID_ARGUMENT (0x1f).
    let mut bad_mask = [0u8; 72];
    bad_mask[0..4].copy_from_slice(&0x50u32.to_le_bytes());
    bad_mask[4..8].copy_from_slice(&0x51u32.to_le_bytes());
    bad_mask[8..12].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0x5000, CLASS_P2P, &mut bad_mask).0,
        status::INVALID_ARGUMENT.0
    );

    // Valid NV50_P2P alloc across GPU 0 and GPU 1 -> OK + output words initialized.
    let mut p2p = [0u8; 72];
    p2p[0..4].copy_from_slice(&0x50u32.to_le_bytes());
    p2p[4..8].copy_from_slice(&0x51u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0x5001, CLASS_P2P, &mut p2p).0,
        0
    );
    assert_eq!(
        u32::from_le_bytes(p2p[40..44].try_into().unwrap()),
        u32::MAX
    );
    assert_eq!(
        u32::from_le_bytes(p2p[56..60].try_into().unwrap()),
        u32::MAX
    );

    // Duplicate pair (even reversed) on same client -> INVALID_ARGUMENT (0x1f).
    let mut rev = [0u8; 72];
    rev[0..4].copy_from_slice(&0x51u32.to_le_bytes());
    rev[4..8].copy_from_slice(&0x50u32.to_le_bytes());
    assert_eq!(
        alloc(&mut node, client, client, 0x5002, CLASS_P2P, &mut rev).0,
        status::INVALID_ARGUMENT.0
    );

    // Free and re-allocate succeeds.
    assert_eq!(free(&mut node, client, client, 0x5001), 0);
    assert_eq!(
        alloc(&mut node, client, client, 0x5002, CLASS_P2P, &mut rev).0,
        0
    );
}

#[test]
fn p100_pcie_unreadable_pce_fallback_keeps_caps_and_engine_list_in_sync() {
    const BAD: u32 = 0xbadf_5040;
    const GP100: u32 = 0x1300_00a1;
    const P100_PCIE: u32 = 0x15f8_10de;

    let attach = |boot, pci, pce: [u32; 6], grce, link| {
        let mut node = Box::new(Node::new());
        let mut gpu = v100(0);
        gpu.card.pci_info.device_id = (pci >> 16) as u16;
        gpu.facts = Some(GpuFacts::new(boot, pci, 0x10de, 0xa1));
        node.gpus.add(gpu).unwrap();
        node.gpu_open(0).unwrap();
        let mut values = [BAD; super::node::ATTACH_REGISTERS.len()];
        values[0] = 0xa;
        values[1] = 1;
        values[2..8].copy_from_slice(&pce);
        values[2 + kernel_ce::PCE_COUNT] = grce;
        values[23] = link;
        node.gpu_attach_registers(0, &values).unwrap();
        node
    };
    let mut node = attach(GP100, P100_PCIE, [BAD; 6], BAD, BAD);
    let fallback = CeMapping::from_present_mask(0x07, 0);
    assert_eq!(
        node.gpus.facts(0xb300).unwrap().ce,
        CeState::Loaded(fallback)
    );
    let who = caller(0, false, 1);
    let client = root(&mut node, &who);
    let (rc, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &device_block(client));
    assert_eq!(rc, 0);
    let (rc, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(rc, 0);
    let mut control = |cmd: u32, len: usize| {
        let mut request = [0u8; 0x20];
        request[0..4].copy_from_slice(&client.to_le_bytes());
        request[4..8].copy_from_slice(&subdevice.to_le_bytes());
        request[8..12].copy_from_slice(&cmd.to_le_bytes());
        request[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        request[24..28].copy_from_slice(&(len as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let mut params = std::vec![0; len];
        let (rc, reply) = escape_call(&mut node, &call, &request, &mut params);
        assert_eq!((rc, word(&reply, 28)), (0, 0));
        params
    };
    let caps = control(CMD_CE_ALL_CAPS, 136);
    assert_eq!(&caps[..8], &[0x64, 0x03, 0x68, 0x03, 0x61, 0x03, 0, 0]);
    assert_eq!(word(&caps, 0x80), 0x07);
    let engines = control(CMD_ENGINES, kernel_ce::ENGINES_BYTES);
    let copy_engines: Vec<_> = (0..word(&engines, 0) as usize)
        .map(|index| word(&engines, 4 + 4 * index))
        .filter(|engine| (9..=17).contains(engine))
        .collect();
    assert_eq!(copy_engines, [9, 10, 11]);

    let default = CeMapping::default_for_arch([0x130, 0, 0xa1]).unwrap();
    let cases = [
        (
            GP100,
            P100_PCIE,
            [3, BAD, BAD, BAD, BAD, BAD],
            BAD,
            BAD,
            CeMapping::from_present_mask(0x08, 0),
        ),
        (GP100, P100_PCIE, [0xf; 6], BAD, BAD, default),
        (
            GP100,
            P100_PCIE,
            [BAD; 6],
            1 << 30,
            BAD,
            CeMapping::from_present_mask(0x01, 0x01),
        ),
        (GP100, P100_PCIE, [BAD; 6], BAD, 3, default),
        (GP100, 0x15f9_10de, [BAD; 6], BAD, BAD, default),
        (0x1340_00a1, 0x1b87_10de, [BAD; 6], BAD, BAD, default),
    ];
    for (boot, pci, pce, grce, link, expected) in cases {
        let node = attach(boot, pci, pce, grce, link);
        let facts = node.gpus.facts(0xb300).unwrap();
        assert_eq!(
            facts.ce,
            CeState::Loaded(expected),
            "PCI {pci:#x}, PCE {pce:x?}"
        );
        assert_eq!(facts.active_nvlink_mask, u32::from(link == 3));
    }
}

#[test]
fn ce_all_caps_tracks_nvlink_active_mask() {
    let mut params = [0xa5u8; 136];
    assert_eq!(ce_all_caps(0, &mut params), status::OK);
    assert_eq!(params[0x80], 0x0f);
    assert_eq!(u16::from_le_bytes([params[0], params[1]]), 0x01e3);
    assert_eq!(u16::from_le_bytes([params[4], params[5]]), 0x03e4);
    assert_eq!(u16::from_le_bytes([params[6], params[7]]), 0x03e8);
    assert_eq!(u16::from_le_bytes([params[8], params[9]]), 0x0000);

    assert_eq!(ce_all_caps(0x3f, &mut params), status::OK);
    assert_eq!(params[0x80], 0xff);
    assert_eq!(u16::from_le_bytes([params[8], params[9]]), 0x01f2);
    assert_eq!(u16::from_le_bytes([params[14], params[15]]), 0x03f0);
}

#[test]
fn ce_all_caps_maxwell_and_pascal_match_stock_580_recordings() {
    let bad = [0xbadf_1000u32; kernel_ce::REGISTERS.len()];
    // GM107 (Tesla M10, #245): stock 580.178.04 reply is capsTbl[0]=0x0360, capsTbl[2]=0x0361,
    // all other entries 0x0000, present (+0x80) = 0x05.
    let m10_map = CeMapping::from_registers_for_arch([0x110, 7, 0xa2], &bad).unwrap();
    let mut params = [0xa5u8; 136];
    assert_eq!(
        ce_all_caps_for_arch([0x110, 7, 0xa2], 0, &m10_map, &mut params),
        status::OK
    );
    assert_eq!(u16::from_le_bytes([params[0], params[1]]), 0x0360);
    assert_eq!(u16::from_le_bytes([params[2], params[3]]), 0x0000);
    assert_eq!(u16::from_le_bytes([params[4], params[5]]), 0x0361);
    assert_eq!(params[0x80], 0x05);

    // GM200: async CE0/CE1 (0x0360) + GRCE CE2 (0x0361), present = 0x07.
    let gm200_map = CeMapping::from_registers_for_arch([0x120, 0, 0xa1], &bad).unwrap();
    assert_eq!(
        ce_all_caps_for_arch([0x120, 0, 0xa1], 0, &gm200_map, &mut params),
        status::OK
    );
    assert_eq!(u16::from_le_bytes([params[0], params[1]]), 0x0360);
    assert_eq!(u16::from_le_bytes([params[2], params[3]]), 0x0360);
    assert_eq!(u16::from_le_bytes([params[4], params[5]]), 0x0361);
    assert_eq!(params[0x80], 0x07);

    // GP102 (Tesla P40, #177): PCE 0..4 valid, PCE 4..9 0xbadf10xx -> 2 shared GRCE + 2 async CE.
    let mut p40_regs = bad;
    p40_regs[0] = 2;
    p40_regs[1] = 3;
    p40_regs[2] = 0xf;
    p40_regs[3] = 0xf;
    p40_regs[9] = (1 << 30) | 2;
    p40_regs[10] = (1 << 30) | 3;
    let p40_map = CeMapping::from_registers_for_arch([0x130, 2, 0xa1], &p40_regs).unwrap();
    assert_eq!(
        ce_all_caps_for_arch([0x130, 2, 0xa1], 0, &p40_map, &mut params),
        status::OK
    );
    assert_eq!(params[0x80], 0x0f);
    assert_eq!(u16::from_le_bytes([params[0], params[1]]), 0x01e3);
    assert_eq!(u16::from_le_bytes([params[2], params[3]]), 0x01e3);
    assert_eq!(u16::from_le_bytes([params[4], params[5]]), 0x03e4);
    assert_eq!(u16::from_le_bytes([params[6], params[7]]), 0x03e8);

    // GP100 default fallback stubs CE4/CE5: even with active_nvlink_mask != 0,
    // CE_GET_ALL_CAPS must not advertise unallocatable stubbed engines.
    let p100_default = CeMapping::from_registers_for_arch([0x130, 0, 0xa1], &bad).unwrap();
    assert_eq!(
        ce_all_caps_for_arch([0x130, 0, 0xa1], 0x0f, &p100_default, &mut params),
        status::OK
    );
    assert_eq!(params[0x80], 0x0f);
    assert_eq!(u16::from_le_bytes([params[8], params[9]]), 0x0000);
    assert_eq!(u16::from_le_bytes([params[10], params[11]]), 0x0000);

    // GP100 with live PCE2LCE mapping CE4/CE5 and active NVLink exposes CE0..CE5 (present=0x3f).
    let mut p100_nvlink_regs = bad;
    p100_nvlink_regs[0] = 2;
    p100_nvlink_regs[1] = 3;
    p100_nvlink_regs[2] = 4;
    p100_nvlink_regs[3] = 5;
    p100_nvlink_regs[4] = 0xf;
    p100_nvlink_regs[5] = 0xf;
    p100_nvlink_regs[9] = (1 << 30) | 2;
    p100_nvlink_regs[10] = (1 << 30) | 3;
    let p100_nvlink =
        CeMapping::from_registers_for_arch([0x130, 0, 0xa1], &p100_nvlink_regs).unwrap();
    assert_eq!(
        ce_all_caps_for_arch([0x130, 0, 0xa1], 0x0f, &p100_nvlink, &mut params),
        status::OK
    );
    assert_eq!(params[0x80], 0x3f);
    assert_eq!(u16::from_le_bytes([params[8], params[9]]), 0x03f0);
    assert_eq!(u16::from_le_bytes([params[10], params[11]]), 0x03f0);

    // GP100 PCIe (Tesla P100-PCIE-16GB, no NVLink, #286 live 580.178.04 recording):
    // CE0=0x0364, CE1=0x0368, CE2=0x0361, present=0x07, no BL_SIZE_GT_64K (0x80) bit.
    let mut p100_pcie_regs = [0x0fu32; 11];
    p100_pcie_regs[0] = 0;
    p100_pcie_regs[1] = 1;
    p100_pcie_regs[2] = 2;
    p100_pcie_regs[9] = 0;
    p100_pcie_regs[10] = 0;
    let p100_pcie = CeMapping::from_registers_for_arch([0x130, 0, 0xa1], &p100_pcie_regs).unwrap();
    assert_eq!(
        ce_all_caps_for_arch([0x130, 0, 0xa1], 0, &p100_pcie, &mut params),
        status::OK
    );
    assert_eq!(params[0x80], 0x07);
    assert_eq!(u16::from_le_bytes([params[0], params[1]]), 0x0364);
    assert_eq!(u16::from_le_bytes([params[2], params[3]]), 0x0368);
    assert_eq!(u16::from_le_bytes([params[4], params[5]]), 0x0361);
    assert_eq!(u16::from_le_bytes([params[6], params[7]]), 0x0000);
}

/// Stock 580.196.07 replies to `0x2080183c` (`BUS_GET_PCI_INFO_V2`, 28 bytes), captured with
/// `tools/ioctl_capture`: (device id word, subsystem word, revision, class code, reply).
/// ASUS GTX 1080 Ti 10de:1b06 / 1043:85f1 (gdevenyi on #564, PCI bus 02) and EVGA GTX 1080 Ti
/// 10de:1b06 / 3842:6696 (bench, PCI bus 01).
const PCI_INFO_V2_CAPTURES: [(u32, u32, u8, u32, [u8; 28]); 2] = [
    (
        0x1b06_10de,
        0x85f1_1043,
        0xa1,
        0x03_0000,
        [
            0xde, 0x10, 0x06, 0x1b, 0x43, 0x10, 0xf1, 0x85, 0xa1, 0x00, 0x00, 0x00, 0x06, 0x1b,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
        ],
    ),
    (
        0x1b06_10de,
        0x9365_3842,
        0xa1,
        0x03_0000,
        [
            0xde, 0x10, 0x06, 0x1b, 0x42, 0x38, 0x65, 0x93, 0xa1, 0x00, 0x00, 0x00, 0x06, 0x1b,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00,
        ],
    ),
];

/// Sends `0x2080183c` with `size` zero bytes to a fresh subdevice of a GPU built from the
/// given PCI facts and returns `(status, reply)`.
fn pci_info_v2_reply(
    device: u32,
    subsystem: u32,
    revision: u8,
    class: u32,
    size: usize,
) -> (u32, Vec<u8>) {
    let mut node = Box::new(Node::new());
    let mut g = v100(0);
    g.card.pci_info.device_id = (device >> 16) as u16;
    let mut facts = GpuFacts::new(0x1320_00a1, device, subsystem, revision);
    facts.pci_class = class;
    g.facts = Some(facts);
    node.gpus.add(g).unwrap();
    node.gpu_open(0).unwrap();
    let who = caller(0, true, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    let (st, dev) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(st, 0);
    let (st, subdev) = alloc(&mut node, &who, dev, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(st, 0);
    let mut params = std::vec![0u8; size];
    let mut req = [0u8; 32];
    req[0..4].copy_from_slice(&client.to_le_bytes());
    req[4..8].copy_from_slice(&subdev.to_le_bytes());
    req[8..12].copy_from_slice(&CMD_PCI_INFO_V2.to_le_bytes());
    req[16..24].copy_from_slice(&0x2000u64.to_le_bytes());
    req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
    let call = Call {
        caller: who,
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &call, &req, &mut params);
    assert_eq!(rc, 0);
    (word(&top, 28), params)
}

/// `0x2080183c` is not in the 580.178.04 export table, so a pre-GSP GPU used to answer
/// `NV_ERR_NOT_SUPPORTED` and 580.196.07 `nvidia-smi --query-gpu=pci.bus_id` printed `[N/A]`
/// (#564). The reply must equal stock's byte for byte on both captured boards.
#[test]
fn pci_info_v2_matches_stock_captures() {
    for (device, subsystem, revision, class, expected) in PCI_INFO_V2_CAPTURES {
        let (st, reply) = pci_info_v2_reply(device, subsystem, revision, class, 28);
        assert_eq!(st, 0, "subsystem {subsystem:#x}");
        assert_eq!(reply, expected, "subsystem {subsystem:#x}");
    }
}

/// Only the 28-byte layout exists; any other size fails the generic size check.
#[test]
fn pci_info_v2_rejects_other_sizes() {
    for size in [16usize, 24, 32] {
        let (st, _) = pci_info_v2_reply(0x1b06_10de, 0x85f1_1043, 0xa1, 0x03_0000, size);
        assert_eq!(st, status::INVALID_ARGUMENT.0, "size {size}");
    }
}

/// The class words follow the probe's class code, so a 3D controller (GV100, `0x030200`)
/// reports base 3, sub class 2 rather than the VGA values of the GeForce boards above.
#[test]
fn pci_info_v2_class_words_follow_probe_class() {
    let mut facts = GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1);
    facts.pci_class = 0x03_0200;
    let mut params = [0xa5u8; 28];
    assert_eq!(pci_info_v2(&facts, &mut params), status::OK);
    assert_eq!(&params[16..20], &0u32.to_le_bytes());
    assert_eq!(&params[20..24], &2u32.to_le_bytes());
    assert_eq!(&params[24..28], &3u32.to_le_bytes());
    assert_eq!(
        pci_info_v2(&facts, &mut [0u8; 16]),
        status::INVALID_PARAM_STRUCT
    );
}

/// Sends `0x2080012f` (`GPU_QUERY_ECC_STATUS`, 1464 bytes, zero-filled as libcuda does) to
/// a fresh subdevice of the GPU described by `facts` and returns `(status, reply)`.
fn ecc_status_reply(boot0: u32, device_id: u16, set: impl FnOnce(&mut GpuFacts)) -> (u32, Vec<u8>) {
    let mut node = Box::new(Node::new());
    let mut g = v100(0);
    g.card.pci_info.device_id = device_id;
    let mut facts = GpuFacts::new(boot0, (u32::from(device_id) << 16) | 0x10de, 0, 0xa1);
    set(&mut facts);
    g.facts = Some(facts);
    node.gpus.add(g).unwrap();
    node.gpu_open(0).unwrap();
    let who = caller(0, true, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(st, 0);
    let (st, subdev) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(st, 0);
    let mut params = std::vec![0u8; 1464];
    let mut req = [0u8; 32];
    req[0..4].copy_from_slice(&client.to_le_bytes());
    req[4..8].copy_from_slice(&subdev.to_le_bytes());
    req[8..12].copy_from_slice(&CMD_GPU_ECC_STATUS.to_le_bytes());
    req[16..24].copy_from_slice(&0x2000u64.to_le_bytes());
    req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
    let call = Call {
        caller: who,
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &call, &req, &mut params);
    assert_eq!(rc, 0);
    (word(&top, 28), params)
}

/// `0x2080012f` on a GPU whose VBIOS clears the ECC gate (#371).
///
/// 580.178.04 `_nv031075rm` returns `NV_ERR_NOT_SUPPORTED` (0x56) when OBJVBIOS+0x2c2 is set
/// and bit 0 of OBJVBIOS+0x53c is clear (GPU+0x90e / GPU+0x4de2 clear on silicon), whatever
/// the unit records hold [D]. Stock GP102 (GTX 1080 Ti) answers 0x56 [O] (#371, 580.196.07);
/// on that board the earlier no-unit-enabled path of `_nv031075rm` (InfoROM object 0xf, not
/// loaded when the gate is clear) would also end in 0x56, so the recording alone does not say
/// which branch stock took.
/// The GP102 case below sets `ecc_enabled` as master derived it on that board, so the reply
/// must not depend on it.
#[test]
fn ecc_status_not_supported_when_vbios_ecc_gate_is_clear() {
    // GP102 (#371 board, 10de:1b06), GP106, GM204.
    for (boot0, device_id) in [
        (0x1320_00a1u32, 0x1b06u16),
        (0x1360_00a1, 0x1c03),
        (0x1240_00a1, 0x13c2),
    ] {
        for ecc_enabled in [true, false] {
            let (st, reply) = ecc_status_reply(boot0, device_id, |f| {
                f.ecc_enabled = ecc_enabled;
                f.vbios_ecc_capable = Some(false);
            });
            assert_eq!(st, 0x56, "boot0 {boot0:#x} ecc_enabled {ecc_enabled}");
            assert!(reply.iter().all(|&b| b == 0), "boot0 {boot0:#x}");
        }
    }
}

/// Where the gate is unset (`None`, e.g. GV100, which does not read it here), set with bit 0
/// (`Some(true)`), or the GPU is virtual, the prior reply is kept.
#[test]
fn ecc_status_keeps_prior_reply_without_a_clear_vbios_ecc_gate() {
    let units = [0x00usize, 0x28, 0x78, 0xa0, 0xc8, 0xf0];
    // GV100 with ECC on: six unit records `0x00010101`.
    let (st, reply) = ecc_status_reply(0x1400_00a1, 0x1db5, |f| f.ecc_enabled = true);
    assert_eq!(st, 0);
    for off in units {
        assert_eq!(word(&reply, off), 0x0001_0101, "GV100 unit at {off:#x}");
    }
    // GP100 board whose VBIOS sets the gate bit: unchanged.
    let (st, reply) = ecc_status_reply(0x1300_00a1, 0x15f8, |f| {
        f.ecc_enabled = true;
        f.vbios_ecc_capable = Some(true);
    });
    assert_eq!(st, 0);
    assert_eq!(word(&reply, 0), 0x0001_0101);
    // A virtual GP102 is not answered from the gate: a VF's handler (`_nv057873rm`) never
    // reads it [D]; the reply is this model's prior one.
    let (st, reply) = ecc_status_reply(0x1320_00a1, 0x1b06, |f| {
        f.ecc_enabled = true;
        f.vbios_ecc_capable = Some(false);
        f.props.is_virtual = true;
    });
    assert_eq!(st, 0);
    assert_eq!(word(&reply, 0), 0x0001_0101);
    // GPU+0x90e (`simulation[3]`) or GPU+0x4de2 (`simulation[4]`) set: stock leaves the
    // gate at `_nv031075rm+0x89a` (`jne +0x7ac`) [D], so the gate must not answer; the
    // reply then is this model's prior one.
    for idx in [3usize, 4] {
        let (st, reply) = ecc_status_reply(0x1320_00a1, 0x1b06, |f| {
            f.ecc_enabled = true;
            f.vbios_ecc_capable = Some(false);
            f.props.simulation[idx] = true;
        });
        assert_eq!(st, 0, "simulation[{idx}]");
        assert_eq!(word(&reply, 0), 0x0001_0101, "simulation[{idx}]");
    }
}

#[test]
fn nvml_client_escapes_and_rm_controls() {
    use crate::rmapi::client;
    use crate::rmapi::system;

    let mut node = Box::new(Node::new());
    let mut gpu = v100(0);
    let gpu_id = gpu.card.gpu_id;
    let facts = gpu.facts.as_mut().unwrap();
    facts.bars = Some(PciBars {
        bar0: 0xfd00_0000,
        bar0_size: 16 << 20,
        bar1: 0x8_0000_0000,
        bar1_size: 32u64 << 30,
        bar2: 0x10_0000_0000,
        bar2_size: 32 << 20,
    });
    facts.temp_celsius = 34;
    facts.gpu_initialized = true;
    node.gpus.add(gpu).unwrap();
    node.gpu_open(0).unwrap();

    // NV_ESC_WAIT_OPEN_COMPLETE (0xda) & NV_ESC_NUMA_INFO (0xd7)
    let mut wait_buf = [0xffu8; 8];
    assert_eq!(system::wait_open_complete(&mut wait_buf), 0);
    assert_eq!(wait_buf, [0u8; 8]);
    let mut numa_buf = [0u8; 0x230];
    assert_eq!(system::numa_info(0x8000_0000, &mut numa_buf), 0);
    assert_eq!(i32::from_le_bytes(numa_buf[0..4].try_into().unwrap()), -1);
    assert_eq!(
        u64::from_le_bytes(numa_buf[8..16].try_into().unwrap()),
        0x8000_0000
    );

    // Client controls 0x21b, 0x279, 0x289
    let mut pci = [0u8; 12];
    pci[0..4].copy_from_slice(&gpu_id.to_le_bytes());
    assert_eq!(client::get_pci_info(&node.gpus, &mut pci), status::OK);
    assert_eq!(
        u32::from_le_bytes(pci[4..8].try_into().unwrap()),
        gpu.card.pci_info.domain
    );
    assert_eq!(
        u16::from_le_bytes(pci[8..10].try_into().unwrap()),
        u16::from(gpu.card.pci_info.bus)
    );
    assert_eq!(
        u16::from_le_bytes(pci[10..12].try_into().unwrap()),
        u16::from(gpu.card.pci_info.slot)
    );
    let mut bad_pci = [0u8; 12];
    bad_pci[0..4].copy_from_slice(&0x9999u32.to_le_bytes());
    assert_eq!(
        client::get_pci_info(&node.gpus, &mut bad_pci),
        status::OBJECT_NOT_FOUND
    );

    let mut drain = [0xa5u8; 12];
    drain[0..4].copy_from_slice(&gpu_id.to_le_bytes());
    assert_eq!(
        client::query_drain_state(&node.gpus, &mut drain),
        status::OK
    );
    assert_eq!(&drain[4..12], &[0u8; 8]);
    assert_eq!(
        client::wait_attach_nodes(&node.gpus, &gpu_id.to_le_bytes()),
        status::OK
    );
    assert_eq!(
        client::wait_attach_nodes(&node.gpus, &0x9999u32.to_le_bytes()),
        status::INVALID_ARGUMENT
    );

    // Subdevice NVML controls
    let who = caller(0, false, 1);
    let h_client = root(&mut node, &who);
    let block = device_block(h_client);
    let (res, h_dev) = alloc(&mut node, &who, h_client, CLASS_DEVICE, &block);
    assert_eq!(res, 0);
    let (res, h_sub) = alloc(&mut node, &who, h_dev, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(res, 0);

    let ctrl = |node: &mut Node, cmd: u32, buf: &mut [u8]| -> u32 {
        let mut req = [0u8; 0x20];
        req[0..4].copy_from_slice(&h_client.to_le_bytes());
        req[4..8].copy_from_slice(&h_sub.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        req[24..28].copy_from_slice(&(buf.len() as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let mut vec = buf.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut vec);
        assert_eq!(rc, 0);
        buf.copy_from_slice(&vec);
        word(&top, 28)
    };

    // 0x208001b2 live GPU -> OK + 0 (NONE)
    let mut rec = [0xa5u8; 4];
    assert_eq!(ctrl(&mut node, CMD_GPU_QUERY_STATE_01B2, &mut rec), 0);
    assert_eq!(rec, [0u8; 4]);

    // 0x20800406 time correlation
    let mut tcorr = [0u8; 264];
    tcorr[0] = 3;
    tcorr[1] = 1;
    assert_eq!(
        ctrl(
            &mut node,
            CMD_TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO,
            &mut tcorr
        ),
        0
    );

    // 0x2080016d & 0x2080017b encoder / FBC stats
    let mut stats = [0xa5u8; 12];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_ENCODER_STATS, &mut stats), 0);
    assert_eq!(stats, [0u8; 12]);
    let mut fbc = [0xa5u8; 12];
    assert_eq!(ctrl(&mut node, CMD_GPU_GET_FBC_STATS, &mut fbc), 0);
    assert_eq!(fbc, [0u8; 12]);

    // 0x20801813 & 0x20801819 PCIe error counters & throughput
    let mut perr = [0xa5u8; 76];
    assert_eq!(
        ctrl(&mut node, CMD_BUS_GET_PCIE_ERROR_COUNTERS, &mut perr),
        0
    );
    assert_eq!(&perr[4..76], &[0u8; 72]);
    let mut ptp = [0xa5u8; 32];
    assert_eq!(ctrl(&mut node, CMD_BUS_GET_PCIE_THROUGHPUT, &mut ptp), 0);
    assert_eq!(&ptp[4..32], &[0u8; 28]);

    // 0x20802087, 0x2080a080, 0x2080a097 utilization & throttle reasons
    let mut eutil = [0xa5u8; 12];
    assert_eq!(
        ctrl(&mut node, CMD_PERF_GET_ENGINE_UTILIZATION, &mut eutil),
        0
    );
    assert_eq!(u32::from_le_bytes(eutil[4..8].try_into().unwrap()), 0);
    let mut throttle = [0xa5u8; 52];
    assert_eq!(
        ctrl(
            &mut node,
            CMD_PERF_GET_CURRENT_CLOCKS_THROTTLE_REASONS,
            &mut throttle
        ),
        0
    );
    assert_eq!(u32::from_le_bytes(throttle[0..4].try_into().unwrap()), 0xff);
    assert_eq!(u32::from_le_bytes(throttle[4..8].try_into().unwrap()), 0x3f);
    assert_eq!(
        u32::from_le_bytes(throttle[8..12].try_into().unwrap()),
        0x20
    );
    assert_eq!(
        u32::from_le_bytes(throttle[12..16].try_into().unwrap()),
        0x3f
    );
    assert_eq!(
        u32::from_le_bytes(throttle[16..20].try_into().unwrap()),
        0x3f
    );
    assert_eq!(&throttle[20..52], &[0u8; 32]);
    let mut util2 = [0u8; 1168];
    util2[0..4].copy_from_slice(&2u32.to_le_bytes());
    util2[4..8].copy_from_slice(&1u32.to_le_bytes());
    util2[20..24].copy_from_slice(&0x10_0000u32.to_le_bytes());
    assert_eq!(ctrl(&mut node, CMD_PERF_GET_UTILIZATION_V2, &mut util2), 0);
    assert_eq!(
        u32::from_le_bytes(util2[0x48c..0x490].try_into().unwrap()),
        1
    );

    // 0x20800513 thermal system execute v2
    let mut therm = [0u8; 1432];
    therm[0..4].copy_from_slice(&1u32.to_le_bytes());
    therm[8..12].copy_from_slice(&0x2cu32.to_le_bytes());
    therm[20..24].copy_from_slice(&1u32.to_le_bytes());
    therm[32..36].copy_from_slice(&0x1500u32.to_le_bytes()); // GET_THERMAL_SENSOR_TEMP
    therm[36..40].copy_from_slice(&0u32.to_le_bytes()); // sensor 0
    assert_eq!(
        ctrl(&mut node, CMD_THERMAL_SYSTEM_EXECUTE_V2, &mut therm),
        0
    );
    assert_eq!(u32::from_le_bytes(therm[16..20].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(therm[40..44].try_into().unwrap()), 34);

    // 0x20801303 BAR1 + CC protected memory indices
    let mut fb = [0u8; 1028];
    fb[0..4].copy_from_slice(&3u32.to_le_bytes());
    fb[4..8].copy_from_slice(&5u32.to_le_bytes()); // BAR1_SIZE
    fb[12..16].copy_from_slice(&6u32.to_le_bytes()); // BAR1_AVAIL_SIZE
    fb[20..24].copy_from_slice(&0x30u32.to_le_bytes()); // CC protected mem
    assert_eq!(ctrl(&mut node, CMD_FB_INFO_V2, &mut fb), 0);
    assert_eq!(
        u32::from_le_bytes(fb[8..12].try_into().unwrap()),
        0x200_0000
    );
    assert_eq!(
        u32::from_le_bytes(fb[16..20].try_into().unwrap()),
        0x1ff_f800
    );
    assert_eq!(u32::from_le_bytes(fb[24..28].try_into().unwrap()), 0);
}

#[test]
fn nvml_complete_parity_controls() {
    use super::nvml_ctrl;
    use super::server::Control;

    // 1. 0x20801802 BUS_GET_INFO v1 converter (nested_plan + bus_info_v1)
    let mut top = [0u8; 0x20];
    top[8..12].copy_from_slice(&CMD_BUS_INFO.to_le_bytes());
    let mut bus_params = [0u8; 16];
    bus_params[0..4].copy_from_slice(&4u32.to_le_bytes());
    bus_params[8..16].copy_from_slice(&0x7ffe_1000u64.to_le_bytes());
    let plan = ControlNode::<4, 16>::nested_plan(&top, &bus_params).expect("bus_info nested plan");
    assert_eq!(
        (plan.input, plan.output, plan.len),
        (0x7ffe_1000, 0x7ffe_1000, 32)
    );
    let mut nested = [0u8; 32];
    nested[0..4].copy_from_slice(&0x0u32.to_le_bytes());
    nested[8..12].copy_from_slice(&0x3u32.to_le_bytes());
    nested[16..20].copy_from_slice(&0x7u32.to_le_bytes());
    nested[24..28].copy_from_slice(&0x2du32.to_le_bytes());
    assert_eq!(
        bus_info_v1(0x0000_0100, &bus_params, &mut nested),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(nested[4..8].try_into().unwrap()), 3);
    assert_eq!(
        u32::from_le_bytes(nested[12..16].try_into().unwrap()),
        0x0445_4103
    );
    assert_eq!(
        u32::from_le_bytes(nested[20..24].try_into().unwrap()),
        0x1103_0100
    );
    assert_eq!(
        u32::from_le_bytes(nested[28..32].try_into().unwrap()),
        0x0022_2000
    );
    // Unknown index -> NOT_SUPPORTED (so Host Max reports N/A)
    let mut bad_nested = [0u8; 8];
    bad_nested[0..4].copy_from_slice(&0x1cu32.to_le_bytes());
    bus_params[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        bus_info_v1(0x0000_0100, &bus_params, &mut bad_nested),
        status::NOT_SUPPORTED
    );

    // 2. 0x20800802 BIOS_GET_INFO v1 converter (nested_plan + bios_info_v1)
    top[8..12].copy_from_slice(&CMD_BIOS_INFO.to_le_bytes());
    let mut bios_params = [0u8; 16];
    bios_params[0..4].copy_from_slice(&2u32.to_le_bytes());
    bios_params[8..16].copy_from_slice(&0x7ffe_2000u64.to_le_bytes());
    let bplan =
        ControlNode::<4, 16>::nested_plan(&top, &bios_params).expect("bios_info nested plan");
    assert_eq!(
        (bplan.input, bplan.output, bplan.len),
        (0x7ffe_2000, 0x7ffe_2000, 16)
    );
    let mut bios_nested = [0u8; 16];
    bios_nested[0..4].copy_from_slice(&1u32.to_le_bytes());
    bios_nested[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::bios_info_v1(&bios_params, &mut bios_nested),
        status::OK
    );
    assert_eq!(
        u32::from_le_bytes(bios_nested[4..8].try_into().unwrap()),
        0x03
    );
    assert_eq!(
        u32::from_le_bytes(bios_nested[12..16].try_into().unwrap()),
        0x8800_4300
    );

    // 3. 0x20800102 GPU_GET_INFO_V2 PDI indices 0x23/0x24
    let mut ginfo = [0u8; 564];
    ginfo[0..4].copy_from_slice(&2u32.to_le_bytes());
    ginfo[4..8].copy_from_slice(&0x23u32.to_le_bytes());
    ginfo[12..16].copy_from_slice(&0x24u32.to_le_bytes());
    assert_eq!(gpu_info_v2(&mut ginfo), status::OK);
    assert_eq!(
        u32::from_le_bytes(ginfo[8..12].try_into().unwrap()),
        0xd23f_25ce
    );
    assert_eq!(
        u32::from_le_bytes(ginfo[16..20].try_into().unwrap()),
        0xd2c3
    );
    // DMABUF_CAPABILITY (0x3d) is YES: nvdriver exports dma-bufs.
    ginfo[0..4].copy_from_slice(&1u32.to_le_bytes());
    ginfo[4..8].copy_from_slice(&0x3du32.to_le_bytes());
    assert_eq!(gpu_info_v2(&mut ginfo), status::OK);
    assert_eq!(u32::from_le_bytes(ginfo[8..12].try_into().unwrap()), 1);

    // 4. 0x20801303 FB_GET_INFO_V2 indices 0x1d (BAR1 avail) & 0x33 (CC protected)
    let mut fb = [0u8; 1028];
    fb[0..4].copy_from_slice(&2u32.to_le_bytes());
    fb[4..8].copy_from_slice(&0x1du32.to_le_bytes());
    fb[12..16].copy_from_slice(&0x33u32.to_le_bytes());
    let bars = PciBars {
        bar0: 0,
        bar0_size: 16 << 20,
        bar1: 0,
        bar1_size: 32u64 << 30,
        bar2: 0,
        bar2_size: 32 << 20,
    };
    assert_eq!(fb_info_v2(&bars, 0, &mut fb), status::OK);
    assert_eq!(
        u32::from_le_bytes(fb[8..12].try_into().unwrap()),
        0x1ff_f800
    );
    assert_eq!(u32::from_le_bytes(fb[16..20].try_into().unwrap()), 0);

    // 4b. 0x20801303 FB_GET_INFO_V2 with explicit hardware VRAM size on 16 GiB PCIe (256 MiB BAR1)
    let mut fb16 = [0u8; 1028];
    fb16[0..4].copy_from_slice(&2u32.to_le_bytes());
    fb16[4..8].copy_from_slice(&0x8u32.to_le_bytes()); // RAM size in KiB
    fb16[12..16].copy_from_slice(&0x5u32.to_le_bytes()); // BAR1 size in KiB
    let small_bar1 = PciBars {
        bar0: 0,
        bar0_size: 16 << 20,
        bar1: 0,
        bar1_size: 256 << 20,
        bar2: 0,
        bar2_size: 32 << 20,
    };
    assert_eq!(
        fb_info_v2_with_usable(&small_bar1, 16u64 << 30, 0, &mut fb16),
        status::OK
    );
    assert_eq!(
        u32::from_le_bytes(fb16[8..12].try_into().unwrap()),
        16 * 1024 * 1024
    );
    assert_eq!(
        u32::from_le_bytes(fb16[16..20].try_into().unwrap()),
        256 * 1024
    );

    // 5. Thermal thresholds (0x20808546), policy (0x2080852a), memory channel (0x2080853a/3b)
    let mut tev = [0u8; 24];
    tev[0] = 0x16; // GPU Shutdown Temp = 90 C
    assert_eq!(nvml_ctrl::thermal_event_temp(&mut tev), status::OK);
    assert_eq!(u32::from_le_bytes(tev[4..8].try_into().unwrap()), 90 << 8);
    tev[0] = 0x0d; // GPU Slowdown Temp = 87 C
    assert_eq!(nvml_ctrl::thermal_event_temp(&mut tev), status::OK);
    assert_eq!(u32::from_le_bytes(tev[4..8].try_into().unwrap()), 87 << 8);
    tev[0] = 0x08; // unsupported
    assert_eq!(
        nvml_ctrl::thermal_event_temp(&mut tev),
        status::NOT_SUPPORTED
    );

    let mut tpol = [0u8; 1784];
    assert_eq!(nvml_ctrl::thermal_policy_info(&mut tpol), status::OK);
    assert_eq!(
        u32::from_le_bytes(tpol[0x40..0x44].try_into().unwrap()),
        83 << 8
    );
    assert_eq!(
        u32::from_le_bytes(tpol[0xac..0xb0].try_into().unwrap()),
        85 << 8
    );

    let mut tchs = [0u8; 1832];
    tchs[4..8].copy_from_slice(&0x1000_0000u32.to_le_bytes()); // channel 28 (memory)
    assert_eq!(nvml_ctrl::thermal_channel_status(31, &mut tchs), status::OK);
    assert_eq!(
        u32::from_le_bytes(tchs[0x648..0x64c].try_into().unwrap()),
        1
    );
    assert_eq!(
        u32::from_le_bytes(tchs[0x64c..0x650].try_into().unwrap()),
        31 << 8
    );

    // 6. Power limits (0x2080a618 / 0x2080a61d / 0x2080a61f) & draw (0x2080a613)
    let mut ppol = std::vec![0u8; 8620];
    assert_eq!(nvml_ctrl::pmgr_pwr_policy_info(&mut ppol), status::OK);
    assert_eq!(
        u32::from_le_bytes(ppol[0x3f0..0x3f4].try_into().unwrap()),
        150_000
    );
    assert_eq!(
        u32::from_le_bytes(ppol[0x3f4..0x3f8].try_into().unwrap()),
        300_000
    );
    let mut plim_client = [0u8; 12];
    plim_client[1] = 0xfd;
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_get(&mut plim_client),
        status::OK
    );
    assert_eq!(
        u32::from_le_bytes(plim_client[4..8].try_into().unwrap()),
        300_000
    );
    let mut plim_short = [0u8; 8];
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_get(&mut plim_short),
        status::INVALID_PARAM_STRUCT
    );
    let mut plim = [0u8; 8];
    assert_eq!(nvml_ctrl::pmgr_pwr_policy_limit_get(&mut plim), status::OK);
    assert_eq!(u32::from_le_bytes(plim[4..8].try_into().unwrap()), 300_000);

    // 0x2080e61e (`_nv058597rm`): set power limit to 200 W, reject out-of-range, reset via 0xffffffff.
    let mut active_limit = nvml_ctrl::PMGR_PWR_LIMIT_DEFAULT_MW;
    let mut set_req = [0u8; 12];
    set_req[0] = 0x00; // policy_idx = TGP
    set_req[1] = 0xfd; // client_idx = RM/NVML
    set_req[4..8].copy_from_slice(&200_000u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_set(&mut active_limit, &mut set_req),
        status::OK
    );
    assert_eq!(active_limit, 200_000);
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_get_mw(active_limit, &mut plim),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(plim[4..8].try_into().unwrap()), 200_000);
    set_req[4..8].copy_from_slice(&50_000u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_set(&mut active_limit, &mut set_req),
        status::INVALID_ARGUMENT
    );
    set_req[0] = 0x13; // > 0x12 -> NOT_SUPPORTED
    set_req[4..8].copy_from_slice(&200_000u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_set(&mut active_limit, &mut set_req),
        status::NOT_SUPPORTED
    );
    set_req[0] = 0x00;
    set_req[4..8].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::pmgr_pwr_policy_limit_arb_input_set(&mut active_limit, &mut set_req),
        status::OK
    );
    assert_eq!(active_limit, nvml_ctrl::PMGR_PWR_LIMIT_DEFAULT_MW);
    let mut pstat = std::vec![0u8; 16916];
    assert_eq!(nvml_ctrl::pmgr_pwr_monitor_status(&mut pstat), status::OK);
    assert_eq!(u32::from_le_bytes(pstat[8..12].try_into().unwrap()), 39_500);

    // 7. Clocks (0x2080a0a7 / 0x2080a0a4) & Throttle (0x2080a081 / 0x2080a014)
    let mut pstates = std::vec![0u8; 14988];
    assert_eq!(nvml_ctrl::perf_pstates_info(&mut pstates), status::OK);
    assert_eq!(
        u32::from_le_bytes(pstates[0x5a8..0x5ac].try_into().unwrap()),
        1_530_000
    );
    assert_eq!(
        u32::from_le_bytes(pstates[0x5d8..0x5dc].try_into().unwrap()),
        877_000
    );
    assert_eq!(
        u32::from_le_bytes(pstates[0x634..0x638].try_into().unwrap()),
        1_372_000
    );

    let mut vpstates = std::vec![0u8; 67396];
    assert_eq!(nvml_ctrl::perf_vpstates_info(&mut vpstates), status::OK);
    assert_eq!(
        u32::from_le_bytes(vpstates[0x58..0x5c].try_into().unwrap()),
        1290
    );
    assert_eq!(
        u32::from_le_bytes(vpstates[0x68..0x6c].try_into().unwrap()),
        877
    );
    assert_eq!(
        u32::from_le_bytes(vpstates[0x160..0x164].try_into().unwrap()),
        1530
    );

    let mut dec = [0u8; 12];
    assert_eq!(
        nvml_ctrl::perf_get_perf_decrease_info_a014(&mut dec),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(dec[4..8].try_into().unwrap()), 4);

    // 8. Board / Part / InfoROM (0x208001a4 / 0x2080014b)
    let mut part = [0u8; 16];
    assert_eq!(nvml_ctrl::gpu_part_number(0x1db5, &mut part), status::OK);
    assert_eq!(u32::from_le_bytes(part[0..4].try_into().unwrap()), 0x1db5);
    let mut objv = [b'E', b'C', b'C', 0, 0];
    assert_eq!(nvml_ctrl::gpu_inforom_object_version(&mut objv), status::OK);
    assert_eq!((objv[3], objv[4]), (5, 0));
    let mut pwrv = [b'P', b'W', b'R', 0, 0];
    assert_eq!(
        nvml_ctrl::gpu_inforom_object_version(&mut pwrv),
        status::OBJECT_NOT_FOUND
    );

    // 9. Accounting state (0x00000b02)
    struct OneGpu;
    impl super::client::SystemView for OneGpu {
        fn probed(&self, _: usize) -> Option<super::client::ProbedGpu> {
            None
        }
        fn attached(&self, i: usize) -> Option<super::client::AttachedGpu> {
            (i == 0).then_some(super::client::AttachedGpu {
                gpu_id: 0x0000_0100,
                gpu_instance: 0,
                device_instance: 0,
                subdevice_instance: 0,
                board_id: 0,
                numa_id: super::client::INVALID_ID,
                sli_status: 0,
                flags: super::client::IdFlags::default(),
            })
        }
        fn imex_channel_count(&self) -> u32 {
            0
        }
    }
    let _ = Control {
        client: 0,
        object: 0,
        cmd: super::client::CMD_GET_ACCOUNTING_STATE,
        flags: 0,
        params_size: 12,
        pointer_nonnull: true,
    };
    let mut acc = [0u8; 12];
    acc[0..4].copy_from_slice(&0x0000_0100u32.to_le_bytes());
    assert_eq!(
        super::client::get_accounting_state(&OneGpu, &mut acc),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(acc[8..12].try_into().unwrap()), 1);
}

#[test]
fn ctrl_ext_rea_handlers_match_580_oracle() {
    use super::ctrl_ext;

    // 1. Device controls (0x0080xxxx)
    let mut bif = [0xAAu8; 12];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_BIF_GET_DMA_BASE_SYSMEM_ADDR, &mut bif),
        Some(status::OK)
    );
    assert_eq!(bif, [0u8; 12]);

    let mut vsw = [0u8; 12];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_GPU_GET_VIRTUALIZATION_SWITCH, &mut vsw),
        Some(status::NOT_SUPPORTED)
    );
    let mut aes = [0u8; 32];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_CIPHER_AES_ENCRYPT, &mut aes),
        Some(status::INVALID_DEVICE)
    );
    let mut sk = [0u8; 16];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_CIPHER_SESSION_KEY, &mut sk),
        Some(status::INVALID_DEVICE)
    );
    let mut sks = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_CIPHER_SESSION_KEY_STATUS, &mut sks),
        Some(status::OK)
    );
    assert_eq!(sks, [0u8; 4]);

    let mut dma_bad = [0u8; 12];
    dma_bad[0..4].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_DMA_GET_CAPS, &mut dma_bad),
        Some(status::INVALID_ARGUMENT)
    );
    let mut dma_ok = [0xAAu8; 12];
    dma_ok[0..4].copy_from_slice(&8u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_DMA_GET_CAPS, &mut dma_ok),
        Some(status::OK)
    );
    assert_eq!(&dma_ok[4..12], &[0x19, 0, 0, 0, 0, 0, 0, 0]);

    let mut vas0 = 0u32.to_le_bytes();
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_DMA_SET_DEFAULT_VASPACE, &mut vas0),
        Some(status::OK)
    );
    let mut vas1 = 1u32.to_le_bytes();
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_DEV_DMA_SET_DEFAULT_VASPACE, &mut vas1),
        Some(status::NOT_SUPPORTED)
    );

    // 2. 0x20800a55 exact u16 device-ID lookup table (0x0301, 0x0201, miss)
    let mut id1 = [0x1f, 0x46, 0, 0, 0xAA, 0xAA];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_INTERNAL_LOOKUP_DEVID_0A55, &mut id1),
        Some(status::OK)
    );
    assert_eq!(&id1[4..6], &[0x01, 0x03]);

    let mut id2 = [0x13, 0x15, 0, 0, 0xAA, 0xAA];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_INTERNAL_LOOKUP_DEVID_0A55, &mut id2),
        Some(status::OK)
    );
    assert_eq!(&id2[4..6], &[0x01, 0x02]);

    let mut id3 = [0xb5, 0x1d, 0, 0, 0xAA, 0xAA];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_INTERNAL_LOOKUP_DEVID_0A55, &mut id3),
        Some(status::OK)
    );
    assert_eq!(&id3[4..6], &[0x00, 0xAA]);

    // 3. 0x20801352 FB compression caps
    let mut fb52 = [0xAAu8; 32];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_FB_GET_COMPRESSION_CAPS_1352, &mut fb52),
        Some(status::OK)
    );
    assert_eq!(u64::from_le_bytes(fb52[0..8].try_into().unwrap()), 0x18);
    assert_eq!(u64::from_le_bytes(fb52[8..16].try_into().unwrap()), 0x10);
    assert_eq!(u64::from_le_bytes(fb52[16..24].try_into().unwrap()), 0x20);
    assert_eq!(u32::from_le_bytes(fb52[24..28].try_into().unwrap()), 0);

    // 4. 0x2080a02e perf caps (flag=0 -> 0x02, flag=1 -> b & 0xfa)
    let mut p2e = [0xffu8, 0];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PERF_GET_CAPS_A02E, &mut p2e),
        Some(status::OK)
    );
    assert_eq!(p2e, [0x02, 0]);
    let mut p2e_b = [0xffu8, 1];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PERF_GET_CAPS_A02E, &mut p2e_b),
        Some(status::OK)
    );
    assert_eq!(p2e_b, [0xfa, 1]);

    // 5. 0x2080e0d0 perf limit validation
    let mut e0_bad = [0u8; 8];
    e0_bad[4..8].copy_from_slice(&5u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PERF_SET_LIMIT_E0D0, &mut e0_bad),
        Some(status::INVALID_ARGUMENT)
    );
    let mut e0_ok = [0u8; 8];
    e0_ok[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PERF_SET_LIMIT_E0D0, &mut e0_ok),
        Some(status::NOT_SUPPORTED)
    );

    // 6. 0x2080a635 pmgr query (>=6 sets word 1 to 1)
    let mut pm35 = [0u8; 28];
    pm35[0..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PMGR_QUERY_A635, &mut pm35),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes(pm35[4..8].try_into().unwrap()), 1);

    // 7. 0x2080a70c lpwr counters (4 pairs, idx <= 3)
    let mut lp0c = [0xAAu8; 32];
    for i in 0..4u32 {
        lp0c[(i * 8) as usize..(i * 8 + 4) as usize].copy_from_slice(&i.to_le_bytes());
    }
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_LPWR_GET_COUNTERS_A70C, &mut lp0c),
        Some(status::OK)
    );
    for i in 0..4usize {
        assert_eq!(
            u32::from_le_bytes(lp0c[i * 8 + 4..i * 8 + 8].try_into().unwrap()),
            0
        );
    }
    lp0c[16..20].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_LPWR_GET_COUNTERS_A70C, &mut lp0c),
        Some(status::INVALID_ARGUMENT)
    );

    // 8. 0x2080e805 exact byte preservation
    let mut e805 = [0xAAu8; 24];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_MISC_GET_STATS_E805, &mut e805),
        Some(status::OK)
    );
    assert_eq!(&e805[0..16], &[0u8; 16]);
    assert_eq!(e805[16], 0xAA);
    assert_eq!(&e805[17..21], &[0u8; 4]);
    assert_eq!(&e805[21..24], &[0xAAu8; 3]);

    // 9. Zero-fill + status controls (0x20800a5c, 0x20808524, 0x2080a0b2, 0x20803047, 0x20800ada)
    let mut buf_a5c = std::vec![0xAAu8; 2112];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_INTERNAL_ZERO_UNSUP_0A5C, &mut buf_a5c),
        Some(status::NOT_SUPPORTED)
    );
    assert!(buf_a5c.iter().all(|&b| b == 0));

    let mut t8524 = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_THERM_GET_ZERO_8524, &mut t8524),
        Some(status::OK)
    );
    assert_eq!(t8524, [0u8; 4]);

    let mut b_a0b2 = [0u8; 4];
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_PERF_GENERIC_A0B2, &mut b_a0b2),
        Some(status::UNKNOWN_ESCAPE)
    );
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_NVLINK_UNSUP_3047, &mut []),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(
        ctrl_ext::dispatch(ctrl_ext::CMD_INTERNAL_GSP_GET_LOG_0ADA, &mut []),
        Some(status::INVALID_STATE)
    );
    assert_eq!(ctrl_ext::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn ctrl_ext2_rea_verified_handlers() {
    use crate::rmapi::ctrl_ext2;

    // 1. 0x20800807 BIOS SKU info: null-terminates 4x64B slots and returns INVALID_DATA (0x25)
    let mut b0807 = [0xAAu8; 256];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_BIOS_0807, &mut b0807),
        Some(status::INVALID_DATA)
    );
    assert_eq!(b0807[0], 0);
    assert_eq!(b0807[1], 0xAA);
    assert_eq!(b0807[64], 0);
    assert_eq!(b0807[128], 0);
    assert_eq!(b0807[192], 0);

    // 2. 0x20800aae & 0x20803038 NVLINK get/set state
    let mut nv0 = [0u8; 16];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_INTERNAL_0AAE, &mut nv0),
        Some(status::INVALID_STATE)
    );
    let mut nv1 = [0xAAu8; 16];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_NVLINK_3038, &mut nv1),
        Some(status::OK)
    );
    assert_eq!(&nv1[8..16], &[0xFFu8; 8]);

    // 3. 0x2080a00d & 0x2080a066 off16 validation
    let mut p0d = [0u8; 20];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A00D, &mut p0d),
        Some(status::INVALID_PARAM_STRUCT)
    );
    p0d[16..20].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A066, &mut p0d),
        Some(status::NOT_SUPPORTED)
    );

    // 4. 0x2080a028 & 0x2080a09f count validation (<= 32)
    let mut p28 = std::vec![0u8; 0x410];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A028, &mut p28),
        Some(status::OK)
    );
    p28[8..12].copy_from_slice(&33u32.to_le_bytes());
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A028, &mut p28),
        Some(status::INVALID_ARGUMENT)
    );
    let mut p9f = std::vec![0u8; 0x210];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A09F, &mut p9f),
        Some(status::NOT_SUPPORTED)
    );
    p9f[0x20c..0x210].copy_from_slice(&33u32.to_le_bytes());
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A09F, &mut p9f),
        Some(status::INVALID_ARGUMENT)
    );

    // 5. 0x2080a708 LPWR status -> 3u8, OK; 0x2080a704 -> 0u8, OK
    let mut lp08 = [0xAAu8; 1];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_LPWR_A7_A708, &mut lp08),
        Some(status::OK)
    );
    assert_eq!(lp08[0], 3);
    let mut lp04 = [0xAAu8; 1];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_LPWR_A7_A704, &mut lp04),
        Some(status::OK)
    );
    assert_eq!(lp04[0], 0);

    // 6. 0x2080e02c PERF set mode (0 -> OK, nonzero -> NOT_SUPPORTED)
    let mut e2c_0 = [0u8; 1];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_E0_E02C, &mut e2c_0),
        Some(status::OK)
    );
    let mut e2c_1 = [1u8; 1];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_E0_E02C, &mut e2c_1),
        Some(status::NOT_SUPPORTED)
    );

    // 7. Zero-fill & exact-status controls
    let mut g8161 = std::vec![0xAAu8; 952];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_GPU_81_8161, &mut g8161),
        Some(status::OK)
    );
    assert!(g8161.iter().all(|&b| b == 0));

    let mut a090 = [0xAAu8; 16];
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_PERF_A090, &mut a090),
        Some(status::OK)
    );
    assert_eq!(&a090[0..4], &[0u8; 4]);
    assert_eq!(&a090[4..16], &[0xAAu8; 12]);

    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_DEV_CIPHER_1207, &mut []),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_BIOS_080B, &mut []),
        Some(status::NOT_READY)
    );
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_INTERNAL_0AD4, &mut []),
        Some(status::INVALID_POINTER)
    );
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_LPWR_2802, &mut []),
        Some(status::INVALID_REQUEST)
    );
    assert_eq!(
        ctrl_ext2::dispatch(ctrl_ext2::CMD_CE_2A11, &mut []),
        Some(status::INSUFFICIENT_RESOURCES)
    );
    assert_eq!(ctrl_ext2::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn ctrl_ext3_and_ctrl_ext4_rea_verified_handlers() {
    use crate::rmapi::{ctrl_ext3, ctrl_ext4};

    // 1. 0x20800112 (mask 0x1f00_0001 -> OK, 0 -> INVALID_POINTER)
    let mut b0112 = [0u8; 12];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_GPU_0112, &mut b0112),
        Some(status::INVALID_POINTER)
    );
    b0112[0] = 1;
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_GPU_0112, &mut b0112),
        Some(status::OK)
    );

    // 2. 0x20800162 (byte 0 = 0, byte 17 = 1, OK)
    let mut b0162 = [0xAAu8; 18];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_GPU_0162, &mut b0162),
        Some(status::OK)
    );
    assert_eq!(b0162[0], 0);
    assert_eq!(b0162[17], 1);
    assert_eq!(b0162[1], 0xAA);

    // 3. 0x20800194 & 0x2080133b (off0 == 0 -> NOT_SUPPORTED, else INVALID_ARGUMENT)
    let mut z4 = [0u8; 8];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_GPU_0194, &mut z4),
        Some(status::NOT_SUPPORTED)
    );
    z4[0] = 1;
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_FB_133B, &mut z4),
        Some(status::INVALID_ARGUMENT)
    );

    // 4. 0x20800ab3 (9 u64s at stride 16: all 0 -> INVALID_STATE, any nonzero -> INVALID_OBJECT)
    let mut b_ab3 = [0u8; 144];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_INTERNAL_0AB3, &mut b_ab3),
        Some(status::INVALID_STATE)
    );
    b_ab3[16] = 1;
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_INTERNAL_0AB3, &mut b_ab3),
        Some(status::INVALID_OBJECT)
    );

    // 5. 0x20800adc (clears [8], [12..16], [16], [20..24], returns NOT_SUPPORTED)
    let mut b_adc = [0xAAu8; 24];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_INTERNAL_0ADC, &mut b_adc),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(b_adc[8], 0);
    assert_eq!(&b_adc[12..16], &[0u8; 4]);
    assert_eq!(b_adc[16], 0);
    assert_eq!(&b_adc[20..24], &[0u8; 4]);
    assert_eq!(b_adc[0], 0xAA);

    // 6. 0x20803039 (writes NVLINK fields at [0x60..0xaa], OK)
    let mut b3039 = [0xAAu8; 176];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_NVLINK_3039, &mut b3039),
        Some(status::OK)
    );
    assert_eq!(&b3039[0x60..0x64], &[0u8; 4]);
    assert_eq!(b3039[0x68], 1);
    assert_eq!(b3039[0x80], 1);
    assert_eq!(b3039[0x98], 1);
    assert_eq!(b3039[0xa8], 0);
    assert_eq!(b3039[0xa9], 0);

    // 7. 0x20803b01 & 0x20803b02 (off 0x108 > 0x20 -> INVALID_ARGUMENT, else writes 0x56 at 0x104)
    let mut b3b = [0u8; 268];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_BIF3B_3B01, &mut b3b),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(
        u32::from_le_bytes([b3b[0x104], b3b[0x105], b3b[0x106], b3b[0x107]]),
        0x56
    );
    b3b[0x108] = 0x21;
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_BIF3B_3B02, &mut b3b),
        Some(status::INVALID_ARGUMENT)
    );

    // 8. 0x2080a703 (GV100 LPWR masks: u32@0=0xff, u32@8=0, u32@12=0x7b)
    let mut ba703 = [0xAAu8; 16];
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_LPWR_A7_A703, &mut ba703),
        Some(status::OK)
    );
    assert_eq!(
        u32::from_le_bytes([ba703[0], ba703[1], ba703[2], ba703[3]]),
        0xff
    );
    assert_eq!(
        u32::from_le_bytes([ba703[8], ba703[9], ba703[10], ba703[11]]),
        0
    );
    assert_eq!(
        u32::from_le_bytes([ba703[12], ba703[13], ba703[14], ba703[15]]),
        0x7b
    );

    // 9. 0x2080a072 (1|2 -> u32@4=1, OK; else INVALID_ARGUMENT)
    let mut ba072 = [0u8; 8];
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_PERF_A072, &mut ba072),
        Some(status::INVALID_ARGUMENT)
    );
    ba072[0] = 1;
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_PERF_A072, &mut ba072),
        Some(status::OK)
    );
    assert_eq!(
        u32::from_le_bytes([ba072[4], ba072[5], ba072[6], ba072[7]]),
        1
    );

    // 10. 0x2080e0d6 (byte0==0 -> INVALID_STATE; byte1>8 -> INVALID_ARGUMENT; valid -> OK)
    let mut be0d6 = [0u8; 68];
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_PERF_E0_E0D6, &mut be0d6),
        Some(status::INVALID_STATE)
    );
    be0d6[0] = 1;
    be0d6[1] = 9;
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_PERF_E0_E0D6, &mut be0d6),
        Some(status::INVALID_ARGUMENT)
    );
    be0d6[1] = 1;
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_PERF_E0_E0D6, &mut be0d6),
        Some(status::OK)
    );

    // 11. Zero-fill controls in ctrl_ext3 & ctrl_ext4
    let mut b0aaf = [0xAAu8; 3];
    assert_eq!(
        ctrl_ext3::dispatch(ctrl_ext3::CMD_INTERNAL_0AAF, &mut b0aaf),
        Some(status::OK)
    );
    assert_eq!(b0aaf, [0, 0, 0]);
    let mut ba702 = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext4::dispatch(ctrl_ext4::CMD_LPWR_A7_A702, &mut ba702),
        Some(status::OK)
    );
    assert_eq!(ba702, [0, 0, 0, 0]);

    // 12. Unknown command returns None
    assert_eq!(ctrl_ext3::dispatch(0xDEAD_BEEF, &mut []), None);
    assert_eq!(ctrl_ext4::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn ctrl_ext5_and_ext6_rea_verified_handlers() {
    use crate::rmapi::{ctrl_ext5, ctrl_ext6};

    // 1. 0x00802007 (0 -> INVALID_REQUEST, nonzero -> INVALID_STATE)
    let mut b1 = [0u8; 1];
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_INTERNAL_2007, &mut b1),
        Some(status::INVALID_REQUEST)
    );
    b1[0] = 1;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_INTERNAL_2007, &mut b1),
        Some(status::INVALID_STATE)
    );

    // 2. 0x00802009 (0 -> INVALID_REQUEST, nonzero -> OK)
    b1[0] = 0;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_INTERNAL_2009, &mut b1),
        Some(status::INVALID_REQUEST)
    );
    b1[0] = 1;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_INTERNAL_2009, &mut b1),
        Some(status::OK)
    );

    // 3. 0x00809910 (writes 2 at [0], OK) & 0x00809905/0x00809906 (zero-fill [0], OK)
    b1[0] = 0xAA;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_PERF99_9910, &mut b1),
        Some(status::OK)
    );
    assert_eq!(b1[0], 2);
    b1[0] = 0xAA;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_DEV_PERF99_9905, &mut b1),
        Some(status::OK)
    );
    assert_eq!(b1[0], 0);

    // 4. 0x2080018b (zeroes u32@0x24, returns NOT_SUPPORTED)
    let mut b40 = [0xAAu8; 40];
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_GPU_018B, &mut b40),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(&b40[0x24..0x28], &[0u8; 4]);
    assert_eq!(b40[0], 0xAA);

    // 5. 0x20800a81 (writes u32@0 = 1, OK) & 0x20800a98 (0 -> ILLEGAL_ACTION, nz -> OK)
    let mut b4 = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_INTERNAL_0A81, &mut b4),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes(b4), 1);
    b1[0] = 0;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_INTERNAL_0A98, &mut b1),
        Some(status::ILLEGAL_ACTION)
    );
    b1[0] = 1;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_INTERNAL_0A98, &mut b1),
        Some(status::OK)
    );

    // 6. 0x20800abf (u32@0x30==0 || u32@0x48==0 -> INVALID_ARGUMENT, else INVALID_STATE)
    let mut b96 = [0u8; 96];
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_INTERNAL_0ABF, &mut b96),
        Some(status::INVALID_ARGUMENT)
    );
    b96[0x30] = 1;
    b96[0x48] = 1;
    assert_eq!(
        ctrl_ext5::dispatch(ctrl_ext5::CMD_INTERNAL_0ABF, &mut b96),
        Some(status::INVALID_STATE)
    );

    // 7. 0x20801109 (0 -> OK, >0x100 -> INVALID_PARAM_STRUCT)
    let mut b1109 = [0u8; 16];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FIFO_1109, &mut b1109),
        Some(status::OK)
    );
    b1109[0..4].copy_from_slice(&0x101u32.to_le_bytes());
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FIFO_1109, &mut b1109),
        Some(status::INVALID_PARAM_STRUCT)
    );

    // 8. 0x20801121 (0 -> NOT_SUPPORTED, nz -> INVALID_ARGUMENT)
    let mut b1121 = [0u8; 24];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FIFO_1121, &mut b1121),
        Some(status::NOT_SUPPORTED)
    );
    b1121[0] = 1;
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FIFO_1121, &mut b1121),
        Some(status::INVALID_ARGUMENT)
    );

    // 9. 0x20801346 (0 -> NvStatus(0x10006), >0x78 -> INVALID_ARGUMENT)
    let mut b1346 = [0u8; 16];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FB_1346, &mut b1346),
        Some(nv_rs_abi::NvStatus(0x10006))
    );
    b1346[0] = 0x79;
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FB_1346, &mut b1346),
        Some(status::INVALID_ARGUMENT)
    );

    // 10. 0x20801351 (u32@24 <= 0x40 -> OK, > 0x40 -> INVALID_ARGUMENT)
    let mut b1351 = [0u8; 32];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FB_1351, &mut b1351),
        Some(status::OK)
    );
    b1351[24] = 0x41;
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_FB_1351, &mut b1351),
        Some(status::INVALID_ARGUMENT)
    );

    // 11. 0x2080303b, 0x20803044, 0x20803088 NVLink handlers
    let mut b303b = [0xAAu8; 32];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_NVLINK_303B, &mut b303b),
        Some(status::OK)
    );
    assert_eq!(b303b[8], 1);
    assert_eq!(&b303b[20..24], &[0u8; 4]);

    let mut b3088 = [0xAAu8; 56];
    assert_eq!(
        ctrl_ext6::dispatch(ctrl_ext6::CMD_NVLINK_3088, &mut b3088),
        Some(status::OK)
    );
    assert_eq!(&b3088[4..14], &[0u8; 10]);
    assert_eq!(
        u32::from_le_bytes([b3088[24], b3088[25], b3088[26], b3088[27]]),
        2
    );
    assert_eq!(&b3088[48..52], &[0u8; 4]);

    // 12. Unknown command returns None
    assert_eq!(ctrl_ext5::dispatch(0xDEAD_BEEF, &mut []), None);
    assert_eq!(ctrl_ext6::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn ctrl_ext7_and_ext8_rea_verified_handlers() {
    use super::{ctrl_ext7, ctrl_ext8};

    // 1. 0x00000104 (_nv019692rm): 4x 0xffffffff + "Unknown\0" at 20, 52, 84, 116
    let mut b104 = [0xAAu8; 152];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0104, &mut b104),
        Some(status::OK)
    );
    assert_eq!(&b104[0..16], &[0xffu8; 16]);
    assert_eq!(&b104[20..28], b"Unknown\0");
    assert_eq!(&b104[116..124], b"Unknown\0");
    assert_eq!(&b104[148..152], &[0u8; 4]);

    // 2. 0x00000108 (_nv019693rm): 18 system classes
    let mut b108 = [0xAAu8; 132];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0108, &mut b108),
        Some(status::OK)
    );
    assert_eq!(
        u32::from_le_bytes([b108[0], b108[1], b108[2], b108[3]]),
        0x11
    );
    assert_eq!(
        u32::from_le_bytes([b108[4], b108[5], b108[6], b108[7]]),
        0x900e
    );
    assert_eq!(
        u32::from_le_bytes([b108[68], b108[69], b108[70], b108[71]]),
        0xcb33
    );

    // 3. 0x00000110 (_nv019722rm): 0 -> INVALID_REQUEST, 1 -> OK, else -> INVALID_ARGUMENT
    let mut b110 = [0u8; 12];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0110, &mut b110),
        Some(status::INVALID_REQUEST)
    );
    b110[0] = 1;
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0110, &mut b110),
        Some(status::OK)
    );
    b110[0] = 2;
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0110, &mut b110),
        Some(status::INVALID_ARGUMENT)
    );

    // 4. 0x00000137 (_nv019736rm): version tuple (1, 0x12, 1, 0x1a)
    let mut b137 = [0xAAu8; 16];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0137, &mut b137),
        Some(status::OK)
    );
    assert_eq!(&b137[0..8], &[1, 0, 0x12, 0, 1, 0, 0x1a, 0]);
    assert_eq!(&b137[8..16], &[0u8; 8]);

    // 5. 0x00000204 (_nv019624rm) & 0x00000210 (_nv019641rm)
    let mut b204 = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0204, &mut b204),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes(b204), 1);

    let mut b210 = [0u8; 24];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0210, &mut b210),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes([b210[0], b210[1], b210[2], b210[3]]), 1);
    b210.fill(0xAA);
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_ROOT_0210, &mut b210),
        Some(status::INVALID_ARGUMENT)
    );

    // 6. 0x20801354 (_nv057680rm): bytes [0]=0, [1]=1, zeroes [8..24]
    let mut b1354 = [0xAAu8; 24];
    assert_eq!(
        ctrl_ext7::dispatch(ctrl_ext7::CMD_SUBDEV_1354, &mut b1354),
        Some(status::OK)
    );
    assert_eq!(b1354[0], 0);
    assert_eq!(b1354[1], 1);
    assert_eq!(&b1354[8..24], &[0u8; 16]);

    // 7. 0x20810101 (_nv017859rm): 0xdeadbeef -> 0xffffffff + OK, else 0xffff
    let mut b8101 = [0u8; 4];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_SUBBIN_0101, &mut b8101),
        Some(nv_rs_abi::NvStatus(0xffff))
    );
    b8101.copy_from_slice(&0xdead_beefu32.to_le_bytes());
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_SUBBIN_0101, &mut b8101),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes(b8101), 0xffff_ffff);

    // 8. 0x208f0704 (_nv022575rm): 0/1 -> u32@4=0 + OK, else 0x2c
    let mut b0704 = [0u8; 8];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_DIAG_0704, &mut b0704),
        Some(status::OK)
    );
    b0704[0] = 2;
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_DIAG_0704, &mut b0704),
        Some(nv_rs_abi::NvStatus(0x2c))
    );

    // 9. 0x30f10101 & 0x30f10106 GSYNC handlers
    let mut b30f1 = [0xAAu8; 8];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_GSYNC_0101, &mut b30f1),
        Some(status::OK)
    );
    assert_eq!(u64::from_le_bytes(b30f1), 1);

    let mut b30f6 = [0xAAu8; 52];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_GSYNC_0106, &mut b30f6),
        Some(status::OK)
    );
    assert_eq!(&b30f6[0..4], &[0xffu8; 4]);
    assert_eq!(&b30f6[48..52], &[0u8; 4]);

    // 10. 0x83de0408 (_nv056718rm) & 0xa081011b (_nv060550rm)
    let mut b83 = [0u8; 8];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_DBG_0408, &mut b83),
        Some(status::OK)
    );
    b83[4] = 101;
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_DBG_0408, &mut b83),
        Some(status::INVALID_ARGUMENT)
    );

    let mut ba0 = [0xAAu8; 56];
    assert_eq!(
        ctrl_ext8::dispatch(ctrl_ext8::CMD_VGPUCFG_011B, &mut ba0),
        Some(status::OK)
    );
    assert_eq!(ba0[0], 0);
    assert_eq!(&ba0[2..4], &[0xff, 0xff]);

    // 11. Unknown command returns None
    assert_eq!(ctrl_ext7::dispatch(0xDEAD_BEEF, &mut []), None);
    assert_eq!(ctrl_ext8::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn ctrl_ext9_and_ext10_complete_100pct_580_table() {
    use crate::rmapi::{client, control_table, ctrl_ext10, ctrl_ext9, gpu};
    use std::collections::BTreeSet;

    // 1. Verify 100.0% coverage of all 2,096 unique control IDs in 580.178.04 control_table::METHODS
    //    across gpu::IMPLEMENTED (2,077) + client::IMPLEMENTED (19 in table) with 0 duplicates.
    let table_ids: BTreeSet<u32> = control_table::METHODS.iter().map(|m| m.id).collect();
    assert_eq!(table_ids.len(), 2096);

    let mut seen = BTreeSet::new();
    for &id in &gpu::IMPLEMENTED {
        assert!(seen.insert(id), "duplicate in gpu::IMPLEMENTED: 0x{id:08x}");
        assert!(
            table_ids.contains(&id),
            "gpu::IMPLEMENTED id 0x{id:08x} missing from control_table"
        );
    }
    let mut client_in_table = 0usize;
    for &id in &client::IMPLEMENTED {
        if table_ids.contains(&id) {
            assert!(
                seen.insert(id),
                "overlap between client::IMPLEMENTED and gpu::IMPLEMENTED: 0x{id:08x}"
            );
            client_in_table += 1;
        }
    }
    assert_eq!(gpu::IMPLEMENTED.len(), 2077);
    assert_eq!(client_in_table, 19);
    assert_eq!(seen.len(), 2096);
    assert_eq!(seen, table_ids);

    // 2. ctrl_ext9 Display Common (0x0073xxxx) REA-verified handlers
    let mut b0101 = [0xAAu8; 2];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_0101, &mut b0101),
        Some(status::OK)
    );
    assert_eq!(b0101, [0, 0]);

    let mut b0103 = [0xAAu8; 32];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_0103, &mut b0103),
        Some(status::INVALID_ARGUMENT)
    );
    assert_eq!(&b0103[8..12], &[0xff; 4]);
    assert_eq!(&b0103[12..14], &[0, 0]);
    assert_eq!(&b0103[16..24], &[0xff; 8]);
    assert_eq!(b0103[24], 0);
    assert_eq!(&b0103[28..32], &[0xff; 4]);

    let mut b0111 = [0xAAu8; 8];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_0111, &mut b0111),
        Some(status::OK)
    );
    assert_eq!(
        u32::from_le_bytes([b0111[4], b0111[5], b0111[6], b0111[7]]),
        2
    );

    let mut b1153 = [0u8; 12];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_1153, &mut b1153),
        Some(status::NOT_SUPPORTED)
    );
    assert_eq!(&b1153[8..12], &[0xff; 4]);
    let mut b1153_bad = [0xAAu8; 12];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_1153, &mut b1153_bad),
        Some(status::INVALID_ARGUMENT)
    );
    assert_eq!(&b1153_bad[8..12], &[0xAA; 4]);

    let mut b0102 = [0u8; 12];
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_0102, &mut b0102),
        Some(status::OK)
    );
    b0102[0] = 1;
    assert_eq!(
        ctrl_ext9::dispatch(ctrl_ext9::CMD_DISP73_0102, &mut b0102),
        Some(status::INVALID_ARGUMENT)
    );

    // 3. ctrl_ext10 Remaining Class controls REA-verified handlers
    let mut b2082 = 0xDEAD_BEEFu32.to_le_bytes();
    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_2082_0101, &mut b2082),
        Some(status::OK)
    );
    assert_eq!(u32::from_le_bytes(b2082), 0xF0F0_F0F0);
    let mut b2082_bad = [0u8; 4];
    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_2082_0101, &mut b2082_bad),
        Some(nv_rs_abi::NvStatus(0xffff))
    );

    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_000F_0101, &mut []),
        Some(status::OK)
    );
    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_CBCA_0102, &mut []),
        Some(status::OK)
    );
    let mut bc365 = [0xAAu8; 4];
    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_C365_0105, &mut bc365),
        Some(status::OK)
    );
    assert_eq!(bc365, [0; 4]);

    let mut bf804 = [0xAAu8; 528];
    assert_eq!(
        ctrl_ext10::dispatch(ctrl_ext10::CMD_CLS_00F8_0104, &mut bf804),
        Some(status::INVALID_ARGUMENT)
    );
    assert_eq!(&bf804[0x208..0x20a], &[0, 0]);

    // 4. Unknown command returns None
    assert_eq!(ctrl_ext9::dispatch(0xDEAD_BEEF, &mut []), None);
    assert_eq!(ctrl_ext10::dispatch(0xDEAD_BEEF, &mut []), None);
}

#[test]
fn status_code_escape_tracks_adapter_state() {
    // NV_ESC_STATUS_CODE against the stock recording
    // (reports/vfio-guest-0000_29_00_0-stock.log): a PCI-address miss is rm_ioctl's
    // EINVAL with the block untouched (the oracle's `nv_get_adapter_state` -> 0x1f); a
    // hit reports NV_ERR_INVALID_STATE until the device node opens and NV_OK after it.
    let mut node = Node::new();
    node.gpus.add(v100(0)).unwrap();
    let call = Call {
        caller: caller(0, false, 0),
        escape: escape::STATUS_CODE,
        control_node: true,
    };
    let query = |node: &mut Node, domain: u32, bus: u8, slot: u8| -> (i32, u32) {
        let mut request = [0u8; 12];
        request[0..4].copy_from_slice(&domain.to_le_bytes());
        request[4] = bus;
        request[5] = slot;
        request[8..12].copy_from_slice(&0xdddd_ddddu32.to_le_bytes());
        let (result, top) = escape_call(node, &call, &request, &mut Vec::new());
        (result, word(&top, 8))
    };

    // Device node never opened: NV_ERR_INVALID_STATE in the status field, ioctl OK.
    assert_eq!(query(&mut node, 0, 0xb3, 0), (0, status::INVALID_STATE.0));
    // No adapter at that address: rm_ioctl non-zero, status field untouched.
    assert_eq!(query(&mut node, 0, 0xb3, 1), (-22, 0xdddd_dddd));
    // Device node open: NV_OK.
    node.gpus.open(0).unwrap();
    assert_eq!(query(&mut node, 0, 0xb3, 0), (0, status::OK.0));
}

#[test]
fn wave6_live_fbpa_ecc_controls_and_truthful_telemetry() {
    use crate::rmapi::nvml_ctrl;

    // 1. 0x2080b400 aggregate DRAM SBE/DBE counts at NV2080_ECC_UNITS_DRAM (unit 9, 0x168),
    //    leaving unit 0 (LRF / Register File at 0x000) cleanly at zero (#289).
    let mut agg = [0xffu8; 1440];
    assert_eq!(
        nvml_ctrl::ecc_aggregate_error_counts_with_dram(true, 11, 2, &mut agg),
        status::OK
    );
    assert_eq!(word(&agg, 0x000), 0x3); // LRF valid
    assert_eq!(word(&agg, 0x008), 0); // LRF correctedTotal stays 0
    assert_eq!(word(&agg, 0x018), 0); // LRF uncorrectedTotal stays 0
    assert_eq!(word(&agg, 0x168), 0x1); // DRAM (unit 9) valid
    assert_eq!(word(&agg, 0x170), 11); // DRAM correctedTotalCounts (SBE)
    assert_eq!(word(&agg, 0x178), 0); // DRAM correctedUniqueCounts
    assert_eq!(word(&agg, 0x180), 2); // DRAM uncorrectedTotalCounts (DBE)
    assert_eq!(word(&agg, 0x188), 0); // DRAM uncorrectedUniqueCounts

    // 2. 0x2080b402 detailed per-partition DRAM SBE/DBE counts (unit 9 = DRAM, subloc 0 only)
    let mut per_sbe = [0u16; 16];
    let mut per_dbe = [0u16; 16];
    per_sbe[3] = 7;
    per_dbe[3] = 1;
    let mut det = [0u8; 56];
    det[0..4].copy_from_slice(&9u32.to_le_bytes()); // unit = DRAM (9)
    det[4..8].copy_from_slice(&3u32.to_le_bytes()); // location = partition 3
    det[8..12].copy_from_slice(&0u32.to_le_bytes()); // sublocation = 0
    assert_eq!(
        nvml_ctrl::ecc_detailed_error_counts_with_dram(true, &per_sbe, &per_dbe, &mut det),
        status::OK
    );
    assert_eq!(word(&det, 0x10), 0x1);
    assert_eq!(word(&det, 0x18), 7); // correctedTotalCounts (SBE)
    assert_eq!(word(&det, 0x20), 0); // correctedUniqueCounts
    assert_eq!(word(&det, 0x28), 1); // uncorrectedTotalCounts (DBE)
    assert_eq!(word(&det, 0x30), 0); // uncorrectedUniqueCounts

    // Sublocation 1 must return 0 so NVML summing sublocations 0+1 does not double-count,
    // and unit 0 (LRF) must not leak DRAM counts.
    let mut det_sub1 = [0u8; 56];
    det_sub1[0..4].copy_from_slice(&9u32.to_le_bytes());
    det_sub1[4..8].copy_from_slice(&3u32.to_le_bytes());
    det_sub1[8..12].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::ecc_detailed_error_counts_with_dram(true, &per_sbe, &per_dbe, &mut det_sub1),
        status::OK
    );
    assert_eq!((word(&det_sub1, 0x18), word(&det_sub1, 0x28)), (0, 0));

    let mut det_lrf = [0u8; 56];
    det_lrf[4..8].copy_from_slice(&3u32.to_le_bytes()); // unit = 0 (LRF)
    assert_eq!(
        nvml_ctrl::ecc_detailed_error_counts_with_dram(true, &per_sbe, &per_dbe, &mut det_lrf),
        status::OK
    );
    assert_eq!((word(&det_lrf, 0x18), word(&det_lrf, 0x28)), (0, 0));

    // 3. 0xc3e10101 `_nv029277rm` exact 1552-byte layout: { u64 dbe (+0), u64 sbe (+8) } (#289)
    let mut fb = [0xAAu8; 0x610];
    assert_eq!(
        nvml_ctrl::fb_ecc_get_errors_with_dram(true, &per_sbe, &per_dbe, &mut fb),
        status::OK
    );
    assert_eq!(word(&fb, 0x00), 4);
    assert_eq!(word(&fb, 0x04), 2);
    assert_eq!(word(&fb, 0x08), 16);
    assert_eq!(word(&fb, 0x0c), 0);
    let part3_off = (5 + 3 * 6) * 16;
    assert_eq!(word(&fb, part3_off), 1); // +0x00 = uncorrected (DBE)
    assert_eq!(word(&fb, part3_off + 8), 7); // +0x08 = corrected (SBE)
    assert_eq!(word(&fb, 16), 0); // L2 slot zeroed, not 0xAAAAAAAA

    // 3b. Session-volatile baseline: sticky FBPA latches from prior loads start at 0,
    //     only new errors increment volatile counts, and external hardware clears reset baseline.
    let mut facts = GpuFacts::new(0x1400_00a1, 0x1db1_10de, 0x1249_10de, 0xa1);
    let mut raw_sbe = [0u16; 16];
    let mut raw_dbe = [0u16; 16];
    raw_sbe[9] = 2305;
    raw_dbe[9] = 1830;
    facts.update_live_ecc_snapshot(&raw_sbe, &raw_dbe);
    assert_eq!((facts.live_ecc_dram_sbe, facts.live_ecc_dram_dbe), (0, 0));
    assert_eq!(
        (
            facts.live_ecc_per_fbpa_sbe[9],
            facts.live_ecc_per_fbpa_dbe[9]
        ),
        (0, 0)
    );
    raw_sbe[9] = 2308;
    raw_dbe[9] = 1831;
    facts.update_live_ecc_snapshot(&raw_sbe, &raw_dbe);
    assert_eq!((facts.live_ecc_dram_sbe, facts.live_ecc_dram_dbe), (3, 1));
    assert_eq!(
        (
            facts.live_ecc_per_fbpa_sbe[9],
            facts.live_ecc_per_fbpa_dbe[9]
        ),
        (3, 1)
    );
    // Hardware latch cleared externally -> subsequent counts report directly from 0.
    raw_sbe[9] = 2;
    raw_dbe[9] = 0;
    facts.update_live_ecc_snapshot(&raw_sbe, &raw_dbe);
    assert_eq!((facts.live_ecc_dram_sbe, facts.live_ecc_dram_dbe), (2, 0));

    // 4. Truthful telemetry: live_power_mw == 0 -> NOT_SUPPORTED; absent InfoROM -> NOT_SUPPORTED
    let mut pwr = std::vec![0u8; 16916];
    assert_eq!(
        nvml_ctrl::pmgr_pwr_monitor_status_with_mw(0, &mut pwr),
        status::NOT_SUPPORTED
    );
    let mut oem = [0xAAu8; 136];
    assert_eq!(
        nvml_ctrl::gpu_oem_board_info(&mut oem),
        status::NOT_SUPPORTED
    );
    let mut img = [0xAAu8; 16];
    assert_eq!(
        nvml_ctrl::gpu_inforom_image_version(&mut img),
        status::NOT_SUPPORTED
    );

    // 5. Multi-arch short name string (no hardcoded "GV100GL-A")
    let mut s = [0u8; 64];
    assert_eq!(
        gpu_short_name_string(&GpuFacts::new(0x1400_00a1, 0, 0, 0xa1), &mut s),
        status::OK
    );
    assert_eq!(&s[..9], b"GV100GL-A");
    assert_eq!(
        gpu_short_name_string(&GpuFacts::new(0x1720_00a1, 0, 0, 0xa1), &mut s),
        status::OK
    );
    assert_eq!(&s[..5], b"GA10x");
    assert_eq!(
        gpu_short_name_string(&GpuFacts::new(0x1920_00a1, 0, 0, 0xa1), &mut s),
        status::OK
    );
    assert_eq!(&s[..5], b"AD10x");
}

#[test]
fn wave7_all_remaining_rm_escapes_and_unknown_alloc_memory_class() {
    let mut node = Node::new();
    node.gpus.add(v100(0)).unwrap();
    node.gpus.open(0).unwrap();

    // Create a root client on the control node (hRoot=0, hParent=0, hNew=0, hClass=0x41).
    let mut alloc_root = [0u8; 0x30];
    alloc_root[12..16].copy_from_slice(&0x41u32.to_le_bytes());
    let ctl = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::RM_ALLOC,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &ctl, &alloc_root, &mut Vec::new());
    assert_eq!((rc, word(&top, 40)), (0, status::OK.0));
    let client = word(&top, 8);

    // 1. 0x27 RM_ALLOC_MEMORY with unknown class returns NV_ERR_INVALID_CLASS in top[40..44] (rc 0).
    let mut alloc_mem = [0u8; 0x38];
    alloc_mem[0..4].copy_from_slice(&client.to_le_bytes());
    alloc_mem[12..16].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    let dev_call = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::RM_ALLOC_MEMORY,
        control_node: false,
    };
    let (rc, top) = escape_call(&mut node, &dev_call, &alloc_mem, &mut Vec::new());
    assert_eq!((rc, word(&top, 40)), (0, status::INVALID_CLASS.0));

    // 2. 0x4d RM_ACCESS_REGISTRY -> OBJECT_NOT_FOUND at +0x40 (rc 0).
    let mut reg = [0u8; 0x48];
    reg[0..4].copy_from_slice(&client.to_le_bytes());
    let reg_call = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::RM_ACCESS_REGISTRY,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &reg_call, &reg, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x40)), (0, status::OBJECT_NOT_FOUND.0));

    // 3. 0x41 RM_IDLE_CHANNELS -> OK at +0x30 (rc 0).
    let mut idle = [0u8; 0x38];
    idle[0..4].copy_from_slice(&client.to_le_bytes());
    let idle_call = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::RM_IDLE_CHANNELS,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &idle_call, &idle, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x30)), (0, status::OK.0));

    // 4. 0x4a RM_VID_HEAP_CONTROL (unknown function) -> NOT_SUPPORTED at +0x14 (rc 0).
    let mut heap = [0u8; 0xb8];
    heap[0..4].copy_from_slice(&client.to_le_bytes());
    heap[8..12].copy_from_slice(&99u32.to_le_bytes());
    let heap_call = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::RM_VID_HEAP_CONTROL,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &heap_call, &heap, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x14)), (0, status::NOT_SUPPORTED.0));

    // 5. 0x5f LOCKLESS_DIAGNOSTIC: non-admin -> INSUFFICIENT_PERMISSIONS, admin -> NOT_SUPPORTED at +0x04.
    let diag = std::vec![0u8; 0x3c34];
    let diag_user = Call {
        caller: caller(0x7001, false, 1),
        escape: escape::LOCKLESS_DIAGNOSTIC,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &diag_user, &diag, &mut Vec::new());
    assert_eq!((rc, word(&top, 4)), (0, status::INSUFFICIENT_PERMISSIONS.0));
    let diag_admin = Call {
        caller: caller(0x7001, true, 1),
        escape: escape::LOCKLESS_DIAGNOSTIC,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &diag_admin, &diag, &mut Vec::new());
    assert_eq!((rc, word(&top, 4)), (0, status::NOT_SUPPORTED.0));

    // 6. Legacy escapes 0x32, 0x33, 0x37, 0x38, 0x39 return NOT_SUPPORTED at exact status_offset.
    for &(esc, sz, ctl_node, st_off, expected_st) in &[
        (
            escape::RM_CONFIG_GET,
            0x14usize,
            false,
            0x10usize,
            status::NOT_SUPPORTED.0,
        ),
        (
            escape::RM_CONFIG_SET,
            0x18,
            false,
            0x14,
            status::NOT_SUPPORTED.0,
        ),
        (
            escape::RM_CONFIG_GET_EX,
            0x20,
            false,
            0x18,
            status::NOT_SUPPORTED.0,
        ),
        (
            escape::RM_CONFIG_SET_EX,
            0x20,
            false,
            0x18,
            status::NOT_SUPPORTED.0,
        ),
        (
            escape::RM_I2C_ACCESS,
            0x20,
            false,
            0x18,
            status::NOT_SUPPORTED.0,
        ),
    ] {
        let mut req = std::vec![0u8; sz];
        req[0..4].copy_from_slice(&client.to_le_bytes());
        let c = Call {
            caller: caller(0x7001, false, 1),
            escape: esc,
            control_node: ctl_node,
        };
        let (rc, top) = escape_call(&mut node, &c, &req, &mut Vec::new());
        assert_eq!((esc, rc, word(&top, st_off)), (esc, 0, expected_st));
    }

    // 7. ContextDma escapes 0x54 (RM_ALLOC_CONTEXT_DMA2) and 0x59 (RM_BIND_CONTEXT_DMA) validate
    //    their memory / ctx_dma handles and return OBJECT_NOT_FOUND when zero/absent.
    for &(esc, sz, st_off) in &[
        (escape::RM_ALLOC_CONTEXT_DMA2, 0x38usize, 0x30usize),
        (escape::RM_BIND_CONTEXT_DMA, 0x10, 0x0c),
    ] {
        let mut req = std::vec![0u8; sz];
        req[0..4].copy_from_slice(&client.to_le_bytes());
        let c = Call {
            caller: caller(0x7001, false, 1),
            escape: esc,
            control_node: true,
        };
        let (rc, top) = escape_call(&mut node, &c, &req, &mut Vec::new());
        assert_eq!(
            (esc, rc, word(&top, st_off)),
            (esc, 0, status::OBJECT_NOT_FOUND.0)
        );
    }
}

#[test]
fn vulkan_rm_escapes_controls_and_usermode_bar0_parity() {
    use super::client;
    use super::memory;

    let alloc_obj = |node: &mut Node,
                     who: Caller,
                     h_root: u32,
                     h_parent: u32,
                     h_new: u32,
                     class: u32,
                     params: &[u8]|
     -> u32 {
        let mut req = [0u8; 0x30];
        req[0..4].copy_from_slice(&h_root.to_le_bytes());
        req[4..8].copy_from_slice(&h_parent.to_le_bytes());
        req[8..12].copy_from_slice(&h_new.to_le_bytes());
        req[12..16].copy_from_slice(&class.to_le_bytes());
        if !params.is_empty() {
            req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
            req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
        }
        let call = Call {
            caller: who,
            escape: escape::RM_ALLOC,
            control_node: true,
        };
        let mut p = params.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut p);
        assert_eq!(rc, 0);
        word(&top, 40)
    };

    let ctrl_call = |node: &mut Node,
                     who: Caller,
                     h_client: u32,
                     h_obj: u32,
                     cmd: u32,
                     params: &mut [u8]|
     -> u32 {
        let mut req = [0u8; 32];
        req[0..4].copy_from_slice(&h_client.to_le_bytes());
        req[4..8].copy_from_slice(&h_obj.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        if !params.is_empty() {
            req[16..24].copy_from_slice(&0x2000u64.to_le_bytes());
            req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
        }
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let mut p = params.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut p);
        assert_eq!(rc, 0);
        params.copy_from_slice(&p[..params.len()]);
        word(&top, 28)
    };

    let setup = |boot0: u32| -> (Node, u32, u32, u32) {
        let mut node = Node::new();
        let mut g = v100(0);
        let mut facts = GpuFacts::new(boot0, 0x25a2_10de, 0x10de_25a2, 0xa1);
        facts.video = Some(memory::VideoRegion {
            base: 0x0100_0000,
            last: 0x0fff_ffff,
        });
        g.facts = Some(facts);
        node.gpus.add(g).unwrap();
        node.gpus.open(0).unwrap();
        let c = caller(0x9001, false, 1);
        let cl = root(&mut node, &c);
        let dev = 0xbeef_0001u32;
        assert_eq!(
            alloc_obj(&mut node, c, cl, cl, dev, CLASS_DEVICE, &[0u8; 56]),
            status::OK.0
        );
        let sub = 0xbeef_0002u32;
        assert_eq!(
            alloc_obj(&mut node, c, cl, dev, sub, CLASS_SUBDEVICE, &[0u8; 4]),
            status::OK.0
        );
        (node, cl, dev, sub)
    };

    // 1. VOLTA_USERMODE_A (0xc361) maps BAR0+0x81_0000 on Volta vs BAR0+0xbb_0000 on Ampere GSP-RM.
    {
        let (mut v_node, v_cl, _, v_sub) = setup(0x1400_00a1); // GV100
        let (mut a_node, a_cl, _, a_sub) = setup(0x1770_00a1); // GA107
        let c = caller(0x9001, false, 1);
        assert_eq!(
            alloc_obj(
                &mut v_node,
                c,
                v_cl,
                v_sub,
                0xc361_0001,
                memory::CLASS_USERMODE,
                &[]
            ),
            status::OK.0
        );
        assert_eq!(
            alloc_obj(
                &mut a_node,
                c,
                a_cl,
                a_sub,
                0xc361_0001,
                memory::CLASS_USERMODE,
                &[]
            ),
            status::OK.0
        );
        let v_mem = v_node.classes.memory.find(v_cl, 0xc361_0001).unwrap();
        let a_mem = a_node.classes.memory.find(a_cl, 0xc361_0001).unwrap();
        match v_mem.backing {
            memory::Backing::Register { offset, .. } => assert_eq!(offset, 0x81_0000),
            other => panic!("expected Register backing on GV100, got {other:?}"),
        }
        match a_mem.backing {
            memory::Backing::Register { offset, .. } => assert_eq!(offset, 0xbb_0000),
            other => panic!("expected Register backing on GA107, got {other:?}"),
        }
    }

    // BLACKWELL_USERMODE_A (0xc761) on a GB205: the doorbell in BAR1 when bBar1Mapping asks for it, as libcuda does.
    {
        let (mut node, cl, _, sub) = setup(0x1b50_00a1);
        let c = caller(0x9001, false, 1);
        for (handle, params) in [(0xc761_0001u32, [1u8, 0]), (0xc761_0002, [0, 0])] {
            assert_eq!(
                alloc_obj(&mut node, c, cl, sub, handle, 0xc761, &params),
                status::OK.0
            );
            match node.classes.memory.find(cl, handle).unwrap().backing {
                memory::Backing::Register { offset, bar1, .. } => {
                    assert_eq!((offset, bar1), (0xbb_0000, params[0] != 0))
                }
                other => panic!("expected Register backing on GB205, got {other:?}"),
            }
        }
    }

    // 2. Root controls 0x102 (CPU_INFO), 0x204 (DEVICE_IDS), 0x301 (GSYNC_ATTACHED_IDS).
    let (mut node, cl, dev, sub) = setup(0x1770_00a1);
    let c = caller(0x9001, false, 1);
    let mut cpu_info = [0u8; 108];
    // Unprobed host CPU info returns NOT_SUPPORTED rather than fabricating values.
    assert_eq!(
        ctrl_call(
            &mut node,
            c,
            cl,
            cl,
            client::CMD_SYSTEM_CPU_INFO,
            &mut cpu_info
        ),
        status::NOT_SUPPORTED.0
    );
    let mut host_cpu = client::HostCpuInfo::new();
    host_cpu.cpu_type = 0x10;
    host_cpu.capabilities = 0x0001_583b;
    host_cpu.clock_mhz = 3200;
    host_cpu.l2_data_cache_kb = 2048;
    host_cpu.data_cache_line_bytes = 64;
    host_cpu.num_logical_cpus = 16;
    host_cpu.num_physical_cpus = 8;
    host_cpu.cores_on_die = 8;
    host_cpu.name[..11].copy_from_slice(b"Test Xeon\0\0");
    host_cpu.family = 6;
    host_cpu.model = 0x55;
    host_cpu.stepping = 4;
    node.gpus.props.cpu_info = host_cpu;
    node.gpus.props.cpu_info_valid = true;
    assert_eq!(
        ctrl_call(
            &mut node,
            c,
            cl,
            cl,
            client::CMD_SYSTEM_CPU_INFO,
            &mut cpu_info
        ),
        status::OK.0
    );
    assert_eq!(word(&cpu_info, 0x00), 0x10);
    assert_eq!(word(&cpu_info, 0x08), 3200);
    assert_eq!(word(&cpu_info, 0x18), 16);
    assert_eq!(word(&cpu_info, 0x1c), 8);
    assert_eq!(&cpu_info[0x20..0x29], b"Test Xeon");

    let mut dev_ids = [0u8; 4];
    assert_eq!(
        ctrl_call(&mut node, c, cl, cl, client::CMD_DEVICE_IDS, &mut dev_ids),
        status::OK.0
    );
    assert_eq!(word(&dev_ids, 0), 1);

    let mut gsync = [0u8; 16];
    assert_eq!(
        ctrl_call(
            &mut node,
            c,
            cl,
            cl,
            client::CMD_GSYNC_ATTACHED_IDS,
            &mut gsync
        ),
        status::OK.0
    );
    assert_eq!(word(&gsync, 0), 0xffff_ffff);
    assert_eq!(word(&gsync, 12), 0xffff_ffff);

    // 3. NV_ESC_RM_VID_HEAP_CONTROL (0x4a): ALLOC_SIZE.
    let mut heap = [0u8; 0xb8];
    let mem_h = 0x5000_0001u32;
    heap[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    heap[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    heap[0x08..0x0c].copy_from_slice(&2u32.to_le_bytes()); // ALLOC_SIZE
    heap[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes()); // owner
    heap[0x2c..0x30].copy_from_slice(&mem_h.to_le_bytes()); // hMemory
    heap[0x34..0x38].copy_from_slice(&0x0000_4000u32.to_le_bytes()); // FLAG_HANDLE_PROVIDED
    heap[0x58..0x60].copy_from_slice(&0x1_0000u64.to_le_bytes()); // size = 64 KiB
    let heap_call = Call {
        caller: c,
        escape: escape::RM_VID_HEAP_CONTROL,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &heap_call, &heap, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x14)), (0, status::OK.0));
    assert!(node.classes.memory.find(cl, mem_h).is_some());

    // 4. NV_ESC_RM_ALLOC_CONTEXT_DMA2 (0x54) + NV_ESC_RM_BIND_CONTEXT_DMA (0x59).
    let ctx_h = 0x5000_0002u32;
    let mut ctx_req = [0u8; 0x38];
    ctx_req[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    ctx_req[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    ctx_req[0x08..0x0c].copy_from_slice(&ctx_h.to_le_bytes());
    ctx_req[0x0c..0x10].copy_from_slice(&2u32.to_le_bytes()); // NV01_CONTEXT_DMA
    ctx_req[0x18..0x1c].copy_from_slice(&mem_h.to_le_bytes()); // hMemory (+24)
    ctx_req[0x20..0x28].copy_from_slice(&0x1000u64.to_le_bytes()); // offset (+32)
    ctx_req[0x28..0x30].copy_from_slice(&0x0fffu64.to_le_bytes()); // limit (+40)
    let ctx_call = Call {
        caller: c,
        escape: escape::RM_ALLOC_CONTEXT_DMA2,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &ctx_call, &ctx_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x30)), (0, status::OK.0));
    assert_eq!(
        node.classes.resolve_memory_with_offset(cl, ctx_h),
        (mem_h, 0x1000)
    );

    // Allocate a real channel (TSG + GA10x GPFIFO) for channel-binding checks.
    let tsg_h = 0x5000_0080u32;
    let ch_h = 0x5000_0081u32;
    assert_eq!(
        alloc_obj(&mut node, c, cl, dev, tsg_h, 0xa06c, &[0u8; 64]),
        status::OK.0
    );
    assert_eq!(
        alloc_obj(&mut node, c, cl, tsg_h, ch_h, 0xc56f, &[0u8; 64]),
        status::OK.0
    );

    // Non-channel target (Device) must fail RM_BIND_CONTEXT_DMA with INVALID_OBJECT_HANDLE;
    // a real channel with NV01_CONTEXT_DMA (0x2) returns NOT_SUPPORTED while HW bind is unavailable.
    let mut bind_req = [0u8; 0x10];
    bind_req[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    bind_req[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    bind_req[0x08..0x0c].copy_from_slice(&ctx_h.to_le_bytes());
    let bind_call = Call {
        caller: c,
        escape: escape::RM_BIND_CONTEXT_DMA,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &bind_call, &bind_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x0c)), (0, status::INVALID_OBJECT_HANDLE.0));
    bind_req[0x04..0x08].copy_from_slice(&ch_h.to_le_bytes());
    let (rc, top) = escape_call(&mut node, &bind_call, &bind_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x0c)), (0, status::NOT_SUPPORTED.0));

    // 5. NV_SEMAPHORE_SURFACE (0xda) BIND_CHANNEL / UNBIND_CHANNEL + NV_MEMORY_MAPPER (0xfe).
    let sem_h = 0x5000_0003u32;
    let mut sem_p = [0u8; 16];
    sem_p[0..4].copy_from_slice(&mem_h.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            c,
            cl,
            sub,
            sem_h,
            CLASS_SEMAPHORE_SURFACE,
            &sem_p
        ),
        status::OK.0
    );
    // Positive bind/unbind using a real channel handle:
    let mut bind_ch = [0u8; 40];
    bind_ch[0..4].copy_from_slice(&ch_h.to_le_bytes());
    bind_ch[4..8].copy_from_slice(&1u32.to_le_bytes());
    bind_ch[8..12].copy_from_slice(&12u32.to_le_bytes()); // NV2080_NOTIFIERS_GR0
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0002, &mut bind_ch),
        status::OK.0
    );
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0006, &mut bind_ch),
        status::OK.0
    );
    // Wrong-type target (Device) must be rejected with INVALID_OBJECT_HANDLE:
    bind_ch[0..4].copy_from_slice(&dev.to_le_bytes());
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0002, &mut bind_ch),
        status::INVALID_OBJECT_HANDLE.0
    );
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0006, &mut bind_ch),
        status::INVALID_OBJECT_HANDLE.0
    );
    // Too many notify indices (> 8) on a valid channel must fail with INVALID_PARAMETER:
    bind_ch[0..4].copy_from_slice(&ch_h.to_le_bytes());
    bind_ch[4..8].copy_from_slice(&9u32.to_le_bytes());
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0002, &mut bind_ch),
        status::INVALID_PARAMETER.0
    );
    bind_ch[0..4].copy_from_slice(&0xdead_0000u32.to_le_bytes());
    bind_ch[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        ctrl_call(&mut node, c, cl, sem_h, 0x00da_0002, &mut bind_ch),
        status::INVALID_OBJECT_HANDLE.0
    );

    // 5b. NVOS32_FUNCTION_ALLOC_TILED_PITCH_HEIGHT (6) exact nvos.h layout + NVOS32_FUNCTION_INFO (5)
    //     largest-free-block base vs heap base.
    let tiled_h = 0x5000_0082u32;
    let mut tiled = [0u8; 0xb8];
    tiled[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    tiled[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    tiled[0x08..0x0c].copy_from_slice(&6u32.to_le_bytes()); // ALLOC_TILED_PITCH_HEIGHT
    tiled[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes()); // owner
    tiled[0x2c..0x30].copy_from_slice(&tiled_h.to_le_bytes()); // hMemory
    tiled[0x34..0x38].copy_from_slice(&0x0000_4000u32.to_le_bytes()); // FLAG_HANDLE_PROVIDED
    tiled[0x38..0x3c].copy_from_slice(&64u32.to_le_bytes()); // height = 64
    tiled[0x3c..0x40].copy_from_slice(&256u32.to_le_bytes()); // pitch = 256 -> size = 16 KiB
    let (rc, top) = escape_call(&mut node, &heap_call, &tiled, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x14)), (0, status::OK.0));
    assert_eq!(word(&top, 0x3c), 256); // pitch echoed at +0x3c
    let tiled_size = u64::from_le_bytes(top[0x58..0x60].try_into().unwrap());
    assert!(tiled_size >= 64 * 256);
    assert!(node.classes.memory.find(cl, tiled_h).is_some());

    // Info (func 5) must return Info.offset == start of largest free block (> Info.base when head is allocated).
    let mut info_req = [0u8; 0xb8];
    info_req[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    info_req[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    info_req[0x08..0x0c].copy_from_slice(&5u32.to_le_bytes()); // NVOS32_FUNCTION_INFO
    let (rc, top) = escape_call(&mut node, &heap_call, &info_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 0x14)), (0, status::OK.0));
    let info_offset = u64::from_le_bytes(top[0x30..0x38].try_into().unwrap());
    let info_base = u64::from_le_bytes(top[0x40..0x48].try_into().unwrap());
    assert!(info_offset > info_base);

    // 5c. Duplicated externally owned VA spaces must synchronize set_page_directory commit & revoke.
    let ext_va_a = 0x5000_0083u32;
    let ext_va_b = 0x5000_0084u32;
    let mut vas_p = [0u8; 0x38];
    vas_p[0x00..0x04].copy_from_slice(&0u32.to_le_bytes()); // index = 0 (new)
    vas_p[0x04..0x08].copy_from_slice(&crate::rmapi::vaspace::FLAG_EXTERNALLY_OWNED.to_le_bytes());
    assert_eq!(
        alloc_obj(&mut node, c, cl, dev, ext_va_a, 0x90f1, &vas_p),
        status::OK.0
    );
    let pd = crate::rmapi::channel::PageDir {
        address: 0x1000_0000,
        entries: 512,
        sysmem: false,
    };
    assert_eq!(
        node.classes.set_page_directory(cl, ext_va_a, Some(pd)),
        status::OK
    );
    let mut dup_req = [0u8; 28];
    dup_req[0..4].copy_from_slice(&cl.to_le_bytes());
    dup_req[4..8].copy_from_slice(&dev.to_le_bytes());
    dup_req[8..12].copy_from_slice(&ext_va_b.to_le_bytes());
    dup_req[12..16].copy_from_slice(&cl.to_le_bytes());
    dup_req[16..20].copy_from_slice(&ext_va_a.to_le_bytes());
    let dup_call = Call {
        caller: c,
        escape: escape::RM_DUP_OBJECT,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &dup_call, &dup_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 24)), (0, status::OK.0));
    assert_eq!(node.classes.page_directory(cl, ext_va_b), Some(pd));
    assert_eq!(
        node.classes.set_page_directory(cl, ext_va_a, None),
        status::OK
    );
    assert_eq!(node.classes.page_directory(cl, ext_va_a), None);
    assert_eq!(node.classes.page_directory(cl, ext_va_b), None);

    // 5d. A GSP-RM VA space starting inside the kernel context-buffer reservation (>= 0xf0_0000_0000)
    //     must return NO_MEMORY rather than panicking on reversed heap bounds.
    let high_vas = 0x5000_0085u32;
    let mut high_vas_p = [0u8; 0x38];
    high_vas_p[0x08..0x10].copy_from_slice(&0x0000_0001_0000_0000u64.to_le_bytes()); // vaSize (+8)
    high_vas_p[0x28..0x30].copy_from_slice(&0x0000_00f0_0000_0000u64.to_le_bytes()); // vaBase (+40)
    assert_eq!(
        alloc_obj(&mut node, c, cl, dev, high_vas, 0x90f1, &high_vas_p),
        status::OK.0
    );
    let mut high_virt = [0u8; memory::PARAMS];
    high_virt[0..4].copy_from_slice(&1u32.to_le_bytes()); // owner
    high_virt[8..12].copy_from_slice(&0x0008_0000u32.to_le_bytes()); // FLAG_VIRTUAL
    high_virt[64..72].copy_from_slice(&0x1000u64.to_le_bytes()); // size
    high_virt[108..112].copy_from_slice(&high_vas.to_le_bytes()); // hVASpace
    assert_eq!(
        alloc_obj(
            &mut node,
            c,
            cl,
            dev,
            0x5000_0086,
            memory::CLASS_VIRTUAL,
            &high_virt
        ),
        status::NO_MEMORY.0
    );

    let mapper_h = 0x5000_0004u32;
    let mut mapper_p = [0u8; 24];
    mapper_p[0..4].copy_from_slice(&sem_h.to_le_bytes());
    assert_eq!(
        alloc_obj(&mut node, c, cl, sub, mapper_h, 0x00fe, &mapper_p),
        status::OK.0
    );

    // 6. NV01_MEMORY_LOCAL_PRIVILEGED (0x3f) rejects non-admin callers and succeeds for admin.
    assert_eq!(
        alloc_obj(&mut node, c, cl, dev, 0x5000_003f, 0x3f, &[]),
        status::INSUFFICIENT_PERMISSIONS.0
    );
    let admin = caller(0x9001, true, 1);
    assert_eq!(
        alloc_obj(&mut node, admin, cl, dev, 0x5000_003f, 0x3f, &[]),
        status::OK.0
    );

    // 7. Duplicated FERMI_VASPACE_A (0x90f1) handles share ONE extent set so virtual allocations
    //    through the original and duplicate handles cannot overlap.
    let vas1 = 0x5000_0010u32;
    let mut vas_p = [0u8; 56];
    vas_p[0..4].copy_from_slice(&0u32.to_le_bytes()); // NV_VASPACE_ALLOCATION_INDEX_GPU_NEW
    vas_p[8..16].copy_from_slice(&0x0000_0000_1000_0000u64.to_le_bytes()); // vaSize
    vas_p[40..48].copy_from_slice(&0x0000_0000_0010_0000u64.to_le_bytes()); // vaBase
    assert_eq!(
        alloc_obj(&mut node, c, cl, dev, vas1, 0x90f1, &vas_p),
        status::OK.0
    );
    let vas2 = 0x5000_0011u32;
    let mut dup_req = [0u8; 28];
    dup_req[0..4].copy_from_slice(&cl.to_le_bytes());
    dup_req[4..8].copy_from_slice(&dev.to_le_bytes());
    dup_req[8..12].copy_from_slice(&vas2.to_le_bytes());
    dup_req[12..16].copy_from_slice(&cl.to_le_bytes());
    dup_req[16..20].copy_from_slice(&vas1.to_le_bytes());
    let dup_call = Call {
        caller: c,
        escape: escape::RM_DUP_OBJECT,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &dup_call, &dup_req, &mut Vec::new());
    assert_eq!((rc, word(&top, 24)), (0, status::OK.0));

    let mut v1_p = [0u8; memory::PARAMS];
    v1_p[0..4].copy_from_slice(&1u32.to_le_bytes()); // owner
    v1_p[8..12].copy_from_slice(&0x0008_0400u32.to_le_bytes()); // VIRTUAL | LAZY
    v1_p[64..72].copy_from_slice(&0x10_0000u64.to_le_bytes()); // 1 MiB
    v1_p[108..112].copy_from_slice(&vas1.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            c,
            cl,
            dev,
            0x5000_0020,
            memory::CLASS_VIRTUAL,
            &v1_p
        ),
        status::OK.0
    );
    let mut v2_p = v1_p;
    v2_p[108..112].copy_from_slice(&vas2.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            c,
            cl,
            dev,
            0x5000_0021,
            memory::CLASS_VIRTUAL,
            &v2_p
        ),
        status::OK.0
    );
    let r1 = match node.classes.memory.find(cl, 0x5000_0020).unwrap().backing {
        memory::Backing::Virtual { range: Some(r), .. } => r,
        other => panic!("expected Virtual range 1, got {other:?}"),
    };
    let r2 = match node.classes.memory.find(cl, 0x5000_0021).unwrap().backing {
        memory::Backing::Virtual { range: Some(r), .. } => r,
        other => panic!("expected Virtual range 2, got {other:?}"),
    };
    assert!(
        r1.last < r2.base || r2.last < r1.base,
        "duplicated VA-space handles produced overlapping ranges: {r1:?} vs {r2:?}"
    );

    // 8. NV_ESC_RM_MAP_MEMORY_DMA through a ContextDma with nonzero offset maps `eff_offset`.
    struct RecordVramMap(Vec<(u64, u64, u64)>);
    impl crate::rmapi::channel::Engine for RecordVramMap {
        fn present(&self, _: u32) -> bool {
            false
        }
        fn kernel_ids(&mut self, _: u32) -> crate::rmapi::channel::KernelIds {
            crate::rmapi::channel::KernelIds {
                channel_blocks: 0,
                groups: 0,
                channels: 0,
            }
        }
        fn engine_runlist(&mut self, _: u32, _: u32) -> Option<u32> {
            None
        }
        fn ramfc_policy(&mut self, _: u32) -> crate::rmapi::channel::RamfcPolicy {
            crate::rmapi::channel::RamfcPolicy {
                flag_3f9: false,
                engine_mode_84c: None,
                subdevice: 0,
            }
        }
        fn timestamp(&mut self, _: u32) -> [u32; 2] {
            [0, 0]
        }
        fn dummy_page(&mut self, _: u32) -> Option<u64> {
            None
        }
        fn method_buffers_alloc(
            &mut self,
            _: u32,
            _: u32,
        ) -> Result<[u64; crate::rmapi::channel::RUNQUEUES], nv_rs_abi::NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn method_buffers_free(&mut self, _: u32, _: u32) {}
        fn instance_alloc(
            &mut self,
            _: u32,
            _: u32,
        ) -> Result<crate::rmapi::channel::Instance, nv_rs_abi::NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn instance_free(&mut self, _: u32, _: u32, _: crate::rmapi::channel::Instance) {}
        fn instance_begin(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: crate::rmapi::channel::Phase,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn instance_end(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: crate::rmapi::channel::Phase,
        ) {
        }
        fn instance_flush(&mut self, _: u32, _: crate::rmapi::channel::Instance) {}
        fn instance_write64(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: u32,
            _: u64,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn instance_zero(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: u32,
            _: u32,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn instance_write(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: &[(u32, u32)],
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn instance_modify(
            &mut self,
            _: u32,
            _: crate::rmapi::channel::Instance,
            _: u32,
            _: u32,
            _: u32,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn userd_clear(&mut self, _: u32, _: u64, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn bind(&mut self, _: u32, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn enable(&mut self, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn disable(&mut self, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn channel_idle(&mut self, _: u32, _: u32) {}
        fn unbind(&mut self, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn channel_status(&mut self, _: u32, _: u32) -> u32 {
            0
        }
        fn bus_flush(&mut self, _: u32) {}
        fn runlist_flush(&mut self, _: u32) {}
        fn runlist_begin(&mut self, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn runlist_group(&mut self, _: u32, _: [u32; 4]) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn runlist_channel(&mut self, _: u32, _: [u32; 4]) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn runlist_submit(&mut self, _: u32, _: u32) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn timeslice_fields(&mut self, _: u32, _: u64) -> Result<(u8, u8), nv_rs_abi::NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn set_timeslice(&mut self, _: u32, _: Option<u32>, _: u32, _: u64) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn preempt_group(
            &mut self,
            _: u32,
            _: u32,
            _: bool,
            _: Option<u32>,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn gr_object_alloc(
            &mut self,
            _: u32,
            _: &crate::rmapi::channel::GrObject,
        ) -> nv_rs_abi::NvStatus {
            status::NOT_SUPPORTED
        }
        fn gr_object_free(&mut self, _: u32, _: &crate::rmapi::channel::GrObject) {}
        fn gr_context_buffers(
            &mut self,
            _: u32,
            _: u32,
            _: &mut [crate::rmapi::channel::ContextBuffer; crate::rmapi::channel::CONTEXT_BUFFERS],
        ) -> Result<usize, nv_rs_abi::NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn map_default_vram(
            &mut self,
            _: u32,
            va: u64,
            vram_phys: u64,
            size: u64,
            _: u8,
        ) -> nv_rs_abi::NvStatus {
            self.0.push((va, vram_phys, size));
            status::OK
        }
    }
    let base_phys = match node.classes.memory.find(cl, mem_h).unwrap().backing {
        memory::Backing::Video { offset, .. } => offset,
        other => panic!("expected Video backing for mem_h, got {other:?}"),
    };
    let mut map_dma = [0u8; 64];
    map_dma[0x00..0x04].copy_from_slice(&cl.to_le_bytes());
    map_dma[0x04..0x08].copy_from_slice(&dev.to_le_bytes());
    map_dma[0x08..0x0c].copy_from_slice(&0x5000_0020u32.to_le_bytes()); // hDma (virtual range)
    map_dma[0x0c..0x10].copy_from_slice(&ctx_h.to_le_bytes()); // hMemory (ContextDma @ +0x1000)
    map_dma[0x10..0x18].copy_from_slice(&0x2000u64.to_le_bytes()); // mem_offset = 0x2000
    map_dma[0x18..0x20].copy_from_slice(&0x1000u64.to_le_bytes()); // length = 0x1000
    let mut eng = RecordVramMap(Vec::new());
    let mut writes = UserWrites::default();
    let map_call = Call {
        caller: c,
        escape: 0x57, // NV_ESC_RM_MAP_MEMORY_DMA
        control_node: true,
    };
    let rc = node.execute_full(
        &mut crate::rmapi::memory::NoOs,
        &mut eng,
        &map_call,
        &mut map_dma,
        &mut [],
        &mut [],
        &mut writes,
    );
    assert_eq!((rc, word(&map_dma, 0x38)), (0, status::OK.0));
    assert_eq!(
        eng.0,
        std::vec![(r1.base, base_phys + 0x3000, 0x1000)],
        "map_memory_dma must apply ContextDma offset (0x1000) + mem_offset (0x2000)"
    );
}

#[test]
fn wave8_wpr_info_three_tier_vram_pascal_uvm_and_ptop_discovery() {
    use crate::gpu::chip_arch::ArchFamily;
    use crate::gpu::legacy_hal::pre_gsp_boot;
    use crate::mmu::vram::read_vram_bytes_for_family;
    use crate::uvm::interface_abi::arch_uvm_classes_for_boot0;

    // 1. WPR_INFO uses self-indexed 0x100cd4 (NOT VPR_INFO 0x100cd0) and decodes bounds.
    let ops = pre_gsp_boot::encode_wpr_query_mmio();
    assert_eq!(pre_gsp_boot::NV_PFB_PRI_MMU_WPR_INFO, 0x0010_0cd4);
    assert_eq!(pre_gsp_boot::NV_PFB_PRI_MMU_VPR_INFO, 0x0010_0cd0);
    for op in ops {
        match op {
            crate::gpu::legacy_hal::MmioOp::Write32 { reg, .. }
            | crate::gpu::legacy_hal::MmioOp::Read32 { reg } => {
                assert_eq!(reg, 0x0010_0cd4);
            }
            _ => {}
        }
    }
    let lo_raw = (0x003f_0000u32 << 4) | pre_gsp_boot::WPR_INFO_INDEX_WPR1_ADDR_LO;
    let hi_raw = (0x003f_0f00u32 << 4) | pre_gsp_boot::WPR_INFO_INDEX_WPR1_ADDR_HI;
    assert_eq!(
        pre_gsp_boot::decode_wpr_bounds(lo_raw, hi_raw),
        Some((0x0003_f000_0000, 0x0003_f0f1_ffff))
    );

    // 2. 3-tier VRAM sizing: Maxwell (0x10f20c), Pascal/Volta/Turing (0x100ce0), Ampere+ (0x1183a4).
    assert_eq!(
        read_vram_bytes_for_family(ArchFamily::Maxwell2, |r| {
            (r == 0x10_f20c).then_some(8192)
        }),
        Some(8u64 << 30)
    );
    assert_eq!(
        read_vram_bytes_for_family(ArchFamily::Pascal, |r| {
            (r == 0x10_0ce0).then_some((16 << 4) | 10)
        }),
        Some(16u64 << 30)
    );
    assert_eq!(
        read_vram_bytes_for_family(ArchFamily::Ampere, |r| {
            (r == 0x11_83a4).then_some(24576)
        }),
        Some(24u64 << 30)
    );

    // 3. Pascal UVM class split: GP100 (0x130) vs GP102..GP108 (0x132..0x138).
    assert_eq!(
        arch_uvm_classes_for_boot0(0x1300_00a1),
        (0xc06f, 0xc0b5, 0xc0c0, 0)
    );
    assert_eq!(
        arch_uvm_classes_for_boot0(0x1320_00a1),
        (0xc06f, 0xc1b5, 0xc1c0, 0)
    );

    // 4. NV_PTOP_DEVICE_INFO (0x22700) runlist parser.
    let ptop = pre_gsp_boot::parse_ptop_device_info(|r| match r {
        0x22700 => Some(0x8000_0003), // ENTRY_ENGINE_TYPE GR (0), chain=1
        0x22704 => Some((1 << 28) | (2 << 9) | 1), // ENTRY_DATA runlist=2, chain=0
        0x22708 => Some(0x8000_0003 | (1 << 26)), // ENTRY_ENGINE_TYPE CE0 (1), chain=1
        0x2270c => Some((1 << 28) | (4 << 9) | 1), // ENTRY_DATA runlist=4, chain=0
        _ => Some(0),
    });
    assert_eq!(ptop.gr_runlist, 2);
    assert_eq!(ptop.ce_runlist, 4);
    assert_eq!(ptop.entries_scanned, 4);
}

#[test]
fn wave9_r620_resized_controls_and_multigen_gsp_ucode_names() {
    use crate::gpu::gsp_boot::GspFirmwareChipFamily;
    use crate::gpu::gsp_ucode::{booter_firmware_names, bootloader_firmware_name};
    use crate::rmapi::server::{control_info, control_size_matches, r620_resized_control};

    // All 3 previously missing controls are now handled cleanly (0x101 via converter, 0x3d0f & 0x20801802 in control_info).
    assert!(control_size_matches(0x0000_0101, 40));
    assert_eq!(control_info(0x0000_3d0f).unwrap().param_size, 4);
    assert_eq!(control_info(0x2080_1802).unwrap().param_size, 16);

    // All 10 R620 resized controls match both 580 and 620 sizes cleanly.
    for &(cmd, r620_sz) in &[
        (0x0073_010cu32, 20u32),
        (0x2080_0102, 588),
        (0x2080_0110, 68),
        (0x2080_019f, 688),
        (0x2080_121b, 10_264),
        (0x2080_3002, 27_704),
        (0x2080_852e, 1_432),
        (0x2080_a612, 54_352),
        (0x2080_a618, 20_512),
        (0x2081_0108, 1_376),
    ] {
        assert_eq!(r620_resized_control(cmd), Some(r620_sz));
        assert!(control_size_matches(cmd, r620_sz));
    }

    // Multi-gen GSP-RM bootloader & booter firmware names cover Turing through Blackwell.
    assert!(bootloader_firmware_name(GspFirmwareChipFamily::Ad10x).contains("ad102"));
    assert!(bootloader_firmware_name(GspFirmwareChipFamily::Gh100).contains("gh100"));
    assert!(bootloader_firmware_name(GspFirmwareChipFamily::Gb20x).contains("gb202"));
    assert_eq!(
        booter_firmware_names(GspFirmwareChipFamily::Tu10x),
        Some((
            "nvidia/tu102/gsp/booter_load-580.bin",
            "nvidia/tu102/gsp/booter_unload-580.bin",
        ))
    );
    assert_eq!(
        booter_firmware_names(GspFirmwareChipFamily::Tu11x),
        Some((
            "nvidia/tu116/gsp/booter_load-580.bin",
            "nvidia/tu116/gsp/booter_unload-580.bin",
        ))
    );
    assert!(booter_firmware_names(GspFirmwareChipFamily::Ad10x).is_some());
    assert!(booter_firmware_names(GspFirmwareChipFamily::Gh100).is_none());

    // SEC2 HS Booter Load sequence (#74 Turing TU10x/TU11x + Ampere/Ada):
    use crate::gpu::gsp_boot::{
        execute_sec2_booter_load, Sec2BooterLoadDesc, NV_PSEC_FALCON_CPUCTL,
        NV_PSEC_FALCON_DMATRFCMD, NV_PSEC_FALCON_MAILBOX0, NV_PSEC_FALCON_MAILBOX1,
    };
    struct MockSec2 {
        mbox0: u32,
        mbox1: u32,
        started: bool,
        dma_cmds: std::vec::Vec<u32>,
    }
    impl crate::gpu::registers::RegisterIo for MockSec2 {
        fn read32(&mut self, offset: u32) -> Result<u32, nv_rs_abi::NvStatus> {
            Ok(match offset {
                NV_PSEC_FALCON_DMATRFCMD => 0x2, // IDLE
                NV_PSEC_FALCON_CPUCTL => {
                    if self.started {
                        0x10
                    } else {
                        0
                    }
                }
                NV_PSEC_FALCON_MAILBOX0 => 0, // booter success
                _ => 0,
            })
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), nv_rs_abi::NvStatus> {
            match offset {
                NV_PSEC_FALCON_MAILBOX0 => self.mbox0 = value,
                NV_PSEC_FALCON_MAILBOX1 => self.mbox1 = value,
                NV_PSEC_FALCON_DMATRFCMD => self.dma_cmds.push(value),
                NV_PSEC_FALCON_CPUCTL if value == 0x2 => self.started = true,
                _ => {}
            }
            Ok(())
        }
    }
    let mut sec2 = MockSec2 {
        mbox0: 0,
        mbox1: 0,
        started: false,
        dma_cmds: std::vec::Vec::new(),
    };
    let desc = Sec2BooterLoadDesc {
        image_dma: 0x1_2345_0000,
        imem_size: 512,
        imem_offset: 0,
        sec_imem_offset: 256,
        dmem_size: 256,
        dmem_offset: 512,
        wpr_meta_dma: 0x2_0000_4000,
        max_poll_iters: 16,
    };
    assert_eq!(execute_sec2_booter_load(&mut sec2, &desc), Ok(0));
    assert!(sec2.started);
    assert_eq!(sec2.mbox0, 0x0000_4000);
    assert_eq!(sec2.mbox1, 0x0000_0002);
    // 2 IMEM chunks (chunk 0 NS, chunk 1 SECURE) + 1 DMEM chunk.
    assert_eq!(sec2.dma_cmds, [0x610, 0x614, 0x600]);

    // Mixed Pre-GSP (GV100) + GSP-RM (Blackwell) per-GPU escape routing (#127):
    let mut node: crate::rmapi::node::ControlNode<4, 32> = crate::rmapi::node::ControlNode::new();
    let gv100_id = 0x0000_b300u32;
    let gb203_id = 0x0000_0100u32;
    node.classes
        .insert_entry(Entry {
            client: 0xc1d0_0001,
            handle: 0x1001,
            parent: 0xc1d0_0001,
            kind: Kind::Device,
            gpu_id: gv100_id,
            instance: 0,
            cache_instance: Some(0),
            watchdog: crate::rmapi::providers::kernel_rc::Requests::default(),
            va_mode: 0,
            va_plain: false,
            ctxdma_flags: 0,
            ctxdma_offset: 0,
            ctxdma_limit: 0,
            is_notifier: false,
        })
        .unwrap();
    node.classes
        .insert_entry(Entry {
            client: 0xc1d0_0001,
            handle: 0x2001,
            parent: 0xc1d0_0001,
            kind: Kind::Device,
            gpu_id: gb203_id,
            instance: 1,
            cache_instance: Some(1),
            watchdog: crate::rmapi::providers::kernel_rc::Requests::default(),
            va_mode: 0,
            va_plain: false,
            ctxdma_flags: 0,
            ctxdma_offset: 0,
            ctxdma_limit: 0,
            is_notifier: false,
        })
        .unwrap();
    let mut ctrl_gv = [0u8; 32];
    ctrl_gv[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    ctrl_gv[4..8].copy_from_slice(&0x1001u32.to_le_bytes());
    assert_eq!(
        node.escape_target_gpu_id(0x2a, &ctrl_gv, &[]),
        Some(gv100_id)
    );
    let mut ctrl_gb = [0u8; 32];
    ctrl_gb[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    ctrl_gb[4..8].copy_from_slice(&0x2001u32.to_le_bytes());
    assert_eq!(
        node.escape_target_gpu_id(0x2a, &ctrl_gb, &[]),
        Some(gb203_id)
    );
    // Root / non-GPU object with gpu_id == 0 must resolve to None (never Some(0)).
    node.classes
        .insert_entry(Entry {
            client: 0xc1d0_0001,
            handle: 0x3001,
            parent: 0xc1d0_0001,
            kind: Kind::ConfidentialCompute,
            gpu_id: 0,
            instance: 0,
            cache_instance: None,
            watchdog: crate::rmapi::providers::kernel_rc::Requests::default(),
            va_mode: 0,
            va_plain: false,
            ctxdma_flags: 0,
            ctxdma_offset: 0,
            ctxdma_limit: 0,
            is_notifier: false,
        })
        .unwrap();
    let mut ctrl_root = [0u8; 32];
    ctrl_root[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    ctrl_root[4..8].copy_from_slice(&0x3001u32.to_le_bytes());
    assert_eq!(node.escape_target_gpu_id(0x2a, &ctrl_root, &[]), None);

    // NV_ESC_RM_ALLOC (0x2b) for NV01_DEVICE_0 (0x80) resolves per instance.
    let mut g0 = v100(0);
    g0.card.gpu_id = gv100_id;
    let mut g1 = v100(1);
    g1.card.gpu_id = gb203_id;
    g1.card.pci_info.bus = 1;
    node.gpus.add(g0).unwrap();
    node.gpus.add(g1).unwrap();
    let mut alloc_dev = [0u8; 16];
    alloc_dev[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    alloc_dev[4..8].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    alloc_dev[8..12].copy_from_slice(&0x4001u32.to_le_bytes());
    alloc_dev[12..16].copy_from_slice(&0x80u32.to_le_bytes());
    assert_eq!(
        node.escape_target_gpu_id(0x2b, &alloc_dev, &0u32.to_le_bytes()),
        Some(gv100_id)
    );
    assert_eq!(
        node.escape_target_gpu_id(0x2b, &alloc_dev, &1u32.to_le_bytes()),
        Some(gb203_id)
    );

    // NV_ESC_RM_FREE (0x29) and NV_ESC_RM_MAP_MEMORY_DMA (0x57) route strictly per GPU.
    let mut free_gb = [0u8; 12];
    free_gb[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    free_gb[4..8].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    free_gb[8..12].copy_from_slice(&0x2001u32.to_le_bytes());
    assert_eq!(
        node.escape_target_gpu_id(0x29, &free_gb, &[]),
        Some(gb203_id)
    );
    let mut map_gv = [0u8; 12];
    map_gv[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
    map_gv[4..8].copy_from_slice(&0x1001u32.to_le_bytes());
    assert_eq!(
        node.escape_target_gpu_id(0x57, &map_gv, &[]),
        Some(gv100_id)
    );
}

#[test]
fn vram_clamp_single_source_agrees_across_fb_info_v2_and_vid_heap_info() {
    use crate::mmu::vram::clamp_vram_bytes;
    use crate::rmapi::memory::VideoRegion;

    // Unlocked CMP 170HX (64 GiB detected) clamped safely to 40 GiB (40960 MiB) (#174).
    let detected = 64u64 << 30;
    let clamped = clamp_vram_bytes(detected, 40_960);
    assert_eq!(clamped, 40u64 << 30);

    let mut node = Box::new(Node::new());
    let mut gpu = v100(0);
    let gpu_id = gpu.card.gpu_id;
    let f = gpu.facts.as_mut().unwrap();
    f.bars = Some(PciBars {
        bar0: 0,
        bar0_size: 16 << 20,
        bar1: 0,
        bar1_size: 256 << 20,
        bar2: 0,
        bar2_size: 32 << 20,
    });
    // Reserve the standard 512 MiB top window below the clamped 40 GiB ceiling,
    // populating `vram_total_bytes` identically to `activate_runtime()`.
    let usable_video_bytes = clamped - 0x2000_0000;
    f.vram_total_bytes = clamped;
    f.video = Some(VideoRegion {
        base: 0,
        last: usable_video_bytes - 1,
    });
    assert_eq!(node.gpus.add(gpu), Ok(0));
    node.gpus.open(0).unwrap();

    let who = caller(0x7001, true, 1);
    let h_root = root(&mut node, &who);
    let (st_dev, h_dev) = alloc(&mut node, &who, h_root, 0x80, &device_block(h_root));
    assert_eq!(st_dev, status::OK.0);
    let (st_sub, h_sub) = alloc(&mut node, &who, h_dev, 0x2080, &[0u8; 4]);
    assert_eq!(st_sub, status::OK.0);

    // 1. NVOS32_FUNCTION_INFO (0x4a, func=5) must report exact clamped usable video region.
    let mut vid = [0u8; 0xb8];
    vid[0..4].copy_from_slice(&h_root.to_le_bytes());
    vid[4..8].copy_from_slice(&h_dev.to_le_bytes());
    vid[8..12].copy_from_slice(&5u32.to_le_bytes());
    let vid_call = Call {
        caller: who,
        escape: escape::RM_VID_HEAP_CONTROL,
        control_node: true,
    };
    let (rc, out) = escape_call(&mut node, &vid_call, &vid, &mut Vec::new());
    assert_eq!((rc, word(&out, 0x14)), (0, status::OK.0));
    let total = u64::from_le_bytes(out[0x18..0x20].try_into().unwrap());
    let free = u64::from_le_bytes(out[0x20..0x28].try_into().unwrap());
    let largest = u64::from_le_bytes(out[0x38..0x40].try_into().unwrap());
    assert_eq!(total, usable_video_bytes);
    assert_eq!(free, usable_video_bytes);
    assert_eq!(largest, usable_video_bytes);

    // 2. NV2080_CTRL_CMD_FB_GET_INFO_V2 (0x2080_1303) must agree on RAM_SIZE (0x08),
    //    HEAP_SIZE (0x09), and HEAP_FREE (0x16) derived from the same clamped video region.
    let mut fb = std::vec![0u8; 1028];
    fb[0..4].copy_from_slice(&3u32.to_le_bytes());
    for (i, idx) in [0x08u32, 0x09, 0x16].into_iter().enumerate() {
        fb[4 + i * 8..8 + i * 8].copy_from_slice(&idx.to_le_bytes());
    }
    let mut ctrl = [0u8; 0x20];
    ctrl[0..4].copy_from_slice(&h_root.to_le_bytes());
    ctrl[4..8].copy_from_slice(&h_sub.to_le_bytes());
    ctrl[8..12].copy_from_slice(&0x2080_1303u32.to_le_bytes());
    ctrl[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    ctrl[24..28].copy_from_slice(&(fb.len() as u32).to_le_bytes());
    let ctrl_call = Call {
        caller: who,
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let (rc, out) = escape_call(&mut node, &ctrl_call, &ctrl, &mut fb);
    assert_eq!((rc, word(&out, 28)), (0, status::OK.0));
    let expected_ram_kib = (clamped >> 10) as u32;
    let expected_heap_kib = (total >> 10) as u32;
    assert_eq!(
        u32::from_le_bytes(fb[8..12].try_into().unwrap()),
        expected_ram_kib
    );
    assert_eq!(
        u32::from_le_bytes(fb[16..20].try_into().unwrap()),
        expected_heap_kib
    );
    assert_eq!(
        u32::from_le_bytes(fb[24..28].try_into().unwrap()),
        (free >> 10) as u32
    );

    // 2b. Allocate 64 MiB of VRAM and confirm free memory drops identically across both
    //     NVOS32_FUNCTION_INFO and NV2080_CTRL_CMD_FB_GET_INFO_V2, then free it.
    let alloc_bytes = 64u64 << 20;
    let h_mem = 0x5000_0001u32;
    let mut alloc_req = [0u8; 0xb8];
    alloc_req[0x00..0x04].copy_from_slice(&h_root.to_le_bytes());
    alloc_req[0x04..0x08].copy_from_slice(&h_dev.to_le_bytes());
    alloc_req[0x08..0x0c].copy_from_slice(&2u32.to_le_bytes()); // ALLOC_SIZE
    alloc_req[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes()); // owner
    alloc_req[0x2c..0x30].copy_from_slice(&h_mem.to_le_bytes()); // hMemory
    alloc_req[0x34..0x38].copy_from_slice(&0x0000_4000u32.to_le_bytes()); // FLAG_HANDLE_PROVIDED
    alloc_req[0x58..0x60].copy_from_slice(&alloc_bytes.to_le_bytes());
    let (rc, alloc_out) = escape_call(&mut node, &vid_call, &alloc_req, &mut Vec::new());
    assert_eq!((rc, word(&alloc_out, 0x14)), (0, status::OK.0));

    let (rc, out_after) = escape_call(&mut node, &vid_call, &vid, &mut Vec::new());
    assert_eq!((rc, word(&out_after, 0x14)), (0, status::OK.0));
    let free_after = u64::from_le_bytes(out_after[0x20..0x28].try_into().unwrap());
    assert_eq!(free_after, usable_video_bytes - alloc_bytes);

    let mut fb_after = std::vec![0u8; 1028];
    fb_after[0..4].copy_from_slice(&3u32.to_le_bytes());
    for (i, idx) in [0x08u32, 0x09, 0x16].into_iter().enumerate() {
        fb_after[4 + i * 8..8 + i * 8].copy_from_slice(&idx.to_le_bytes());
    }
    let (rc, ctrl_out) = escape_call(&mut node, &ctrl_call, &ctrl, &mut fb_after);
    assert_eq!((rc, word(&ctrl_out, 28)), (0, status::OK.0));
    assert_eq!(
        u32::from_le_bytes(fb_after[16..20].try_into().unwrap()),
        expected_heap_kib
    );
    assert_eq!(
        u32::from_le_bytes(fb_after[24..28].try_into().unwrap()),
        (free_after >> 10) as u32
    );

    let mut free_req = [0u8; 0xb8];
    free_req[0x00..0x04].copy_from_slice(&h_root.to_le_bytes());
    free_req[0x04..0x08].copy_from_slice(&h_dev.to_le_bytes());
    free_req[0x08..0x0c].copy_from_slice(&3u32.to_le_bytes()); // FREE
    free_req[0x28..0x2c].copy_from_slice(&1u32.to_le_bytes()); // owner
    free_req[0x2c..0x30].copy_from_slice(&h_mem.to_le_bytes()); // hMemory
    free_req[0x30..0x34].copy_from_slice(&1u32.to_le_bytes()); // FREE_HANDLE_PROVIDED
    let (rc, free_out) = escape_call(&mut node, &vid_call, &free_req, &mut Vec::new());
    assert_eq!((rc, word(&free_out, 0x14)), (0, status::OK.0));

    // 3. Sub-1 GiB GV100 cap (e.g. 512 MiB total, 352 MiB user heap) must report exact
    //    effective RAM_SIZE / HEAP_SIZE / HEAP_FREE rather than falling back to BAR1/32 GiB.
    let small_total = 512u64 << 20;
    let small_heap = 352u64 << 20;
    let f2 = node.gpus.facts_mut(gpu_id).expect("gpu facts");
    f2.vram_total_bytes = small_total;
    f2.video = Some(VideoRegion {
        base: 0,
        last: small_heap - 1,
    });
    let mut fb_small = std::vec![0u8; 1028];
    fb_small[0..4].copy_from_slice(&3u32.to_le_bytes());
    for (i, idx) in [0x08u32, 0x09, 0x16].into_iter().enumerate() {
        fb_small[4 + i * 8..8 + i * 8].copy_from_slice(&idx.to_le_bytes());
    }
    let (rc, out) = escape_call(&mut node, &ctrl_call, &ctrl, &mut fb_small);
    assert_eq!((rc, word(&out, 28)), (0, status::OK.0));
    assert_eq!(
        u32::from_le_bytes(fb_small[8..12].try_into().unwrap()),
        (small_total >> 10) as u32
    );
    assert_eq!(
        u32::from_le_bytes(fb_small[16..20].try_into().unwrap()),
        (small_heap >> 10) as u32
    );
    assert_eq!(
        u32::from_le_bytes(fb_small[24..28].try_into().unwrap()),
        (small_heap >> 10) as u32
    );

    // 4. GSP-RM 0x2080_1303 reply patching caps RAM_SIZE (0x08) as well as HEAP_SIZE (0x09),
    //    LARGEST_FREE (0x12), and HEAP_FREE (0x16) on a 64 GiB card capped to 40 GiB.
    let mut gsp_fb = std::vec![0u8; 64];
    gsp_fb[0..4].copy_from_slice(&4u32.to_le_bytes());
    let gsp_phys_kib = ((64u64 << 30) >> 10) as u32;
    for (i, (idx, val)) in [
        (0x08u32, gsp_phys_kib),
        (0x09, gsp_phys_kib - 0x4_0000),
        (0x12, gsp_phys_kib - 0x4_0000),
        (0x16, gsp_phys_kib - 0x4_0000),
    ]
    .into_iter()
    .enumerate()
    {
        gsp_fb[4 + i * 8..8 + i * 8].copy_from_slice(&idx.to_le_bytes());
        gsp_fb[8 + i * 8..12 + i * 8].copy_from_slice(&val.to_le_bytes());
    }
    let gsp_heap = (40u64 << 30) - (512u64 << 20);
    let gsp_free = gsp_heap - (1u64 << 30);
    let gsp_largest = gsp_free - (256u64 << 20);
    patch_fb_info_v2_gsp_reply(&mut gsp_fb, 40u64 << 30, gsp_heap, gsp_free, gsp_largest);
    assert_eq!(
        u32::from_le_bytes(gsp_fb[8..12].try_into().unwrap()),
        ((40u64 << 30) >> 10) as u32
    );
    assert_eq!(
        u32::from_le_bytes(gsp_fb[16..20].try_into().unwrap()),
        (gsp_heap >> 10) as u32
    );
    assert_eq!(
        u32::from_le_bytes(gsp_fb[24..28].try_into().unwrap()),
        (gsp_largest >> 10) as u32
    );
    assert_eq!(
        u32::from_le_bytes(gsp_fb[32..36].try_into().unwrap()),
        (gsp_free >> 10) as u32
    );

    // 7. Oversized vram_limit_mb (40960 MiB) on a 12 GiB GPU must bound vram_limit_bytes by
    //    physical framebuffer size (12 GiB), neither inflating a zero firmware RAM_SIZE past
    //    12 GiB nor lowering a valid 12 GiB firmware RAM_SIZE to the smaller client heap.
    let phys_fb_12g = 12u64 << 30;
    let heap_base_12g = 2u64 << 20;
    let natural_last_12g = phys_fb_12g - (512u64 << 20) - 1;
    let phys_client_12g = natural_last_12g - heap_base_12g + 1;
    let bounded_limit = crate::mmu::vram::effective_vram_limit_bytes(phys_fb_12g, 40_960);
    assert_eq!(bounded_limit, phys_fb_12g);
    let mut gsp_zero_ram = [0u8; 4 + 8];
    gsp_zero_ram[0..4].copy_from_slice(&1u32.to_le_bytes());
    gsp_zero_ram[4..8].copy_from_slice(&0x08u32.to_le_bytes()); // RAM_SIZE = 0 from FW
    patch_fb_info_v2_gsp_reply(
        &mut gsp_zero_ram,
        bounded_limit,
        phys_client_12g,
        phys_client_12g,
        phys_client_12g,
    );
    let reported_kib = u32::from_le_bytes(gsp_zero_ram[8..12].try_into().unwrap());
    assert_eq!(reported_kib, (phys_fb_12g >> 10) as u32);
    assert!(u64::from(reported_kib) << 10 <= phys_fb_12g);

    // Valid 12 GiB firmware RAM_SIZE must remain 12 GiB (not lowered to 11774 MiB client heap).
    let mut gsp_valid_ram = [0u8; 4 + 8];
    gsp_valid_ram[0..4].copy_from_slice(&1u32.to_le_bytes());
    gsp_valid_ram[4..8].copy_from_slice(&0x08u32.to_le_bytes());
    gsp_valid_ram[8..12].copy_from_slice(&((phys_fb_12g >> 10) as u32).to_le_bytes());
    patch_fb_info_v2_gsp_reply(
        &mut gsp_valid_ram,
        bounded_limit,
        phys_client_12g,
        phys_client_12g,
        phys_client_12g,
    );
    assert_eq!(
        u32::from_le_bytes(gsp_valid_ram[8..12].try_into().unwrap()),
        (phys_fb_12g >> 10) as u32
    );
}

#[test]
fn failsafe_unknown_temperature_and_gp100_default_clocks_match_issue_141() {
    use crate::rmapi::nvml_ctrl;
    // 1. Newly constructed GpuFacts must NOT fabricate a plausible healthy temperature (30/35 C):
    //    temp_celsius starts at 0 (unknown) so fan daemons fail safe until live 0x20400 succeeds.
    let gp100 = GpuFacts::new(0x1300_00a1, 0x15f8_10de, 0x118f_10de, 0xa1);
    assert_eq!(gp100.temp_celsius, 0);
    // GP100 (Tesla P100) stock defaults: 715.5 MHz HBM2, 1189.5 MHz base / 1328 MHz boost.
    assert_eq!(gp100.live_mclk_khz, 715_500);
    assert_eq!(gp100.live_gpc_khz, 1_189_500);
    assert_eq!(
        GpuFacts::arch_clock_defaults(0x1300_00a1),
        (1_189_500, 1_328_000, 715_500)
    );
    // GV100 (Tesla V100) preserves 1290 / 1530 / 877.5 MHz.
    assert_eq!(
        GpuFacts::arch_clock_defaults(0x1400_00a1),
        (1_290_000, 1_530_000, 877_500)
    );
    // GV11B (Xavier) no longer falls back to the V100 defaults.
    assert_ne!(
        GpuFacts::arch_clock_defaults(0x15b0_00a2),
        GpuFacts::arch_clock_defaults(0x1400_00a1)
    );

    // 2. thermal_channel_status fails closed with NOT_SUPPORTED when temp_celsius == 0.
    let mut tchs = [0u8; 1832];
    tchs[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::thermal_channel_status(0, &mut tchs),
        status::NOT_SUPPORTED
    );
    assert_eq!(nvml_ctrl::thermal_channel_status(42, &mut tchs), status::OK);

    // 3. thermal_system_execute_v2 leaves temp-read opcode unexecuted when temp_celsius == 0,
    //    and succeeds once a valid live reading arrives.
    let mut therm = [0u8; 1432];
    therm[0..4].copy_from_slice(&1u32.to_le_bytes());
    therm[8..12].copy_from_slice(&0x2cu32.to_le_bytes());
    therm[20..24].copy_from_slice(&1u32.to_le_bytes());
    therm[32..36].copy_from_slice(&0x1500u32.to_le_bytes()); // GET_THERMAL_SENSOR_TEMP
    assert_eq!(
        nvml_ctrl::thermal_system_execute_v2(0, &mut therm),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(therm[16..20].try_into().unwrap()), 0); // ok_count == 0
    assert_eq!(u32::from_le_bytes(therm[28..32].try_into().unwrap()), 0); // executed == 0
    assert_eq!(
        u32::from_le_bytes(therm[24..28].try_into().unwrap()),
        status::NOT_SUPPORTED.0
    );

    therm[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        nvml_ctrl::thermal_system_execute_v2(42, &mut therm),
        status::OK
    );
    assert_eq!(u32::from_le_bytes(therm[16..20].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(therm[40..44].try_into().unwrap()), 42);
}

#[test]
fn oem_board_info_ctrl_returns_live_inforom_obd_when_present() {
    let mut node = Node::new();
    node.gpus.add(v100(0)).unwrap();
    node.gpus.open(0).unwrap();
    let who = caller(1, true, 1);

    let alloc = |node: &mut Node, parent: u32, class: u32, p: &[u8]| -> (u32, u32) {
        let mut req = [0u8; 0x30];
        req[0..4].copy_from_slice(&parent.to_le_bytes());
        req[4..8].copy_from_slice(&parent.to_le_bytes());
        req[12..16].copy_from_slice(&class.to_le_bytes());
        if !p.is_empty() {
            req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
            req[24..28].copy_from_slice(&(p.len() as u32).to_le_bytes());
        }
        let call = Call {
            caller: who,
            escape: escape::RM_ALLOC,
            control_node: true,
        };
        let mut vec = p.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut vec);
        assert_eq!(rc, 0);
        (word(&top, 40), word(&top, 8))
    };

    let (res, h_client) = alloc(&mut node, 0, 0x41, &[]);
    assert_eq!(res, 0);
    let mut dev_p = [0u8; 0x28];
    dev_p[0..4].copy_from_slice(&0u32.to_le_bytes());
    let (res, h_dev) = alloc(&mut node, h_client, CLASS_DEVICE, &dev_p);
    assert_eq!(res, 0);
    let mut sub_req = [0u8; 0x30];
    sub_req[0..4].copy_from_slice(&h_client.to_le_bytes());
    sub_req[4..8].copy_from_slice(&h_dev.to_le_bytes());
    sub_req[12..16].copy_from_slice(&CLASS_SUBDEVICE.to_le_bytes());
    sub_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    sub_req[24..28].copy_from_slice(&4u32.to_le_bytes());
    let sub_call = Call {
        caller: who,
        escape: escape::RM_ALLOC,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &sub_call, &sub_req, &mut Vec::from([0u8; 4]));
    assert_eq!((rc, word(&top, 40)), (0, 0));
    let h_sub = word(&top, 8);

    let ctrl = |node: &mut Node, cmd: u32, buf: &mut [u8]| -> u32 {
        let mut req = [0u8; 0x20];
        req[0..4].copy_from_slice(&h_client.to_le_bytes());
        req[4..8].copy_from_slice(&h_sub.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        req[24..28].copy_from_slice(&(buf.len() as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let mut vec = buf.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut vec);
        assert_eq!(rc, 0);
        buf.copy_from_slice(&vec);
        word(&top, 28)
    };

    // Without InfoROM OBD: returns NOT_SUPPORTED.
    let mut oem = [0xaau8; 136];
    let st = ctrl(&mut node, 0x2080_013f, &mut oem);
    assert_eq!(st, status::NOT_SUPPORTED.0);
    assert!(oem.iter().all(|&b| b == 0));

    // Populate live InfoROM OBD and re-query: must return OK with OBD fields.
    let mut ir = crate::gpu::inforom_spi::LiveInfoRom::empty();
    ir.valid = true;
    let mut obd = crate::gpu::vbios_devinit::InfoRomObd {
        header: crate::gpu::vbios_devinit::InfoRomObjectHeader {
            object_type: *b"OBD",
            version: 1,
            subversion: 1,
            size: 128,
            checksum: 0,
        },
        build_date: 0x2019_0102,
        marketing_name: [0; 24],
        serial_number: [0; 16],
        part_number: [0; 20],
    };
    obd.marketing_name[..14].copy_from_slice(b"V100-SXM2-32GB");
    obd.serial_number[..10].copy_from_slice(b"0322718017");
    obd.part_number[..13].copy_from_slice(b"699-2G503-020");
    ir.obd = Some(obd);
    node.gpus
        .facts_mut(0xb300)
        .unwrap()
        .props
        .apply_inforom(&ir);

    let mut oem_live = [0u8; 136];
    let st_live = ctrl(&mut node, 0x2080_013f, &mut oem_live);
    assert_eq!(st_live, status::OK.0);
    assert_eq!(word(&oem_live, 0x00), 0x2019_0102);
    assert_eq!(&oem_live[0x04..0x12], b"V100-SXM2-32GB");
    assert_eq!(&oem_live[0x1c..0x26], b"0322718017");
    assert_eq!(&oem_live[0x44..0x51], b"699-2G503-020");

    // A later rescan with valid InfoROM but no OBD object must clear cached OBD fields
    // (and after GPU control cache flush on re-activation, 0x2080_013f returns NOT_SUPPORTED).
    let mut ir_no_obd = crate::gpu::inforom_spi::LiveInfoRom::empty();
    ir_no_obd.valid = true;
    node.gpus
        .facts_mut(0xb300)
        .unwrap()
        .props
        .apply_inforom(&ir_no_obd);
    if let Some(instance) = node.gpus.instance_of(0xb300) {
        node.cache.flush(instance as u8);
    }
    let mut oem_no_obd = [0xbbu8; 136];
    let st_no_obd = ctrl(&mut node, 0x2080_013f, &mut oem_no_obd);
    assert_eq!(st_no_obd, status::NOT_SUPPORTED.0);
    assert!(oem_no_obd.iter().all(|&b| b == 0));

    // Re-populate OBD, then rescan with an invalid snapshot: must clear all cached InfoROM state.
    node.gpus
        .facts_mut(0xb300)
        .unwrap()
        .props
        .apply_inforom(&ir);
    let mut oem_repop = [0u8; 136];
    assert_eq!(ctrl(&mut node, 0x2080_013f, &mut oem_repop), status::OK.0);
    let ir_invalid = crate::gpu::inforom_spi::LiveInfoRom::empty();
    node.gpus
        .facts_mut(0xb300)
        .unwrap()
        .props
        .apply_inforom(&ir_invalid);
    if let Some(instance) = node.gpus.instance_of(0xb300) {
        node.cache.flush(instance as u8);
    }
    let mut oem_invalid = [0xccu8; 136];
    let st_invalid = ctrl(&mut node, 0x2080_013f, &mut oem_invalid);
    assert_eq!(st_invalid, status::NOT_SUPPORTED.0);
    assert!(oem_invalid.iter().all(|&b| b == 0));
    let props = &node.gpus.facts_mut(0xb300).unwrap().props;
    assert!(!props.inforom_valid);
    assert!(!props.inforom_obd_valid);
    assert_eq!(props.inforom_build_date, 0);
}

#[test]
fn populate_inforom_from_prom_feeds_oem_board_info_control() {
    // Production PROM-scan path: build a checksummed PCI ROM + InfoROM ROM/IMG/OBD image,
    // run `GpuProps::populate_inforom_from_prom` on a fresh GPU before any control dispatches,
    // and verify `0x2080_013f` returns the newly scanned live OBD fields.
    use crate::gpu::inforom_spi::{InfoRomScanScratch, NV_PROM_DATA_BASE};
    use crate::gpu::registers::RegisterIo;
    use crate::gpu::vbios_devinit::inforom_calculate_checksum;
    use nv_rs_abi::NvStatus;

    let mut rom = [0u8; 2048];
    rom[0] = 0x55;
    rom[1] = 0xaa;
    rom[0x18] = 0x1c;
    rom[0x1c..0x20].copy_from_slice(b"PCIR");
    rom[0x2c..0x2e].copy_from_slice(&1u16.to_le_bytes()); // 1 * 512B PCI image
    rom[0x31] = 0x80; // last PCI ROM image

    let finalize = |buf: &mut [u8], tag: &[u8; 3], ver: u8, sub: u8| {
        buf[0..3].copy_from_slice(tag);
        buf[3] = ver;
        buf[4] = sub;
        let sz = buf.len() as u16;
        buf[5..7].copy_from_slice(&sz.to_le_bytes());
        buf[7] = 0;
        buf[7] = inforom_calculate_checksum(buf);
    };

    // v1.00 ROM directory at 0x200 (0x40 bytes; entries start at +0x0e).
    let dir_off = 0x200usize;
    let dir_sz = 0x40usize;
    rom[dir_off + 0x0e..dir_off + 0x11].copy_from_slice(b"IMG");
    rom[dir_off + 0x11..dir_off + 0x13].copy_from_slice(&0x80u16.to_le_bytes());
    rom[dir_off + 0x13..dir_off + 0x16].copy_from_slice(b"OBD");
    rom[dir_off + 0x16..dir_off + 0x18].copy_from_slice(&0x100u16.to_le_bytes());
    finalize(&mut rom[dir_off..dir_off + dir_sz], b"ROM", 1, 0);

    let img_off = dir_off + 0x80;
    rom[img_off + 8..img_off + 23].copy_from_slice(b"G503.0203.00.04");
    finalize(&mut rom[img_off..img_off + 32], b"IMG", 1, 0);

    let obd_off = dir_off + 0x100;
    rom[obd_off + 8..obd_off + 12].copy_from_slice(&0x2020_0514u32.to_le_bytes());
    rom[obd_off + 12..obd_off + 26].copy_from_slice(b"V100-SXM2-16GB");
    rom[obd_off + 36..obd_off + 46].copy_from_slice(b"0421019001");
    rom[obd_off + 52..obd_off + 65].copy_from_slice(b"699-2G503-020");
    finalize(&mut rom[obd_off..obd_off + 128], b"OBD", 1, 1);

    struct PromIo<'a>(&'a [u8]);
    impl RegisterIo for PromIo<'_> {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            let off = offset as usize;
            if off >= NV_PROM_DATA_BASE && off + 4 <= NV_PROM_DATA_BASE + self.0.len() {
                let rel = off - NV_PROM_DATA_BASE;
                Ok(u32::from_le_bytes([
                    self.0[rel],
                    self.0[rel + 1],
                    self.0[rel + 2],
                    self.0[rel + 3],
                ]))
            } else {
                Ok(0xffff_ffff)
            }
        }
        fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
            Err(NvStatus(0x56))
        }
    }

    let mut node = Node::new();
    node.gpus.add(v100(0)).unwrap();
    node.gpus.open(0).unwrap();
    let mut prom = PromIo(&rom);
    let mut scratch = InfoRomScanScratch::new();
    node.gpus
        .facts_mut(0xb300)
        .unwrap()
        .props
        .populate_inforom_from_prom(&mut prom, &mut scratch);

    let who = caller(1, true, 1);
    let alloc = |node: &mut Node, parent: u32, class: u32, p: &[u8]| -> (u32, u32) {
        let mut req = [0u8; 0x30];
        req[0..4].copy_from_slice(&parent.to_le_bytes());
        req[4..8].copy_from_slice(&parent.to_le_bytes());
        req[12..16].copy_from_slice(&class.to_le_bytes());
        if !p.is_empty() {
            req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
            req[24..28].copy_from_slice(&(p.len() as u32).to_le_bytes());
        }
        let call = Call {
            caller: who,
            escape: escape::RM_ALLOC,
            control_node: true,
        };
        let mut vec = p.to_vec();
        let (rc, top) = escape_call(node, &call, &req, &mut vec);
        assert_eq!(rc, 0);
        (word(&top, 40), word(&top, 8))
    };
    let (res, h_client) = alloc(&mut node, 0, 0x41, &[]);
    assert_eq!(res, 0);
    let mut dev_p = [0u8; 0x28];
    dev_p[0..4].copy_from_slice(&0u32.to_le_bytes());
    let (res, h_dev) = alloc(&mut node, h_client, CLASS_DEVICE, &dev_p);
    assert_eq!(res, 0);
    let mut sub_req = [0u8; 0x30];
    sub_req[0..4].copy_from_slice(&h_client.to_le_bytes());
    sub_req[4..8].copy_from_slice(&h_dev.to_le_bytes());
    sub_req[12..16].copy_from_slice(&CLASS_SUBDEVICE.to_le_bytes());
    sub_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    sub_req[24..28].copy_from_slice(&4u32.to_le_bytes());
    let (rc, top) = escape_call(
        &mut node,
        &Call {
            caller: who,
            escape: escape::RM_ALLOC,
            control_node: true,
        },
        &sub_req,
        &mut Vec::from([0u8; 4]),
    );
    assert_eq!((rc, word(&top, 40)), (0, 0));
    let h_sub = word(&top, 8);

    let mut req = [0u8; 0x20];
    req[0..4].copy_from_slice(&h_client.to_le_bytes());
    req[4..8].copy_from_slice(&h_sub.to_le_bytes());
    req[8..12].copy_from_slice(&0x2080_013fu32.to_le_bytes());
    req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    req[24..28].copy_from_slice(&136u32.to_le_bytes());
    let mut oem_prom = Vec::from([0u8; 136]);
    let (rc, top) = escape_call(
        &mut node,
        &Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &req,
        &mut oem_prom,
    );
    assert_eq!(rc, 0);
    assert_eq!(word(&top, 28), status::OK.0);
    assert_eq!(word(&oem_prom, 0x00), 0x2020_0514);
    assert_eq!(&oem_prom[0x04..0x12], b"V100-SXM2-16GB");
    assert_eq!(&oem_prom[0x1c..0x26], b"0421019001");
    assert_eq!(&oem_prom[0x44..0x51], b"699-2G503-020");
}

/// A GTX 1660 SUPER (TU116, PMC_BOOT_0 0x168000a1), run by GSP-RM on the split-RM path.
fn tu116(minor: u32) -> Gpu {
    let mut gpu = v100(minor);
    gpu.card.pci_info.device_id = 0x21c4;
    gpu.facts = Some(GpuFacts::new(0x1680_00a1, 0x21c4_10de, 0x21c4_10de, 0xa1));
    gpu
}

/// CUDA's object sequence on a Turing GPU: the channel group, context share, channel, compute and copy objects live
/// in GSP-RM, so nvdriver's own server keeps a placeholder for each handle (the kernel's gsp_route.rs makes the
/// GSP-RM object). A group that falls through to the native constructor, which has no engine on a GSP-RM GPU, is
/// NV_ERR_NOT_SUPPORTED: the "RM_ALLOC class=0xa06c status=0x56" a TU116 gave on hardware before its classes were
/// placeholders.
#[test]
fn turing_gsp_objects_get_placeholders_and_other_gpus_keep_their_constructors() {
    let who = caller(0, false, 1);
    let devices = |gpu: Gpu| {
        let mut node = Box::new(Node::new());
        node.gpus.add(gpu).unwrap();
        node.gpu_open(0).unwrap();
        let client = root(&mut node, &who);
        let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &device_block(client));
        assert_eq!(st, 0);
        let (st, _subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
        assert_eq!(st, 0);
        (node, device)
    };
    let zeros = [0u8; 0x200];
    // NV0005_ALLOC_PARAMETERS of an event on an object of the caller's own client (hParentClient)
    let mut event_params = [0u8; 0x200];
    event_params[0..4].copy_from_slice(&0xc1d0_0000u32.to_le_bytes());

    let (mut node, device) = devices(tu116(0));
    assert!(node
        .gpus
        .facts_mut(0xb300)
        .is_some_and(|f| f.is_gsp_rm() && !f.is_ga10x()));
    let (st, group) = alloc(&mut node, &who, device, 0xa06c, &zeros);
    assert_eq!(st, 0, "KEPLER_CHANNEL_GROUP_A on a TU116");
    let (st, _share) = alloc(&mut node, &who, group, 0x9067, &zeros);
    assert_eq!(st, 0, "FERMI_CONTEXT_SHARE_A");
    let (st, channel) = alloc(&mut node, &who, group, 0xc46f, &zeros);
    assert_eq!(st, 0, "TURING_CHANNEL_GPFIFO_A");
    for class in [0xc5c0u32, 0xc5b5, 0xc597] {
        let (st, _) = alloc(&mut node, &who, channel, class, &zeros);
        assert_eq!(st, 0, "class {class:#x} under a Turing channel");
    }
    // each is a plain child (`Kind::BinaryApi`): nothing of the native channel table is behind the handles
    for handle in [group, channel] {
        assert!(node
            .classes
            .find(0xc1d0_0000, handle)
            .is_some_and(|e| e.kind == Kind::BinaryApi));
    }
    // an event below a GSP-RM object is GSP-RM's too (gsp_route.rs forwards it): a placeholder, as on a GA102
    let (st, event) = alloc(&mut node, &who, channel, 0x79, &event_params);
    assert_eq!(st, 0, "NV01_EVENT_OS_EVENT under a Turing channel");
    assert!(node
        .classes
        .find(0xc1d0_0000, event)
        .is_some_and(|e| e.kind == Kind::BinaryApi));
    // the usermode window stays the kernel side's own register window (NV_VIRTUAL_FUNCTION + 0x30000)
    let (st, _) = alloc(&mut node, &who, device, 0xc461, &zeros);
    assert_ne!(st, status::NOT_SUPPORTED.0);

    // a GV100 keeps its own constructor: with no engine behind the test node the group is NOT_SUPPORTED, which is
    // what a Turing got before
    let (mut node, device) = devices(v100(0));
    assert!(node
        .gpus
        .facts_mut(0xb300)
        .is_some_and(|f| !f.is_gsp_rm() && !f.is_ga10x()));
    assert_eq!(
        alloc(&mut node, &who, device, 0xa06c, &zeros).0,
        status::NOT_SUPPORTED.0
    );

    // a GA102: its group, channel and events are placeholders as before
    let mut ga102 = v100(0);
    ga102.facts = Some(GpuFacts::new(0x1720_00a1, 0x2204_10de, 0x2204_10de, 0xa1));
    let (mut node, device) = devices(ga102);
    assert!(node
        .gpus
        .facts_mut(0xb300)
        .is_some_and(|f| f.is_ga10x() && f.is_gsp_rm()));
    let (st, group) = alloc(&mut node, &who, device, 0xa06c, &zeros);
    assert_eq!(st, 0);
    let (st, channel) = alloc(&mut node, &who, group, 0xc56f, &zeros);
    assert_eq!(st, 0);
    assert!(node
        .classes
        .find(0xc1d0_0000, channel)
        .is_some_and(|e| e.kind == Kind::BinaryApi));
    let (st, event) = alloc(&mut node, &who, channel, 0x79, &event_params);
    assert_eq!(st, 0);
    assert!(node
        .classes
        .find(0xc1d0_0000, event)
        .is_some_and(|e| e.kind == Kind::BinaryApi));
}

#[test]
fn r620_resized_controls_execute_cleanly_on_gv100() {
    let mut node = Box::new(Node::new());
    let mut g = v100(0);
    if let Some(f) = g.facts.as_mut() {
        f.gr_fs = Some(GrFloorsweeping {
            gpc_mask: 0x3f,                                        // 6 GPCs
            tpc_masks: [0x7f, 0x7f, 0x7f, 0x7f, 0x3f, 0x3f, 0, 0], // 40 TPCs -> 80 SMs
        });
    }
    node.gpus.add(g).unwrap();
    node.gpu_open(0).unwrap();
    let who = caller(0, true, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(st, 0);
    let (st, subdev) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(st, 0);

    let run_ctrl = |node: &mut Node, obj: u32, cmd: u32, params: &mut Vec<u8>| -> u32 {
        let mut req = [0u8; 32];
        req[0..4].copy_from_slice(&client.to_le_bytes());
        req[4..8].copy_from_slice(&obj.to_le_bytes());
        req[8..12].copy_from_slice(&cmd.to_le_bytes());
        if !params.is_empty() {
            req[16..24].copy_from_slice(&0x2000u64.to_le_bytes());
        }
        req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
        let call = Call {
            caller: who,
            escape: escape::RM_CONTROL,
            control_node: true,
        };
        let (rc, top) = escape_call(node, &call, &req, params);
        assert_eq!(rc, 0);
        word(&top, 28)
    };

    // 1. 0x0000_3d0f (R620 NV0000_CTRL_CMD_OS_UNIX_MEMACCT_GET_IMPL, 4 bytes) -> NV_OK
    //    and explicitly writes `impl = 0` (`NONE`), even when caller pre-fills 0xffffffff.
    let mut p3d0f = std::vec![0u8; 4];
    assert_eq!(run_ctrl(&mut node, client, 0x0000_3d0f, &mut p3d0f), 0);
    assert_eq!(word(&p3d0f, 0), 0);
    let mut p3d0f_sentinel = std::vec![0xffu8; 4];
    assert_eq!(
        run_ctrl(&mut node, client, 0x0000_3d0f, &mut p3d0f_sentinel),
        0
    );
    assert_eq!(word(&p3d0f_sentinel, 0), 0);

    // 2. 0x2080_0110 (NV2080_CTRL_CMD_GPU_GET_NAME_STRING): 68 B (R620) & 132 B (580).
    let mut name620 = std::vec![0u8; 68];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_NAME_STRING, &mut name620),
        0
    );
    assert!(name620[4..].starts_with(b"Tesla V100-SXM2-32GB\0"));
    let mut name620_u16 = std::vec![0u8; 68];
    name620_u16[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_NAME_STRING, &mut name620_u16),
        0
    );
    assert_eq!(name620_u16[4], b'T');
    assert_eq!(name620_u16[5], 0);
    assert_eq!(name620_u16[66], 0);
    assert_eq!(name620_u16[67], 0);

    let mut name580 = std::vec![0u8; 132];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_NAME_STRING, &mut name580),
        0
    );
    assert!(name580[4..].starts_with(b"Tesla V100-SXM2-32GB\0"));

    // 3. 0x2080_0102 (NV2080_CTRL_CMD_GPU_GET_INFO_V2): 588 B accepts 73 entries; 564 B caps at 70.
    let mut info620 = std::vec![0u8; 588];
    info620[0..4].copy_from_slice(&73u32.to_le_bytes());
    for i in 0..73usize {
        info620[4 + 8 * i..8 + 8 * i].copy_from_slice(&0x11u32.to_le_bytes());
    }
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_INFO_V2, &mut info620),
        0
    );
    assert_eq!(word(&info620, 8 + 8 * 72), 1);

    info620[0..4].copy_from_slice(&74u32.to_le_bytes());
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_INFO_V2, &mut info620),
        status::INVALID_ARGUMENT.0
    );

    let mut info580 = std::vec![0u8; 564];
    info580[0..4].copy_from_slice(&71u32.to_le_bytes());
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GPU_INFO_V2, &mut info580),
        status::INVALID_ARGUMENT.0
    );

    // 4. 0x2080_121b (NV2080_CTRL_CMD_GR_GET_GLOBAL_SM_ORDER): 9,240 B (0x2400) vs 10,264 B (0x2800).
    let mut sm580 = std::vec![0u8; 9240];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GR_GLOBAL_SM_ORDER, &mut sm580),
        0
    );
    assert_eq!(u16::from_le_bytes([sm580[0x2400], sm580[0x2401]]), 80);
    assert_eq!(u16::from_le_bytes([sm580[0x2402], sm580[0x2403]]), 40);

    let mut sm620 = std::vec![0u8; 10_264];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_GR_GLOBAL_SM_ORDER, &mut sm620),
        0
    );
    assert_eq!(u16::from_le_bytes([sm620[0x2800], sm620[0x2801]]), 80);
    assert_eq!(u16::from_le_bytes([sm620[0x2802], sm620[0x2803]]), 40);
    // Entry 1 starts at stride 20 (not 18) on R620: gpc=0, tpc=0, sm_in_tpc=1.
    assert_eq!(u16::from_le_bytes([sm620[20 + 4], sm620[20 + 5]]), 1);

    // 5. Larger R620 resized subdevice controls execute cleanly without truncation or panic.
    let mut p_a612 = std::vec![0u8; 54_352];
    assert_eq!(
        run_ctrl(
            &mut node,
            subdev,
            CMD_PMGR_PWR_MONITOR_GET_INFO,
            &mut p_a612
        ),
        0
    );
    let mut p_a618 = std::vec![0u8; 20_512];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_PMGR_PWR_POLICY_GET_INFO, &mut p_a618),
        0
    );
    let mut p_3002 = std::vec![0u8; 27_704];
    assert_eq!(
        run_ctrl(&mut node, subdev, CMD_NVLINK_STATUS, &mut p_3002),
        0
    );
    let mut p_852e = std::vec![0u8; 1_432];
    assert_eq!(run_ctrl(&mut node, subdev, 0x2080_852e, &mut p_852e), 0);
}

fn gsp_gpu(minor: u32, gpu_id: u32, device_id: u16, boot0: u32) -> Gpu {
    let pci_id = u32::from(device_id) << 16 | 0x10de;
    Gpu {
        card: CardInfo {
            valid: 0,
            pci_info: PciInfo {
                domain: 0,
                bus: (gpu_id >> 8) as u8,
                slot: 0,
                function: 0,
                vendor_id: 0x10de,
                device_id,
            },
            gpu_id,
            interrupt_line: 0xd3,
            reg_address: 0xa900_0000,
            reg_size: 0x100_0000,
            fb_address: 0x3870_0000_0000,
            fb_size: 0x6_0000_0000,
            minor_number: minor,
            dev_name: [0; 10],
        },
        extra: 0,
        excluded: false,
        attached: None,
        facts: Some(GpuFacts::new(boot0, pci_id, pci_id, 0xa1)),
        opens: 0,
    }
}

#[test]
fn gsp_rm_uses_gsp_rm_arch_detection() {
    // Pre-GSP architectures (Maxwell through Volta, arch 0x110..=0x140): false.
    for &(boot0, expected_arch) in &[
        (0x1170_00a1u32, 0x110u32), // Maxwell1 (GM107)
        (0x1200_00a1, 0x120),       // Maxwell2 (GM200)
        (0x1300_00a1, 0x130),       // Pascal (GP100)
        (0x1400_00a1, 0x140),       // Volta (GV100)
    ] {
        let facts = GpuFacts::new(boot0, 0x1db5_10de, 0x1249_10de, 0xa1);
        assert_eq!(facts.arch()[0], expected_arch, "boot0={boot0:#x}");
        assert!(!facts.uses_gsp_rm(), "boot0={boot0:#x} should be pre-GSP");
    }

    // GSP-RM architectures (Turing through Rubin, arch 0x160..=0x1c0): true.
    for &(boot0, expected_arch) in &[
        (0x1620_00a1u32, 0x160u32), // Turing (TU102)
        (0x1720_00a1, 0x170),       // Ampere (GA102)
        (0x1800_00a1, 0x180),       // Hopper (GH100)
        (0x1920_00a1, 0x190),       // Ada (AD102)
        (0x1a00_00a1, 0x1a0),       // Blackwell (GB100)
        (0x1b20_00a1, 0x1b0),       // Blackwell (GB202)
        (0x1c00_00a1, 0x1c0),       // Rubin (GR100)
    ] {
        let facts = GpuFacts::new(boot0, 0x2684_10de, 0x2684_10de, 0xa1);
        assert_eq!(facts.arch()[0], expected_arch, "boot0={boot0:#x}");
        assert!(facts.uses_gsp_rm(), "boot0={boot0:#x} should use GSP-RM");
    }
}

#[test]
fn gsp_rm_desktop_classes_and_bar0_windows_allocate_cleanly() {
    use super::memory::Backing;

    // 1. Ampere GA102 (boot0 = 0x1720_00a1): 3D (0xc797), 2D (0x902d), I2M (0xa140),
    //    Display (0x0073, 0xc670, 0xc67d, 0xc67e), DispSfUser (0xc671 -> BAR0 0x6f0000),
    //    SemaphoreSurface (0x00da), MemoryExport (0x00e0), Hopper usermode (0xc661 -> BAR0 0x010000).
    {
        let mut node = Box::new(Node::new());
        node.gpus
            .add(gsp_gpu(0, 0x0100, 0x2204, 0x1720_00a1))
            .unwrap();
        node.gpu_open(0).unwrap();
        let who = caller(0, true, 1);
        let client = root(&mut node, &who);
        let block = device_block(client);
        let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
        assert_eq!(st, 0);
        let (st, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
        assert_eq!(st, 0);

        let (st, ch_group) = alloc(&mut node, &who, device, 0xa06c, &[0; 20]);
        assert_eq!(st, 0);
        let (st, channel) = alloc(&mut node, &who, ch_group, 0xc56f, &[0; 368]);
        assert_eq!(st, 0);

        // 3D (Ampere), 2D, and I2M engine classes on the channel.
        assert_eq!(alloc(&mut node, &who, channel, 0xc797, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0x902d, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0xa140, &[0; 16]).0, 0);

        // Display common, NvDisplay (0xc670), Core (0xc67d), and Window (0xc67e) channels.
        assert_eq!(alloc(&mut node, &who, device, 0x0073, &[]).0, 0);
        let (st, disp) = alloc(&mut node, &who, device, 0xc670, &[]);
        assert_eq!(st, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc67d, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc67e, &[0; 40]).0, 0);

        // DispSfUser (0xc671) maps BAR0 0x6f0000 (4 KiB, `kdispGetDisplaySfUserBaseAndSize_v03_00`).
        let (st, sf_user) = alloc(&mut node, &who, subdevice, 0xc671, &[]);
        assert_eq!(st, 0);
        let sf_mem = node.classes.memory.find(client, sf_user).expect("0xc671");
        assert_eq!(
            sf_mem.backing,
            Backing::Register {
                offset: 0x6f_0000,
                bytes: 0x1000,
                write_only: false,
                bar1: false,
            }
        );

        // SemaphoreSurface (0x00da) under subdevice and MemoryExport (0x00e0) under client.
        assert_eq!(
            alloc(
                &mut node,
                &who,
                subdevice,
                CLASS_SEMAPHORE_SURFACE,
                &[0; 16]
            )
            .0,
            0
        );
        assert_eq!(alloc(&mut node, &who, client, 0x00e0, &[0; 244]).0, 0);

        // Hopper usermode (0xc661) maps BAR0 0xbb0000 (64 KiB, write_only) on GSP-RM.
        let (st, um_hopper) = alloc(&mut node, &who, subdevice, 0xc661, &[0; 2]);
        assert_eq!(st, 0);
        let um_mem = node.classes.memory.find(client, um_hopper).expect("0xc661");
        assert_eq!(
            um_mem.backing,
            Backing::Register {
                offset: 0xbb_0000,
                bytes: 0x1_0000,
                write_only: true,
                bar1: false,
            }
        );
    }

    // 2. Ada AD102 (boot0 = 0x1920_00a1): 3D (0xc997), Display (0x0073, 0xc770, 0xc77d, 0xc67e, 0xc67b, 0xc67a),
    //    DispSfUser (0xc771 -> BAR0 0x6f0000), DispCapabilities (0xc773 -> BAR0 0x640000).
    {
        let mut node = Box::new(Node::new());
        node.gpus
            .add(gsp_gpu(0, 0x0200, 0x2684, 0x1920_00a1))
            .unwrap();
        node.gpu_open(0).unwrap();
        let who = caller(0, true, 1);
        let client = root(&mut node, &who);
        let block = device_block(client);
        let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
        assert_eq!(st, 0);
        let (st, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
        assert_eq!(st, 0);

        let (st, channel) = alloc(&mut node, &who, device, 0xc86f, &[0; 368]);
        assert_eq!(st, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0xc997, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0x902d, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0xa140, &[0; 16]).0, 0);

        assert_eq!(alloc(&mut node, &who, device, 0x0073, &[]).0, 0);
        let (st, disp) = alloc(&mut node, &who, device, 0xc770, &[]);
        assert_eq!(st, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc77d, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc67e, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc67b, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xc67a, &[0; 16]).0, 0);

        let (st, sf_user) = alloc(&mut node, &who, subdevice, 0xc771, &[]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, sf_user).unwrap().backing,
            Backing::Register {
                offset: 0x6f_0000,
                bytes: 0x1000,
                write_only: false,
                bar1: false,
            }
        );
        let (st, disp_caps) = alloc(&mut node, &who, disp, 0xc773, &[]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, disp_caps).unwrap().backing,
            Backing::Register {
                offset: 0x64_0000,
                bytes: 0x1000,
                write_only: false,
                bar1: false,
            }
        );
    }

    // 3. Blackwell GB202 (boot0 = 0x1b20_00a1): GPFIFO (0xca6f), 3D (0xce97),
    //    Disp (0xca70), Core/Win/WinImm/Cur (0xca7d/0xca7e/0xca7b/0xca7a),
    //    DispSfUser (0xca71 -> BAR0 0x6f0000), DispCapabilities (0xca73 -> BAR0 0x640000),
    //    Blackwell usermode (0xc761 -> BAR0 0xbb0000), SemaphoreSurface (0x00da), MemoryExport (0x00e0).
    {
        let mut node = Box::new(Node::new());
        node.gpus
            .add(gsp_gpu(0, 0x0300, 0x2b85, 0x1b20_00a1))
            .unwrap();
        node.gpu_open(0).unwrap();
        let who = caller(0, true, 1);
        let client = root(&mut node, &who);
        let block = device_block(client);
        let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
        assert_eq!(st, 0);
        let (st, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
        assert_eq!(st, 0);

        let (st, channel) = alloc(&mut node, &who, device, 0xca6f, &[0; 368]);
        assert_eq!(st, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0xce97, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0x902d, &[0; 16]).0, 0);
        assert_eq!(alloc(&mut node, &who, channel, 0xa140, &[0; 16]).0, 0);

        assert_eq!(alloc(&mut node, &who, device, 0x0073, &[]).0, 0);
        let (st, disp) = alloc(&mut node, &who, device, 0xca70, &[]);
        assert_eq!(st, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xca7d, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xca7e, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xca7b, &[0; 40]).0, 0);
        assert_eq!(alloc(&mut node, &who, disp, 0xca7a, &[0; 16]).0, 0);

        // Blackwell CA DispSfUser (0xca71) maps BAR0 0x6f0000 (4 KiB).
        let (st, sf_user) = alloc(&mut node, &who, subdevice, 0xca71, &[]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, sf_user).unwrap().backing,
            Backing::Register {
                offset: 0x6f_0000,
                bytes: 0x1000,
                write_only: false,
                bar1: false,
            }
        );
        // Blackwell CA DispCapabilities (0xca73) maps BAR0 0x640000 (4 KiB).
        let (st, disp_caps) = alloc(&mut node, &who, disp, 0xca73, &[]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, disp_caps).unwrap().backing,
            Backing::Register {
                offset: 0x64_0000,
                bytes: 0x1000,
                write_only: false,
                bar1: false,
            }
        );

        // Blackwell usermode (0xc761) maps BAR0 0xbb0000 (64 KiB, write_only) on GSP-RM.
        let (st, um_bw) = alloc(&mut node, &who, subdevice, 0xc761, &[0; 2]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, um_bw).unwrap().backing,
            Backing::Register {
                offset: 0xbb_0000,
                bytes: 0x1_0000,
                write_only: true,
                bar1: false,
            }
        );

        assert_eq!(
            alloc(
                &mut node,
                &who,
                subdevice,
                CLASS_SEMAPHORE_SURFACE,
                &[0; 16]
            )
            .0,
            0
        );
        assert_eq!(alloc(&mut node, &who, client, 0x00e0, &[0; 244]).0, 0);
    }
}

#[test]
fn desktop_usermode_zbc_mapper_and_fb_info_v1_match_stock_ga102() {
    use super::memory::{Backing, CLASS_USERMODE};

    // 1. 0xc361 (VOLTA_USERMODE_A) BAR0 offset follows GPU architecture:
    //    Volta = 0x81_0000, Turing–Blackwell GSP-RM = 0xbb_0000.
    for (boot0, expected_off) in [
        (0x1400_00a1u32, 0x81_0000u64),
        (0x1620_00a1u32, 0xbb_0000u64),
        (0x1720_00a1u32, 0xbb_0000u64),
        (0x1920_00a1u32, 0xbb_0000u64),
        (0x1800_00a1u32, 0xbb_0000u64),
        (0x1b20_00a1u32, 0xbb_0000u64),
    ] {
        let mut node = Box::new(Node::new());
        let mut gpu = gsp_gpu(0, 0x0100, 0x2208, boot0);
        if let Some(facts) = gpu.facts.as_mut() {
            facts.bars = Some(PciBars {
                bar0: 0x9400_0000,
                bar0_size: 0x100_0000,
                bar1: 0x44_0000_0000,
                bar1_size: 0x4_0000_0000,
                bar2: 0,
                bar2_size: 0,
            });
            facts.video = Some(super::memory::VideoRegion {
                base: 0x0080_0000,
                last: 0x2_dff0_0000,
            });
        }
        node.gpus.add(gpu).unwrap();
        node.gpu_open(0).unwrap();
        let who = caller(0, false, 1);
        let client = root(&mut node, &who);
        let block = device_block(client);
        let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
        assert_eq!(st, 0);
        let (st, subdevice) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
        assert_eq!(st, 0);

        let (st, um) = alloc(&mut node, &who, subdevice, CLASS_USERMODE, &[]);
        assert_eq!(st, 0);
        assert_eq!(
            node.classes.memory.find(client, um).unwrap().backing,
            Backing::Register {
                offset: expected_off,
                bytes: 0x1_0000,
                write_only: true,
                bar1: false,
            }
        );

        // 2. Desktop 3D auxiliary classes: 0x9096 (GF100_ZBC_CLEAR), 0x00fe (NV_MEMORY_MAPPER).
        assert_eq!(
            alloc(&mut node, &who, subdevice, CLASS_GF100_ZBC_CLEAR, &[]).0,
            0
        );
        assert_eq!(
            alloc(&mut node, &who, subdevice, CLASS_MEMORY_MAPPER, &[0; 24]).0,
            0
        );

        // 3. Deprecated v1 NV2080_CTRL_CMD_FB_GET_INFO (0x2080_1301) nested list parity with V2.
        let mut p1 = [0u8; 16];
        p1[0..4].copy_from_slice(&3u32.to_le_bytes()); // BAR1 (0x5), RAM (0x8), HEAP (0x9)
        p1[8..16].copy_from_slice(&0x7ffe_1000u64.to_le_bytes());
        let mut nested = [0u8; 24];
        nested[0..4].copy_from_slice(&0x5u32.to_le_bytes());
        nested[8..12].copy_from_slice(&0x8u32.to_le_bytes());
        nested[16..20].copy_from_slice(&0x9u32.to_le_bytes());
        let mut top = [0u8; 32];
        top[0..4].copy_from_slice(&client.to_le_bytes());
        top[4..8].copy_from_slice(&subdevice.to_le_bytes());
        top[8..12].copy_from_slice(&CMD_FB_INFO_V1.to_le_bytes());
        top[16..24].copy_from_slice(&0x7ffe_0000u64.to_le_bytes());
        top[24..28].copy_from_slice(&(p1.len() as u32).to_le_bytes());
        let plan = Node::nested_plan(&top, &p1).expect("0x2080_1301 nested plan");
        assert_eq!(plan.len, 24);
        let mut writes = UserWrites::default();
        let rc = node.execute_full(
            &mut super::memory::NoOs,
            &mut super::channel::NoEngine,
            &Call {
                caller: who,
                escape: super::escape::RM_CONTROL,
                control_node: true,
            },
            &mut top,
            &mut p1,
            &mut nested,
            &mut writes,
        );
        assert_eq!(rc, 0);
        assert_eq!(u32::from_le_bytes(top[28..32].try_into().unwrap()), 0);
        let bar1_kib = u32::from_le_bytes(nested[4..8].try_into().unwrap());
        let total_ram_kib = u32::from_le_bytes(nested[12..16].try_into().unwrap());
        let heap_kib = u32::from_le_bytes(nested[20..24].try_into().unwrap());
        let expected_bar1_kib = (0x4_0000_0000u64 >> 10) as u32;
        let expected_total_ram_kib = ((0x2_dff0_0001u64 + 0x2000_0000u64) >> 10) as u32;
        let expected_heap_kib = expected_total_ram_kib.saturating_sub(0x4_4780);
        assert_eq!(bar1_kib, expected_bar1_kib, "BAR1_SIZE (0x05) KiB");
        assert_eq!(
            total_ram_kib, expected_total_ram_kib,
            "TOTAL_RAM_SIZE (0x08) KiB"
        );
        assert_eq!(heap_kib, expected_heap_kib, "HEAP_SIZE (0x09) KiB");
    }
}

#[test]
fn kernel_event_callbacks_0x78_and_0x7e_require_kernel_caller_and_allow_disp_common() {
    use super::memory::{MappingContext, NoOs, OsMemory, OsToken};
    use nv_rs_abi::NvStatus;

    struct CbOs {
        ex_ptr: u64,
        func: u64,
        arg: u64,
    }
    impl OsMemory for CbOs {
        fn alloc_pages(
            &mut self,
            a: u32,
            b: u64,
            c: u64,
            d: bool,
            e: u32,
            f: i32,
        ) -> Result<OsToken, NvStatus> {
            NoOs.alloc_pages(a, b, c, d, e, f)
        }
        fn free_pages(&mut self, a: u32, b: OsToken, c: u64, d: bool, e: u32) {
            NoOs.free_pages(a, b, c, d, e)
        }
        fn kernel_map(&mut self, a: u32, b: OsToken, c: u64) -> Result<(), NvStatus> {
            NoOs.kernel_map(a, b, c)
        }
        fn kernel_unmap(&mut self, a: u32, b: OsToken) {
            NoOs.kernel_unmap(a, b)
        }
        fn user_map(
            &mut self,
            a: OsToken,
            b: u64,
            c: u32,
            d: u64,
            e: u32,
        ) -> Result<u64, NvStatus> {
            NoOs.user_map(a, b, c, d, e)
        }
        fn user_unmap(&mut self, a: OsToken, b: u64) {
            NoOs.user_unmap(a, b)
        }
        fn match_offset(&mut self, a: OsToken, b: u64) -> Option<u64> {
            NoOs.match_offset(a, b)
        }
        fn add_context(&mut self, a: &MappingContext) -> NvStatus {
            NoOs.add_context(a)
        }
        fn lock_user_pages(&mut self, a: u64, b: u64, c: bool) -> Result<OsToken, NvStatus> {
            NoOs.lock_user_pages(a, b, c)
        }
        fn unlock_user_pages(&mut self, a: OsToken, b: u64, c: bool) {
            NoOs.unlock_user_pages(a, b, c)
        }
        fn lookup_user_io(&mut self, a: u64, b: u64) -> NvStatus {
            NoOs.lookup_user_io(a, b)
        }
        fn register_user_pages(
            &mut self,
            a: u32,
            b: OsToken,
            c: u64,
            d: bool,
        ) -> Result<OsToken, NvStatus> {
            NoOs.register_user_pages(a, b, c, d)
        }
        fn unregister_user_pages(&mut self, a: u32, b: OsToken, c: u64) {
            NoOs.unregister_user_pages(a, b, c)
        }
        fn reserve_page_tables(&mut self, a: u32, b: u64, c: u64) -> NvStatus {
            NoOs.reserve_page_tables(a, b, c)
        }
        fn flush_gpu_cache(&mut self, a: u32) {
            NoOs.flush_gpu_cache(a)
        }
        fn map_video(&mut self, a: u32, b: u64, c: u64, d: i32) -> Result<u64, NvStatus> {
            NoOs.map_video(a, b, c, d)
        }
        fn unmap_video(&mut self, a: u32, b: u64) {
            NoOs.unmap_video(a, b)
        }
        fn read_kernel_callback_ex(&self, addr: u64) -> Option<(u64, u64)> {
            if addr == self.ex_ptr {
                Some((self.func, self.arg))
            } else {
                None
            }
        }
    }

    let mut node = Box::new(Node::new());
    let mut gpu = gsp_gpu(0, 0x0100, 0x2208, 0x1720_00a1);
    if let Some(ref mut facts) = gpu.facts {
        facts.video = Some(super::memory::VideoRegion {
            base: 0x0080_0000,
            last: 0x2_dff0_0000,
        });
    }
    node.gpus.add(gpu).unwrap();
    node.gpu_open(0).unwrap();
    let mut os = CbOs {
        ex_ptr: 0xffff_8880_0000_1230,
        func: 0xffff_ffff_c001_2340,
        arg: 0xffff_8880_dead_beef,
    };
    let mut writes = UserWrites::default();

    let kcaller = Caller {
        owner: super::server::KERNEL_MODESET_OWNER,
        pid: 0,
        admin: true,
        gpu_access: u32::MAX,
        pinned: false,
    };
    let ucaller = Caller {
        owner: 0x1111,
        pid: 100,
        admin: true,
        gpu_access: u32::MAX,
        pinned: false,
    };

    let alloc64 = |node: &mut Node,
                   os: &mut CbOs,
                   who: Caller,
                   root: u32,
                   parent: u32,
                   new: u32,
                   class: u32,
                   params: &mut [u8],
                   writes: &mut UserWrites|
     -> u32 {
        let mut top = [0u8; 0x30];
        top[0..4].copy_from_slice(&root.to_le_bytes());
        top[4..8].copy_from_slice(&parent.to_le_bytes());
        top[8..12].copy_from_slice(&new.to_le_bytes());
        top[12..16].copy_from_slice(&class.to_le_bytes());
        if !params.is_empty() {
            top[16..24].copy_from_slice(&1u64.to_le_bytes());
            top[32..36].copy_from_slice(&(params.len() as u32).to_le_bytes());
        }
        let call = Call {
            caller: who,
            escape: escape::RM_ALLOC,
            control_node: true,
        };
        let _ = node.execute_full(
            os,
            &mut super::channel::NoEngine,
            &call,
            &mut top,
            params,
            &mut [],
            writes,
        );
        u32::from_le_bytes(top[40..44].try_into().unwrap())
    };

    // Allocate kernel client, device, subdevice, and DispCommon (0x0073).
    let kclient = root(&mut node, &kcaller);
    let mut dev_p = device_block(kclient);
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            kcaller,
            kclient,
            kclient,
            0x80,
            0x80,
            &mut dev_p,
            &mut writes
        ),
        0
    );
    let mut sub_p = [0u8; 4];
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            kcaller,
            kclient,
            0x80,
            0x2080,
            0x2080,
            &mut sub_p,
            &mut writes
        ),
        0
    );
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            kcaller,
            kclient,
            0x80,
            0x73,
            0x0073,
            &mut [],
            &mut writes
        ),
        0
    );

    // 1. Userspace caller is rejected with ILLEGAL_ACTION (0x5d) for 0x7e.
    let uclient = root(&mut node, &ucaller);
    let mut udev_p = device_block(uclient);
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            ucaller,
            uclient,
            uclient,
            0x80,
            0x80,
            &mut udev_p,
            &mut writes
        ),
        0
    );
    let mut usub_p = [0u8; 4];
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            ucaller,
            uclient,
            0x80,
            0x2080,
            0x2080,
            &mut usub_p,
            &mut writes
        ),
        0
    );
    let mut uev = [0u8; 24];
    uev[0..4].copy_from_slice(&uclient.to_le_bytes());
    uev[8..12].copy_from_slice(&0x7eu32.to_le_bytes());
    uev[12..16].copy_from_slice(&0x70u32.to_le_bytes());
    uev[16..24].copy_from_slice(&os.ex_ptr.to_le_bytes());
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            ucaller,
            uclient,
            0x2080,
            0x9001,
            0x05,
            &mut uev,
            &mut writes
        ),
        status::ILLEGAL_ACTION.0
    );

    // 2. Kernel caller succeeds registering 0x7e on DispCommon (0x0073) with decoded (func, arg).
    let mut kev_ex = [0u8; 24];
    kev_ex[0..4].copy_from_slice(&kclient.to_le_bytes());
    kev_ex[8..12].copy_from_slice(&0x7eu32.to_le_bytes());
    kev_ex[12..16].copy_from_slice(&0x70u32.to_le_bytes());
    kev_ex[16..24].copy_from_slice(&os.ex_ptr.to_le_bytes());
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            kcaller,
            kclient,
            0x73,
            0x9002,
            0x05,
            &mut kev_ex,
            &mut writes
        ),
        0
    );
    let rec = node
        .classes
        .events
        .event(kclient, 0x9002)
        .expect("0x7e registered");
    assert_eq!(rec.class, 0x7e);
    assert_eq!(rec.callback_fn, os.func);
    assert_eq!(rec.callback_arg, os.arg);

    // 3. Kernel caller succeeds registering 0x78 on Subdevice with direct func ptr.
    let mut kev = [0u8; 24];
    kev[0..4].copy_from_slice(&kclient.to_le_bytes());
    kev[8..12].copy_from_slice(&0x78u32.to_le_bytes());
    kev[12..16].copy_from_slice(&0x10u32.to_le_bytes());
    kev[16..24].copy_from_slice(&0xffff_ffff_c002_0000u64.to_le_bytes());
    assert_eq!(
        alloc64(
            &mut node,
            &mut os,
            kcaller,
            kclient,
            0x2080,
            0x9003,
            0x78,
            &mut kev,
            &mut writes
        ),
        0
    );
    let rec78 = node
        .classes
        .events
        .event(kclient, 0x9003)
        .expect("0x78 registered");
    assert_eq!(rec78.class, 0x78);
    assert_eq!(rec78.callback_fn, 0xffff_ffff_c002_0000);
    assert_eq!(rec78.callback_arg, 0);
}

#[test]
fn semsurf_ref_memory_dup_and_kernel_bar1_phys_map() {
    use crate::rmapi::channel::NoEngine;
    use crate::rmapi::memory::{self, MappingContext, OsMemory, OsToken};
    use crate::rmapi::status;
    use nv_rs_abi::NvStatus;
    struct TestOs {
        next_tok: u64,
        sem_buf: [u8; 4096],
        unmapped_io: u32,
    }
    impl OsMemory for TestOs {
        fn alloc_pages(
            &mut self,
            _: u32,
            _: u64,
            _: u64,
            _: bool,
            _: u32,
            _: i32,
        ) -> Result<OsToken, NvStatus> {
            self.next_tok += 1;
            Ok(self.next_tok)
        }
        fn free_pages(&mut self, _: u32, _: OsToken, _: u64, _: bool, _: u32) {}
        fn kernel_map(&mut self, _: u32, _: OsToken, _: u64) -> Result<(), NvStatus> {
            Ok(())
        }
        fn kernel_unmap(&mut self, _: u32, _: OsToken) {}
        fn user_map(
            &mut self,
            _: OsToken,
            _: u64,
            _: u32,
            _: u64,
            _: u32,
        ) -> Result<u64, NvStatus> {
            Ok(0x1000)
        }
        fn user_unmap(&mut self, _: OsToken, _: u64) {}
        fn match_offset(&mut self, _: OsToken, _: u64) -> Option<u64> {
            Some(0)
        }
        fn add_context(&mut self, _: &MappingContext) -> NvStatus {
            status::OK
        }
        fn lock_user_pages(&mut self, _: u64, _: u64, _: bool) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unlock_user_pages(&mut self, _: OsToken, _: u64, _: bool) {}
        fn lookup_user_io(&mut self, _: u64, _: u64) -> NvStatus {
            status::NOT_SUPPORTED
        }
        fn register_user_pages(
            &mut self,
            _: u32,
            _: OsToken,
            _: u64,
            _: bool,
        ) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unregister_user_pages(&mut self, _: u32, _: OsToken, _: u64) {}
        fn reserve_page_tables(&mut self, _: u32, _: u64, _: u64) -> NvStatus {
            status::OK
        }
        fn flush_gpu_cache(&mut self, _: u32) {}
        fn map_video(&mut self, _: u32, _: u64, _: u64, _: i32) -> Result<u64, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unmap_video(&mut self, _: u32, _: u64) {}
        fn kernel_map_va(
            &mut self,
            _: u32,
            pages: OsToken,
            offset: u64,
            _: u64,
        ) -> Result<u64, NvStatus> {
            Ok(0xffff_8880_0000_0000 + (pages << 12) + offset)
        }
        fn kernel_video_phys(&mut self, _: u32, offset: u64, _: u64) -> Result<u64, NvStatus> {
            Ok(0x60_0000_0000 + offset)
        }
        fn kernel_unmap_io(&mut self, _: u64) {
            self.unmapped_io += 1;
        }
        fn kernel_read_u64(&self, _: OsToken, offset: u64) -> Option<u64> {
            let off = offset as usize;
            if off + 8 <= self.sem_buf.len() {
                Some(u64::from_le_bytes(
                    self.sem_buf[off..off + 8].try_into().unwrap(),
                ))
            } else {
                None
            }
        }
        fn kernel_write(&mut self, _: u32, _: OsToken, offset: u64, bytes: &[u8]) -> NvStatus {
            let off = offset as usize;
            if off + bytes.len() <= self.sem_buf.len() {
                self.sem_buf[off..off + bytes.len()].copy_from_slice(bytes);
                status::OK
            } else {
                status::INVALID_ARGUMENT
            }
        }
        fn read_kernel_callback_ex(&self, addr: u64) -> Option<(u64, u64)> {
            if addr == 0xffff_8880_0000_5550 {
                Some((0xffff_ffff_c002_1110, 0xffff_8880_cafe_babe))
            } else {
                None
            }
        }
    }

    let mut node = Box::new(Node::new());
    let mut gpu = gsp_gpu(0, 0x0100, 0x2208, 0x1720_00a1);
    if let Some(ref mut facts) = gpu.facts {
        facts.video = Some(super::memory::VideoRegion {
            base: 0x0080_0000,
            last: 0x2_dff0_0000,
        });
    }
    node.gpus.add(gpu).unwrap();
    node.gpu_open(0).unwrap();
    let mut os = TestOs {
        next_tok: 0,
        sem_buf: [0u8; 4096],
        unmapped_io: 0,
    };
    let mut engine = NoEngine;
    let mut writes = UserWrites::default();

    let exec = |n: &mut Node,
                o: &mut TestOs,
                e: &mut NoEngine,
                who: Caller,
                esc: u32,
                top: &mut [u8],
                p: &mut [u8],
                w: &mut UserWrites| {
        let call = Call {
            caller: who,
            escape: esc,
            control_node: true,
        };
        assert_eq!(n.execute_full(o, e, &call, top, p, &mut [], w), 0);
    };

    // User client allocates device, subdevice, sysmem (0x3e), and SemaphoreSurface (0x00da).
    let user = caller(10, true, 1);
    let uclient = root(&mut node, &user);
    let mut udev_p = device_block(uclient);
    let alloc_obj = |n: &mut Node,
                     o: &mut TestOs,
                     e: &mut NoEngine,
                     c: Caller,
                     cli: u32,
                     par: u32,
                     h: u32,
                     cls: u32,
                     p: &mut [u8],
                     w: &mut UserWrites|
     -> u32 {
        let mut top = [0u8; 48];
        top[0..4].copy_from_slice(&cli.to_le_bytes());
        top[4..8].copy_from_slice(&par.to_le_bytes());
        top[8..12].copy_from_slice(&h.to_le_bytes());
        top[12..16].copy_from_slice(&cls.to_le_bytes());
        if !p.is_empty() {
            top[16..24].copy_from_slice(&1u64.to_le_bytes());
            top[32..36].copy_from_slice(&(p.len() as u32).to_le_bytes());
        }
        exec(n, o, e, c, escape::RM_ALLOC, &mut top, p, w);
        u32::from_le_bytes(top[40..44].try_into().unwrap())
    };
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            user,
            uclient,
            uclient,
            0x101,
            CLASS_DEVICE,
            &mut udev_p,
            &mut writes
        ),
        0
    );
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            user,
            uclient,
            0x101,
            0x102,
            CLASS_SUBDEVICE,
            &mut [0; 4],
            &mut writes
        ),
        0
    );
    let mut sys_p = [0u8; memory::PARAMS];
    sys_p[0..4].copy_from_slice(&0x7368_696du32.to_le_bytes());
    sys_p[24..28].copy_from_slice(&((1u32 << 25) | (1u32 << 27)).to_le_bytes());
    sys_p[64..72].copy_from_slice(&0x1000u64.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            user,
            uclient,
            0x101,
            0x103,
            memory::CLASS_SYSTEM,
            &mut sys_p,
            &mut writes
        ),
        0
    );
    let mut ss_p = [0u8; 16];
    ss_p[0..4].copy_from_slice(&0x103u32.to_le_bytes());
    ss_p[4..8].copy_from_slice(&0x103u32.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            user,
            uclient,
            0x102,
            0x104,
            CLASS_SEMAPHORE_SURFACE,
            &mut ss_p,
            &mut writes
        ),
        0
    );

    // Kernel client (like nvidia-modeset.ko) duplicates 0x00da, calls 0x00da_0001 REF_MEMORY,
    // and maps the returned memory handle into kernel VA.
    let kern = Caller {
        owner: super::server::KERNEL_MODESET_OWNER,
        admin: true,
        pid: 0,
        gpu_access: u32::MAX,
        pinned: false,
    };
    let kclient = root(&mut node, &kern);
    let mut kdev_p = device_block(kclient);
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            kern,
            kclient,
            kclient,
            0x201,
            CLASS_DEVICE,
            &mut kdev_p,
            &mut writes
        ),
        0
    );
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            kern,
            kclient,
            0x201,
            0x202,
            CLASS_SUBDEVICE,
            &mut [0; 4],
            &mut writes
        ),
        0
    );
    let mut dup_top = [0u8; 28];
    dup_top[0..4].copy_from_slice(&kclient.to_le_bytes());
    dup_top[4..8].copy_from_slice(&0x202u32.to_le_bytes());
    dup_top[8..12].copy_from_slice(&0x204u32.to_le_bytes());
    dup_top[12..16].copy_from_slice(&uclient.to_le_bytes());
    dup_top[16..20].copy_from_slice(&0x104u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_DUP_OBJECT,
        &mut dup_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(dup_top[24..28].try_into().unwrap()), 0);

    let mut ctrl_top = [0u8; 32];
    ctrl_top[0..4].copy_from_slice(&kclient.to_le_bytes());
    ctrl_top[4..8].copy_from_slice(&0x204u32.to_le_bytes());
    ctrl_top[8..12].copy_from_slice(&0x00da_0001u32.to_le_bytes());
    ctrl_top[16..24].copy_from_slice(&1u64.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&8u32.to_le_bytes());
    let mut ref_p = [0u8; 8];
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut ref_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    let h_sem_ref = u32::from_le_bytes(ref_p[0..4].try_into().unwrap());
    let h_max_ref = u32::from_le_bytes(ref_p[4..8].try_into().unwrap());
    assert_ne!(h_sem_ref, 0);
    assert_eq!(h_sem_ref, h_max_ref);

    // Verify 0x2080_1352 on GA102 returns stride=0x20, threshold=0x10, maxSubmitted=0x18, caps=3.
    let mut layout_top = [0u8; 32];
    layout_top[0..4].copy_from_slice(&kclient.to_le_bytes());
    layout_top[4..8].copy_from_slice(&0x202u32.to_le_bytes());
    layout_top[8..12].copy_from_slice(&0x2080_1352u32.to_le_bytes());
    layout_top[16..24].copy_from_slice(&1u64.to_le_bytes());
    layout_top[24..28].copy_from_slice(&32u32.to_le_bytes());
    let mut layout_p = [0u8; 32];
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut layout_top,
        &mut layout_p,
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(layout_top[28..32].try_into().unwrap()),
        0
    );
    assert_eq!(u64::from_le_bytes(layout_p[0..8].try_into().unwrap()), 0x18);
    assert_eq!(
        u64::from_le_bytes(layout_p[8..16].try_into().unwrap()),
        0x10
    );
    assert_eq!(
        u64::from_le_bytes(layout_p[16..24].try_into().unwrap()),
        0x20
    );
    assert_eq!(u32::from_le_bytes(layout_p[24..28].try_into().unwrap()), 3);
    // Construct initialized monitored-fence thresholds (+0x10 per 0x20-byte slot) to u64::MAX.
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(u64::MAX));
    assert_eq!(os.kernel_read_u64(1, 0x30), Some(u64::MAX));

    // 0x00da_0004 SET_VALUE -> 7 on slot 0 and 42 on slot 1 (at byte offset 0x20, not 0x10!).
    ctrl_top[8..12].copy_from_slice(&0x00da_0004u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&16u32.to_le_bytes());
    let mut set_p = [0u8; 16];
    set_p[8..16].copy_from_slice(&7u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut set_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert_eq!(os.kernel_read_u64(1, 0x00), Some(7));

    set_p[0..8].copy_from_slice(&1u64.to_le_bytes());
    set_p[8..16].copy_from_slice(&42u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut set_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert_eq!(os.kernel_read_u64(1, 0x20), Some(42));
    // Slot 0 monitored-fence threshold (+0x10) must NOT be clobbered by slot 1!
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(u64::MAX));

    // 0x00da_0003 REGISTER_WAITER for already-reached value:
    // - notify_handle == 0 (auto-value-update only, e.g. __nv_drm_semsurf_wait_fence_work_cb):
    //   writes new_val=8 and returns NV_OK (0), matching 580.178.04 `0x26c4ca`.
    // - notify_handle != 0: returns NV_ERR_ALREADY_SIGNALLED (0x7b).
    let cb_ptr = 0xffff_8880_0000_5550u64;
    ctrl_top[8..12].copy_from_slice(&0x00da_0003u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&32u32.to_le_bytes());
    let mut wait_auto = [0u8; 32];
    wait_auto[8..16].copy_from_slice(&5u64.to_le_bytes());
    wait_auto[16..24].copy_from_slice(&8u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_auto,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert_eq!(os.kernel_read_u64(1, 0x00), Some(8));

    let mut wait_p = [0u8; 32];
    wait_p[8..16].copy_from_slice(&5u64.to_le_bytes());
    wait_p[24..32].copy_from_slice(&cb_ptr.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_p,
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()),
        0x7b
    );

    // 0x00da_0003 REGISTER_WAITER for future value (10, new_val=11) with kernel callback_ex:
    // updates monitored-fence threshold (+0x10) to 10, stays pending until slot reaches 10,
    // then poll_semsurf_waiters fires callback, writes 11, resets threshold to u64::MAX,
    // and subsequent 0x00da_0005 UNREGISTER_WAITER returns 0x57 (OBJECT_NOT_FOUND, no double-free).
    let mut wait_future = [0u8; 32];
    wait_future[8..16].copy_from_slice(&10u64.to_le_bytes());
    wait_future[16..24].copy_from_slice(&11u64.to_le_bytes());
    wait_future[24..32].copy_from_slice(&cb_ptr.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_future,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert!(node.classes.has_semsurf_waiters());
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(10));
    let mut fired = [super::gpu::FiredSemWaiter::default(); 4];
    assert_eq!(
        node.classes.poll_semsurf_waiters(None, &mut os, &mut fired),
        0
    );

    // Also register an auto-value-update waiter on slot 1 (pre=50 -> post=51, notify_handle=0).
    let mut wait_slot1 = [0u8; 32];
    wait_slot1[0..8].copy_from_slice(&1u64.to_le_bytes());
    wait_slot1[8..16].copy_from_slice(&50u64.to_le_bytes());
    wait_slot1[16..24].copy_from_slice(&51u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_slot1,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert_eq!(os.kernel_read_u64(1, 0x30), Some(50));

    // Signal slot 0 -> 10 and slot 1 -> 50 via 0x00da_0004 SET_VALUE;
    // slot 0 fires callback & advances to 11, slot 1 auto-advances to 51 without callback.
    ctrl_top[8..12].copy_from_slice(&0x00da_0004u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&16u32.to_le_bytes());
    set_p[0..8].copy_from_slice(&0u64.to_le_bytes());
    set_p[8..16].copy_from_slice(&10u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut set_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    set_p[0..8].copy_from_slice(&1u64.to_le_bytes());
    set_p[8..16].copy_from_slice(&50u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut set_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert_eq!(
        node.classes.poll_semsurf_waiters(None, &mut os, &mut fired),
        1
    );
    assert_eq!(fired[0].client, kclient);
    assert_eq!(fired[0].handle, 0x204);
    assert_eq!(fired[0].callback_fn, 0xffff_ffff_c002_1110);
    assert_eq!(fired[0].callback_arg, 0xffff_8880_cafe_babe);
    assert_eq!(os.kernel_read_u64(1, 0x00), Some(11));
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(u64::MAX));
    assert_eq!(os.kernel_read_u64(1, 0x20), Some(51));
    assert_eq!(os.kernel_read_u64(1, 0x30), Some(u64::MAX));
    assert!(!node.classes.has_semsurf_waiters());

    // Unregistering an already-fired waiter must return OBJECT_NOT_FOUND (0x57).
    ctrl_top[8..12].copy_from_slice(&0x00da_0005u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&24u32.to_le_bytes());
    let mut unreg_p = [0u8; 24];
    unreg_p[8..16].copy_from_slice(&10u64.to_le_bytes());
    unreg_p[16..24].copy_from_slice(&cb_ptr.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut unreg_p,
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()),
        status::OBJECT_NOT_FOUND.0
    );

    // Registering a waiter for 20 and unregistering before signal succeeds with OK (0).
    ctrl_top[8..12].copy_from_slice(&0x00da_0003u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&32u32.to_le_bytes());
    let mut wait_20 = [0u8; 32];
    wait_20[8..16].copy_from_slice(&20u64.to_le_bytes());
    wait_20[24..32].copy_from_slice(&cb_ptr.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_20,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    ctrl_top[8..12].copy_from_slice(&0x00da_0005u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&24u32.to_le_bytes());
    unreg_p[8..16].copy_from_slice(&20u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut unreg_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert!(!node.classes.has_semsurf_waiters());

    // Register a waiter on 0x204 and free 0x204 (kclient's only handle to the surface):
    // destruct must drop kclient's waiter and reset the monitored-fence threshold even though
    // uclient still holds a reference to the surface.
    ctrl_top[8..12].copy_from_slice(&0x00da_0003u32.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&32u32.to_le_bytes());
    wait_20[8..16].copy_from_slice(&30u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_CONTROL,
        &mut ctrl_top,
        &mut wait_20,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctrl_top[28..32].try_into().unwrap()), 0);
    assert!(node.classes.has_semsurf_waiters());
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(30));
    let mut free_ss = [0u8; 16];
    free_ss[0..4].copy_from_slice(&kclient.to_le_bytes());
    free_ss[4..8].copy_from_slice(&0x202u32.to_le_bytes());
    free_ss[8..12].copy_from_slice(&0x204u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_FREE,
        &mut free_ss,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(free_ss[12..16].try_into().unwrap()), 0);
    assert!(!node.classes.has_semsurf_waiters());
    assert_eq!(os.kernel_read_u64(1, 0x10), Some(u64::MAX));

    // Kernel NVOS33_FLAGS_MEM_SPACE_USER (0x4000) on vidmem returns BAR1 phys and skips iounmap.
    let mut vid_p = [0u8; memory::PARAMS];
    vid_p[0..4].copy_from_slice(&0x7368_696du32.to_le_bytes());
    vid_p[24..28].copy_from_slice(&(2u32 << 27).to_le_bytes());
    vid_p[64..72].copy_from_slice(&0x1_0000u64.to_le_bytes());
    assert_eq!(
        alloc_obj(
            &mut node,
            &mut os,
            &mut engine,
            kern,
            kclient,
            0x201,
            0x205,
            memory::CLASS_VIDEO,
            &mut vid_p,
            &mut writes
        ),
        0
    );
    let mut map_top = [0u8; 56];
    map_top[0..4].copy_from_slice(&kclient.to_le_bytes());
    map_top[4..8].copy_from_slice(&0x201u32.to_le_bytes());
    map_top[8..12].copy_from_slice(&0x205u32.to_le_bytes());
    map_top[24..32].copy_from_slice(&0x1_0000u64.to_le_bytes());
    map_top[44..48].copy_from_slice(&0x4000u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_MAP_MEMORY,
        &mut map_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(map_top[40..44].try_into().unwrap()), 0);
    let phys = u64::from_le_bytes(map_top[32..40].try_into().unwrap());
    let vid_off = match node.classes.memory.find(kclient, 0x205).unwrap().backing {
        memory::Backing::Video { offset, .. } => offset,
        other => panic!("expected Video backing for 0x205, got {other:?}"),
    };
    assert_eq!(phys, 0x60_0000_0000 + vid_off);

    let mut unmap_top = [0u8; 32];
    unmap_top[0..4].copy_from_slice(&kclient.to_le_bytes());
    unmap_top[4..8].copy_from_slice(&0x201u32.to_le_bytes());
    unmap_top[8..12].copy_from_slice(&0x205u32.to_le_bytes());
    unmap_top[16..24].copy_from_slice(&phys.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        kern,
        escape::RM_UNMAP_MEMORY,
        &mut unmap_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(unmap_top[24..28].try_into().unwrap()), 0);
    assert_eq!(os.unmapped_io, 0);

    // NVOS32_TYPE_DEPTH (kind=1): plain request with attr=0 is refused (0x1f), while
    // GNOME Shell's 4K Z24S8 depth buffer (attr=0x000a2004, DEPTH_32 + ZS_PACKING=1)
    // succeeds on GA102 with exact REA'd memmgrChooseKindZ_TU102 PTE kind 0x03 (Z24S8).
    let mut depth_bad = [0u8; 0xb8];
    depth_bad[0..4].copy_from_slice(&uclient.to_le_bytes());
    depth_bad[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    depth_bad[8..12].copy_from_slice(&2u32.to_le_bytes()); // NVOS32_FUNCTION_ALLOC_SIZE
    depth_bad[0x28..0x2c].copy_from_slice(&0x474c_0000u32.to_le_bytes());
    depth_bad[0x2c..0x30].copy_from_slice(&0x188u32.to_le_bytes());
    depth_bad[0x30..0x34].copy_from_slice(&1u32.to_le_bytes()); // NVOS32_TYPE_DEPTH
    depth_bad[0x34..0x38].copy_from_slice(&0xc000u32.to_le_bytes());
    depth_bad[0x58..0x60].copy_from_slice(&0x01fe_0000u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        user,
        escape::RM_VID_HEAP_CONTROL,
        &mut depth_bad,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(depth_bad[20..24].try_into().unwrap()),
        status::INVALID_ARGUMENT.0
    );

    let mut depth_ok = [0u8; 0xb8];
    depth_ok[0..4].copy_from_slice(&uclient.to_le_bytes());
    depth_ok[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    depth_ok[8..12].copy_from_slice(&2u32.to_le_bytes()); // NVOS32_FUNCTION_ALLOC_SIZE
    depth_ok[0x28..0x2c].copy_from_slice(&0x474c_0000u32.to_le_bytes());
    depth_ok[0x2c..0x30].copy_from_slice(&0x189u32.to_le_bytes());
    depth_ok[0x30..0x34].copy_from_slice(&1u32.to_le_bytes()); // NVOS32_TYPE_DEPTH
    depth_ok[0x34..0x38].copy_from_slice(&0xc000u32.to_le_bytes());
    depth_ok[0x38..0x3c].copy_from_slice(&0x000a_2004u32.to_le_bytes()); // DEPTH_32 | Z24S8 | COMPR_ANY
    depth_ok[0x4c..0x50].copy_from_slice(&3840u32.to_le_bytes());
    depth_ok[0x50..0x54].copy_from_slice(&2160u32.to_le_bytes());
    depth_ok[0x58..0x60].copy_from_slice(&0x01fe_0000u64.to_le_bytes());
    depth_ok[0x90..0x94].copy_from_slice(&4u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        user,
        escape::RM_VID_HEAP_CONTROL,
        &mut depth_ok,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(depth_ok[20..24].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(depth_ok[0x3c..0x40].try_into().unwrap()),
        0x03
    );

    // NVOS32_TYPE_IMAGE (kind=0) in VRAM gets `0x06` (GENERIC_MEMORY), while system memory
    // (`LOCATION_PCI`, attr bit 25) preserves `0x00` (PITCH).
    let mut color_vid = [0u8; 0xb8];
    color_vid[0..4].copy_from_slice(&uclient.to_le_bytes());
    color_vid[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    color_vid[8..12].copy_from_slice(&2u32.to_le_bytes());
    color_vid[0x28..0x2c].copy_from_slice(&0x474c_0000u32.to_le_bytes());
    color_vid[0x2c..0x30].copy_from_slice(&0x18au32.to_le_bytes());
    color_vid[0x34..0x38].copy_from_slice(&0xc000u32.to_le_bytes());
    color_vid[0x38..0x3c].copy_from_slice(&0x0002_2004u32.to_le_bytes());
    color_vid[0x58..0x60].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        user,
        escape::RM_VID_HEAP_CONTROL,
        &mut color_vid,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(color_vid[20..24].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(color_vid[0x3c..0x40].try_into().unwrap()),
        0x06
    );

    let mut sys_mem = [0u8; 0xb8];
    sys_mem[0..4].copy_from_slice(&uclient.to_le_bytes());
    sys_mem[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    sys_mem[8..12].copy_from_slice(&2u32.to_le_bytes());
    sys_mem[0x28..0x2c].copy_from_slice(&0x474c_0000u32.to_le_bytes());
    sys_mem[0x2c..0x30].copy_from_slice(&0x18bu32.to_le_bytes());
    sys_mem[0x34..0x38].copy_from_slice(&0x400du32.to_le_bytes());
    sys_mem[0x38..0x3c].copy_from_slice(&0x0200_0000u32.to_le_bytes()); // LOCATION_PCI
    sys_mem[0x58..0x60].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        user,
        escape::RM_VID_HEAP_CONTROL,
        &mut sys_mem,
        &mut [],
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(sys_mem[20..24].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(sys_mem[0x3c..0x40].try_into().unwrap()),
        0x00
    );

    // Dynamic `0x57` MAP_MEMORY_DMA VA allocation must never collide on `handle & 0x3ff`
    // (e.g. imported handle `0x0000_0001` vs depth handle `0xbfef_1001`), and `0x58`
    // UNMAP_MEMORY_DMA must record exact `last_unmap_dma_size` and release the VA extent.
    let va_a = node
        .classes
        .memory
        .alloc_dma_va(uclient, 0, 0xbeef_0202, 0x0000_0001, 0x0500_0000)
        .expect("80 MiB dynamic VA");
    let va_b = node
        .classes
        .memory
        .alloc_dma_va(uclient, 0, 0xbeef_0202, 0xbfef_1001, 0x01fe_0000)
        .expect("non-overlapping VA for same handle & 0x3ff");
    assert!(va_b >= va_a + 0x0500_0000);
    let freed_sz = node
        .classes
        .memory
        .take_dma_va(uclient, 0, 0xbeef_0202, 0x0000_0001, va_a, 0)
        .expect("unmap dynamic VA status")
        .expect("unmap dynamic VA");
    assert_eq!(freed_sz, 0x0500_0000);
    assert_eq!(node.classes.memory.last_unmap_dma_size, 0x0500_0000);
}

#[test]
fn semsurf_32bit_max_submitted_stride() {
    use crate::rmapi::channel::NoEngine;
    use crate::rmapi::memory::{self, MappingContext, OsMemory, OsToken};
    use crate::rmapi::status;
    use nv_rs_abi::NvStatus;
    struct BufOs {
        next_tok: u64,
        buf: [u8; 4096],
    }
    impl OsMemory for BufOs {
        fn alloc_pages(
            &mut self,
            _: u32,
            _: u64,
            _: u64,
            _: bool,
            _: u32,
            _: i32,
        ) -> Result<OsToken, NvStatus> {
            self.next_tok += 1;
            Ok(self.next_tok)
        }
        fn free_pages(&mut self, _: u32, _: OsToken, _: u64, _: bool, _: u32) {}
        fn kernel_map(&mut self, _: u32, _: OsToken, _: u64) -> Result<(), NvStatus> {
            Ok(())
        }
        fn kernel_unmap(&mut self, _: u32, _: OsToken) {}
        fn user_map(
            &mut self,
            _: OsToken,
            _: u64,
            _: u32,
            _: u64,
            _: u32,
        ) -> Result<u64, NvStatus> {
            Ok(0x1000)
        }
        fn user_unmap(&mut self, _: OsToken, _: u64) {}
        fn match_offset(&mut self, _: OsToken, _: u64) -> Option<u64> {
            Some(0)
        }
        fn add_context(&mut self, _: &MappingContext) -> NvStatus {
            status::OK
        }
        fn lock_user_pages(&mut self, _: u64, _: u64, _: bool) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unlock_user_pages(&mut self, _: OsToken, _: u64, _: bool) {}
        fn lookup_user_io(&mut self, _: u64, _: u64) -> NvStatus {
            status::NOT_SUPPORTED
        }
        fn register_user_pages(
            &mut self,
            _: u32,
            _: OsToken,
            _: u64,
            _: bool,
        ) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unregister_user_pages(&mut self, _: u32, _: OsToken, _: u64) {}
        fn reserve_page_tables(&mut self, _: u32, _: u64, _: u64) -> NvStatus {
            status::OK
        }
        fn flush_gpu_cache(&mut self, _: u32) {}
        fn map_video(&mut self, _: u32, _: u64, _: u64, _: i32) -> Result<u64, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unmap_video(&mut self, _: u32, _: u64) {}
        fn kernel_read_u64(&self, _: OsToken, offset: u64) -> Option<u64> {
            let off = offset as usize;
            Some(u64::from_le_bytes(
                self.buf.get(off..off + 8)?.try_into().ok()?,
            ))
        }
        fn kernel_write(&mut self, _: u32, _: OsToken, offset: u64, bytes: &[u8]) -> NvStatus {
            let off = offset as usize;
            if off + bytes.len() <= self.buf.len() {
                self.buf[off..off + bytes.len()].copy_from_slice(bytes);
                status::OK
            } else {
                status::INVALID_ARGUMENT
            }
        }
    }

    let mut node = Box::new(Node::new());
    node.gpus.add(v100(0)).unwrap();
    node.gpu_open(0).unwrap();
    let mut os = BufOs {
        next_tok: 0,
        buf: [0u8; 4096],
    };
    let mut engine = NoEngine;
    let mut writes = UserWrites::default();
    let user = caller(11, true, 1);
    let client = root(&mut node, &user);
    let exec = |n: &mut Node,
                o: &mut BufOs,
                e: &mut NoEngine,
                esc: u32,
                top: &mut [u8],
                p: &mut [u8],
                w: &mut UserWrites| {
        let call = Call {
            caller: user,
            escape: esc,
            control_node: true,
        };
        assert_eq!(n.execute_full(o, e, &call, top, p, &mut [], w), 0);
    };
    let mut dev_p = device_block(client);
    let mut top = [0u8; 48];
    top[0..4].copy_from_slice(&client.to_le_bytes());
    top[4..8].copy_from_slice(&client.to_le_bytes());
    top[8..12].copy_from_slice(&0x101u32.to_le_bytes());
    top[12..16].copy_from_slice(&CLASS_DEVICE.to_le_bytes());
    top[16..24].copy_from_slice(&1u64.to_le_bytes());
    top[24..28].copy_from_slice(&(dev_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut dev_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    let mut sub_p = [0u8; 4];
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    top[12..16].copy_from_slice(&CLASS_SUBDEVICE.to_le_bytes());
    top[24..28].copy_from_slice(&4u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut sub_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    // GV100 0x2080_1352 reports caps = 0 (32-bit semaphores with maxSubmitted at +0x18, stride 0x20).
    let mut ctop = [0u8; 32];
    ctop[0..4].copy_from_slice(&client.to_le_bytes());
    ctop[4..8].copy_from_slice(&0x102u32.to_le_bytes());
    ctop[8..12].copy_from_slice(&0x2080_1352u32.to_le_bytes());
    ctop[16..24].copy_from_slice(&1u64.to_le_bytes());
    ctop[24..28].copy_from_slice(&32u32.to_le_bytes());
    let mut lp = [0u8; 32];
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_CONTROL,
        &mut ctop,
        &mut lp,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctop[28..32].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(lp[24..28].try_into().unwrap()), 0);

    let mut mem_p = [0u8; memory::PARAMS];
    mem_p[0..4].copy_from_slice(&0x7368_696du32.to_le_bytes());
    mem_p[24..28].copy_from_slice(&((1u32 << 25) | (1u32 << 27)).to_le_bytes());
    mem_p[64..72].copy_from_slice(&0x1000u64.to_le_bytes());
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x103u32.to_le_bytes());
    top[12..16].copy_from_slice(&memory::CLASS_SYSTEM.to_le_bytes());
    top[24..28].copy_from_slice(&(mem_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut mem_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    let mut ss_p = [0u8; 16];
    ss_p[0..4].copy_from_slice(&0x103u32.to_le_bytes());
    ss_p[4..8].copy_from_slice(&0x103u32.to_le_bytes());
    top[4..8].copy_from_slice(&0x102u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x104u32.to_le_bytes());
    top[12..16].copy_from_slice(&CLASS_SEMAPHORE_SURFACE.to_le_bytes());
    top[24..28].copy_from_slice(&16u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut ss_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    // Write >32-bit value 0x1_0000_0005 to slot 2 (byte offset 0x40, maxSubmitted at 0x58).
    // Place a sentinel in upper 32 bits 0x44..0x48 to verify 32-bit payload writes do not clobber it.
    os.buf[0x44..0x48].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    ctop[4..8].copy_from_slice(&0x104u32.to_le_bytes());
    ctop[8..12].copy_from_slice(&0x00da_0004u32.to_le_bytes());
    ctop[24..28].copy_from_slice(&16u32.to_le_bytes());
    let mut sp = [0u8; 16];
    sp[0..8].copy_from_slice(&2u64.to_le_bytes());
    sp[8..16].copy_from_slice(&0x1_0000_0005u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_CONTROL,
        &mut ctop,
        &mut sp,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctop[28..32].try_into().unwrap()), 0);
    // Low 32-bit payload written at 0x40, upper 32 bits at 0x44 unchanged, full 64-bit maxSubmitted at 0x58!
    assert_eq!(
        u32::from_le_bytes(os.buf[0x40..0x44].try_into().unwrap()),
        5
    );
    assert_eq!(
        u32::from_le_bytes(os.buf[0x44..0x48].try_into().unwrap()),
        0xdead_beef
    );
    assert_eq!(os.kernel_read_u64(1, 0x58), Some(0x1_0000_0005));

    // Auto-value-update waiter (pre=0x1_0000_0004 -> post=0x1_0000_0009, notify_handle=0) returns OK
    // and updates both maxSubmitted (+0x58) and 32-bit payload (+0x40) without clobbering 0x44..0x48.
    ctop[8..12].copy_from_slice(&0x00da_0003u32.to_le_bytes());
    ctop[24..28].copy_from_slice(&32u32.to_le_bytes());
    let mut wp = [0u8; 32];
    wp[0..8].copy_from_slice(&2u64.to_le_bytes());
    wp[8..16].copy_from_slice(&0x1_0000_0004u64.to_le_bytes());
    wp[16..24].copy_from_slice(&0x1_0000_0009u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_CONTROL,
        &mut ctop,
        &mut wp,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(ctop[28..32].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(os.buf[0x40..0x44].try_into().unwrap()),
        9
    );
    assert_eq!(
        u32::from_le_bytes(os.buf[0x44..0x48].try_into().unwrap()),
        0xdead_beef
    );
    assert_eq!(os.kernel_read_u64(1, 0x58), Some(0x1_0000_0009));
}

#[test]
fn map_memory_dma_dynamic_unaligned_and_turing_ctxdma_flags() {
    use crate::rmapi::channel::NoEngine;
    use crate::rmapi::memory::{self, Backing, MappingContext, OsMemory, OsToken};
    use crate::rmapi::status;
    use nv_rs_abi::NvStatus;

    struct DummyOs;
    impl OsMemory for DummyOs {
        fn alloc_pages(
            &mut self,
            _: u32,
            _: u64,
            _: u64,
            _: bool,
            _: u32,
            _: i32,
        ) -> Result<OsToken, NvStatus> {
            Ok(1)
        }
        fn free_pages(&mut self, _: u32, _: OsToken, _: u64, _: bool, _: u32) {}
        fn kernel_map(&mut self, _: u32, _: OsToken, _: u64) -> Result<(), NvStatus> {
            Ok(())
        }
        fn kernel_unmap(&mut self, _: u32, _: OsToken) {}
        fn user_map(
            &mut self,
            _: OsToken,
            _: u64,
            _: u32,
            _: u64,
            _: u32,
        ) -> Result<u64, NvStatus> {
            Ok(0x1000)
        }
        fn user_unmap(&mut self, _: OsToken, _: u64) {}
        fn match_offset(&mut self, _: OsToken, _: u64) -> Option<u64> {
            Some(0)
        }
        fn add_context(&mut self, _: &MappingContext) -> NvStatus {
            status::OK
        }
        fn lock_user_pages(&mut self, _: u64, _: u64, _: bool) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unlock_user_pages(&mut self, _: OsToken, _: u64, _: bool) {}
        fn lookup_user_io(&mut self, _: u64, _: u64) -> NvStatus {
            status::NOT_SUPPORTED
        }
        fn register_user_pages(
            &mut self,
            _: u32,
            _: OsToken,
            _: u64,
            _: bool,
        ) -> Result<OsToken, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unregister_user_pages(&mut self, _: u32, _: OsToken, _: u64) {}
        fn reserve_page_tables(&mut self, _: u32, _: u64, _: u64) -> NvStatus {
            status::OK
        }
        fn flush_gpu_cache(&mut self, _: u32) {}
        fn map_video(&mut self, _: u32, _: u64, _: u64, _: i32) -> Result<u64, NvStatus> {
            Err(status::NOT_SUPPORTED)
        }
        fn unmap_video(&mut self, _: u32, _: u64) {}
    }

    let mut node = Box::new(Node::new());
    let mut g = gsp_gpu(0, 0x0100, 0x2208, 0x1720_00a1);
    if let Some(ref mut facts) = g.facts {
        facts.video = Some(super::memory::VideoRegion {
            base: 0x0080_0000,
            last: 0x2_dff0_0000,
        });
    }
    node.gpus.add(g).unwrap();
    node.gpu_open(0).unwrap();

    let mut os = DummyOs;
    let mut engine = NoEngine;
    let mut writes = UserWrites::default();
    let user = caller(11, true, 1);
    let client = root(&mut node, &user);
    let exec = |n: &mut Node,
                o: &mut DummyOs,
                e: &mut NoEngine,
                esc: u32,
                top: &mut [u8],
                p: &mut [u8],
                w: &mut UserWrites| {
        let call = Call {
            caller: user,
            escape: esc,
            control_node: true,
        };
        assert_eq!(n.execute_full(o, e, &call, top, p, &mut [], w), 0);
    };

    // Allocate device (0x101), dynamic NV01_MEMORY_VIRTUAL (0x102),
    // and Turing+ block-linear CLASS_VIDEO (0x103).
    let mut dev_p = device_block(client);
    let mut top = [0u8; 48];
    top[0..4].copy_from_slice(&client.to_le_bytes());
    top[4..8].copy_from_slice(&client.to_le_bytes());
    top[8..12].copy_from_slice(&0x101u32.to_le_bytes());
    top[12..16].copy_from_slice(&CLASS_DEVICE.to_le_bytes());
    top[16..24].copy_from_slice(&1u64.to_le_bytes());
    top[24..28].copy_from_slice(&(dev_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut dev_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    let mut virt_p = [0u8; 24];
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    top[12..16].copy_from_slice(&0x70u32.to_le_bytes());
    top[24..28].copy_from_slice(&(virt_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut virt_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    let mut vid_p = [0u8; memory::PARAMS];
    vid_p[0..4].copy_from_slice(&0x474c_0000u32.to_le_bytes());
    // attr: FORMAT_BLOCK_LINEAR (bit 17 = 0x2_0000) | LOCATION_VIDMEM (0)
    vid_p[24..28].copy_from_slice(&0x0002_0000u32.to_le_bytes());
    vid_p[64..72].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x103u32.to_le_bytes());
    top[12..16].copy_from_slice(&memory::CLASS_VIDEO.to_le_bytes());
    top[24..28].copy_from_slice(&(vid_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut vid_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);
    // Turing+ CLASS_VIDEO normalizes 0xfe -> 0x06 (NV_MMU_PTE_KIND_GENERIC_MEMORY).
    assert_eq!(u32::from_le_bytes(vid_p[32..36].try_into().unwrap()), 0x06);
    assert!(matches!(
        node.classes.memory.find(client, 0x103).map(|m| m.backing),
        Some(Backing::Video { pte_kind: 0x06, .. })
    ));

    // NV01_CONTEXT_DMA (0x0002) stores ctxdma_flags, offset, and limit on Entry.
    let mut ctx_p = [0u8; 32];
    ctx_p[4..8].copy_from_slice(&0x2001_0000u32.to_le_bytes()); // BLOCKLINEAR
    ctx_p[8..12].copy_from_slice(&0x103u32.to_le_bytes());
    ctx_p[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    ctx_p[24..32].copy_from_slice(&0xefffu64.to_le_bytes());
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x104u32.to_le_bytes());
    top[12..16].copy_from_slice(&0x2u32.to_le_bytes());
    top[24..28].copy_from_slice(&(ctx_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut ctx_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);
    let ctx_entry = node.classes.find(client, 0x104).unwrap();
    assert_eq!(ctx_entry.ctxdma_flags, 0x2001_0000);
    assert_eq!(ctx_entry.ctxdma_offset, 0x1000);
    assert_eq!(ctx_entry.ctxdma_limit, 0xefff);

    // MAP_MEMORY_DMA (0x57) without DMA_OFFSET_FIXED: ignores uninitialized garbage in
    // dmaOffset, rounds unaligned (mem_offset=0x100, len=0x1234) up to page boundaries,
    // and returns aligned_va + page_off.
    let mut map_top = [0u8; 0x40];
    map_top[0..4].copy_from_slice(&client.to_le_bytes());
    map_top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    map_top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    map_top[12..16].copy_from_slice(&0x103u32.to_le_bytes());
    map_top[0x10..0x18].copy_from_slice(&0x100u64.to_le_bytes()); // mem_offset
    map_top[0x18..0x20].copy_from_slice(&0x1234u64.to_le_bytes()); // unrounded len
    map_top[0x20..0x24].copy_from_slice(&0x0008_0000u32.to_le_bytes()); // PTE_KIND_OVERRIDE
    map_top[0x28..0x2c].copy_from_slice(&0x00u32.to_le_bytes()); // kindOverride = PITCH (0)
    map_top[0x30..0x38].copy_from_slice(&0xdead_beef_1234_5677u64.to_le_bytes()); // garbage stack VA
    exec(
        &mut node,
        &mut os,
        &mut engine,
        0x57,
        &mut map_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(map_top[0x38..0x3c].try_into().unwrap()),
        0
    );
    let out_va = u64::from_le_bytes(map_top[0x30..0x38].try_into().unwrap());
    assert_eq!(out_va & 0xfff, 0x100);
    assert_ne!(out_va & !0xfff, 0xdead_beef_1234_5000);

    // MAP_MEMORY_DMA with NVOS46_FLAGS_DMA_OFFSET_FIXED (bit 15 = 0x8000) and mismatched
    // page offset fails with INVALID_ARGUMENT.
    let mut bad_top = [0u8; 0x40];
    bad_top[0..4].copy_from_slice(&client.to_le_bytes());
    bad_top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    bad_top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    bad_top[12..16].copy_from_slice(&0x103u32.to_le_bytes());
    bad_top[0x18..0x20].copy_from_slice(&0x1000u64.to_le_bytes());
    bad_top[0x20..0x24].copy_from_slice(&0x0000_8000u32.to_le_bytes()); // DMA_OFFSET_FIXED (bit 15)
    bad_top[0x30..0x38].copy_from_slice(&0x2_0000_0333u64.to_le_bytes()); // misaligned
    exec(
        &mut node,
        &mut os,
        &mut engine,
        0x57,
        &mut bad_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(bad_top[0x38..0x3c].try_into().unwrap()),
        status::INVALID_ARGUMENT.0
    );

    // MAP_MEMORY_DMA with NVOS46_FLAGS_DMA_OFFSET_FIXED (bit 15 = 0x8000) and aligned VA
    // on an un-ranged DMA handle selects fixed placement.
    let mut fixed_top = [0u8; 0x40];
    fixed_top[0..4].copy_from_slice(&client.to_le_bytes());
    fixed_top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    fixed_top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    fixed_top[12..16].copy_from_slice(&0x103u32.to_le_bytes());
    fixed_top[0x18..0x20].copy_from_slice(&0x1000u64.to_le_bytes());
    fixed_top[0x20..0x24].copy_from_slice(&0x0000_8000u32.to_le_bytes());
    fixed_top[0x30..0x38].copy_from_slice(&0x2_0000_0000u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        0x57,
        &mut fixed_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(fixed_top[0x38..0x3c].try_into().unwrap()),
        0
    );
    assert_eq!(
        u64::from_le_bytes(fixed_top[0x30..0x38].try_into().unwrap()),
        0x2_0000_0000
    );

    // MAP_MEMORY_DMA with bit 29 (NVOS46_FLAGS_DMA_UNICAST_REUSE_ALLOC) without bit 15
    // does not select fixed placement and allocates a dynamic VA instead.
    let mut reuse_top = [0u8; 0x40];
    reuse_top[0..4].copy_from_slice(&client.to_le_bytes());
    reuse_top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    reuse_top[8..12].copy_from_slice(&0x102u32.to_le_bytes());
    reuse_top[12..16].copy_from_slice(&0x103u32.to_le_bytes());
    reuse_top[0x18..0x20].copy_from_slice(&0x1000u64.to_le_bytes());
    reuse_top[0x20..0x24].copy_from_slice(&0x2000_0000u32.to_le_bytes()); // REUSE_ALLOC (bit 29)
    reuse_top[0x30..0x38].copy_from_slice(&0xdead_beef_1234_5677u64.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        0x57,
        &mut reuse_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(reuse_top[0x38..0x3c].try_into().unwrap()),
        0
    );
    let reuse_va = u64::from_le_bytes(reuse_top[0x30..0x38].try_into().unwrap());
    assert_eq!(reuse_va & 0xfff, 0);
    assert_ne!(reuse_va, 0xdead_beef_1234_5000);

    // Legacy RM_ALLOC_MEMORY class 0x3f (NV01_MEMORY_LOCAL_PRIVILEGED):
    // wrong allocation mode returns INVALID_FLAGS; valid ALLOC_NONE clears nonzero address.
    let dev_call = Call {
        caller: user,
        escape: escape::RM_ALLOC_MEMORY,
        control_node: false,
    };
    let mut bad_3f = [0u8; 56];
    bad_3f[0..4].copy_from_slice(&client.to_le_bytes());
    bad_3f[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    bad_3f[8..12].copy_from_slice(&0x13fu32.to_le_bytes());
    bad_3f[12..16].copy_from_slice(&0x3fu32.to_le_bytes());
    bad_3f[16..20].copy_from_slice(&0u32.to_le_bytes()); // missing ALLOC_NONE
    assert_eq!(
        node.execute_full(
            &mut os,
            &mut engine,
            &dev_call,
            &mut bad_3f,
            &mut [],
            &mut [],
            &mut writes,
        ),
        0
    );
    assert_eq!(
        u32::from_le_bytes(bad_3f[40..44].try_into().unwrap()),
        status::INVALID_FLAGS.0
    );

    let mut ok_3f = [0u8; 56];
    ok_3f[0..4].copy_from_slice(&client.to_le_bytes());
    ok_3f[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    ok_3f[8..12].copy_from_slice(&0x13fu32.to_le_bytes());
    ok_3f[12..16].copy_from_slice(&0x3fu32.to_le_bytes());
    ok_3f[16..20].copy_from_slice(&(1u32 << 16).to_le_bytes()); // NVOS02_FLAGS_ALLOC_NONE
    ok_3f[24..32].copy_from_slice(&0x1234_5678_9abc_def0u64.to_le_bytes()); // nonzero input addr
    assert_eq!(
        node.execute_full(
            &mut os,
            &mut engine,
            &dev_call,
            &mut ok_3f,
            &mut [],
            &mut [],
            &mut writes,
        ),
        0
    );
    assert_eq!(u32::from_le_bytes(ok_3f[40..44].try_into().unwrap()), 0);
    assert_eq!(
        u64::from_le_bytes(ok_3f[24..32].try_into().unwrap()),
        0,
        "class 0x3f ALLOC_NONE must clear the address field"
    );
    assert_eq!(
        u64::from_le_bytes(ok_3f[32..40].try_into().unwrap()),
        0xffff_ffff
    );

    // Turing+ CLASS_VIDEO (0x40) with attr=0 (PITCH) still chooses 0x06 (GENERIC_MEMORY),
    // matching memmgrChooseKind_TU102 (required by Vulkan VkDeviceMemory slabs).
    let mut slab_p = [0u8; memory::PARAMS];
    slab_p[0..4].copy_from_slice(&0x564b_0000u32.to_le_bytes());
    slab_p[64..72].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x105u32.to_le_bytes());
    top[12..16].copy_from_slice(&memory::CLASS_VIDEO.to_le_bytes());
    top[24..28].copy_from_slice(&(slab_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut slab_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);
    assert_eq!(u32::from_le_bytes(slab_p[32..36].try_into().unwrap()), 0x06);

    // Allocate a 0x90f1 VA space (0x107), then a Turing+ CLASS_VIRTUAL (0x50a0) DEPTH/Z24S8
    // range (0x106) and verify pte_kind=0x03 is recorded on Backing::Virtual for Vulkan
    // MAP_MEMORY_DMA with flags & 0x8 (virtmemMapTo_IMPL 0x300210).
    let mut vas_p = [0u8; 56];
    vas_p[0..4].copy_from_slice(&0u32.to_le_bytes()); // index
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x107u32.to_le_bytes());
    top[12..16].copy_from_slice(&0x90f1u32.to_le_bytes());
    top[24..28].copy_from_slice(&(vas_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut vas_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);

    let mut vdepth_p = [0u8; memory::PARAMS];
    vdepth_p[0..4].copy_from_slice(&0x564b_0000u32.to_le_bytes());
    vdepth_p[4..8].copy_from_slice(&1u32.to_le_bytes()); // NVOS32_TYPE_DEPTH
    vdepth_p[8..12].copy_from_slice(&memory::FLAG_VIRTUAL.to_le_bytes());
    vdepth_p[24..28].copy_from_slice(&0x000a_0004u32.to_le_bytes()); // DEPTH_32 | Z24S8
    vdepth_p[64..72].copy_from_slice(&0x0001_0000u64.to_le_bytes());
    vdepth_p[108..112].copy_from_slice(&0x107u32.to_le_bytes()); // hVASpace
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x106u32.to_le_bytes());
    top[12..16].copy_from_slice(&memory::CLASS_VIRTUAL.to_le_bytes());
    top[24..28].copy_from_slice(&(vdepth_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut vdepth_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(vdepth_p[32..36].try_into().unwrap()),
        0x03
    );
    assert!(matches!(
        node.classes.memory.find(client, 0x106).map(|m| m.backing),
        Some(Backing::Virtual {
            pte_kind: 0x03,
            sparse: false,
            ..
        })
    ));

    // Allocate a FLAG_SPARSE | FLAG_VIRTUAL range (0x108) and verify sparse=true is recorded.
    let mut vsparse_p = [0u8; memory::PARAMS];
    vsparse_p[0..4].copy_from_slice(&0x564b_0000u32.to_le_bytes());
    vsparse_p[8..12].copy_from_slice(&(memory::FLAG_VIRTUAL | memory::FLAG_SPARSE).to_le_bytes());
    vsparse_p[64..72].copy_from_slice(&0x0010_0000u64.to_le_bytes());
    vsparse_p[108..112].copy_from_slice(&0x107u32.to_le_bytes());
    top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    top[8..12].copy_from_slice(&0x108u32.to_le_bytes());
    top[12..16].copy_from_slice(&memory::CLASS_VIRTUAL.to_le_bytes());
    top[24..28].copy_from_slice(&(vsparse_p.len() as u32).to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        escape::RM_ALLOC,
        &mut top,
        &mut vsparse_p,
        &mut writes,
    );
    assert_eq!(u32::from_le_bytes(top[40..44].try_into().unwrap()), 0);
    assert!(matches!(
        node.classes.memory.find(client, 0x108).map(|m| m.backing),
        Some(Backing::Virtual {
            pte_kind: 0x06,
            sparse: true,
            range: Some(_),
            ..
        })
    ));

    // MAP_MEMORY_DMA with mutually exclusive flags 0x0008_0008 fails with INVALID_ARGUMENT.
    let mut conflict_top = [0u8; 0x40];
    conflict_top[0..4].copy_from_slice(&client.to_le_bytes());
    conflict_top[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    conflict_top[8..12].copy_from_slice(&0x106u32.to_le_bytes());
    conflict_top[12..16].copy_from_slice(&0x105u32.to_le_bytes());
    conflict_top[0x18..0x20].copy_from_slice(&0x1000u64.to_le_bytes());
    conflict_top[0x20..0x24].copy_from_slice(&0x0008_0008u32.to_le_bytes());
    exec(
        &mut node,
        &mut os,
        &mut engine,
        0x57,
        &mut conflict_top,
        &mut [],
        &mut writes,
    );
    assert_eq!(
        u32::from_le_bytes(conflict_top[0x38..0x3c].try_into().unwrap()),
        status::INVALID_ARGUMENT.0
    );
}

#[test]
fn gv11b_volta_device_and_subdevice_controls_succeed_while_unidentified_is_rejected() {
    use crate::rmapi::client::UserWrites;
    use crate::rmapi::escape;
    use crate::rmapi::node::{Call, ControlNode, Step};
    use crate::rmapi::server::Caller;
    use crate::rmapi::system::Gpu;
    use crate::rmapi::vaspace::{CLASS_VASPACE, CMD_VA_CAPS, PARAMS_BYTES, VA_CAPS_BYTES};
    use nv_rs_abi::{CardInfo, PciInfo, RmControl, Wire};

    let run_for_boot0 = |boot0: u32, device_id: u16| -> (GpuFacts, u32, u32, u32, u32, u32) {
        let mut node = ControlNode::<8, 64>::new();
        let gpu_id = u32::from(device_id);
        let facts = GpuFacts::new(boot0, (u32::from(device_id) << 16) | 0x10de, 0, boot0 as u8);
        let facts_copy = facts;
        node.gpus
            .add(Gpu {
                card: CardInfo {
                    valid: 0,
                    pci_info: PciInfo {
                        domain: 0,
                        bus: 0,
                        slot: 0,
                        function: 0,
                        vendor_id: 0x10de,
                        device_id,
                    },
                    gpu_id,
                    interrupt_line: 0,
                    reg_address: 0x1700_0000,
                    reg_size: 0x0100_0000,
                    fb_address: 0,
                    fb_size: 0,
                    minor_number: 0,
                    dev_name: [0; 10],
                },
                extra: 0,
                excluded: false,
                attached: None,
                facts: Some(facts),
                opens: 0,
            })
            .unwrap();
        node.gpu_open(0).unwrap();

        let who = Caller {
            owner: 1,
            pid: 1,
            admin: false,
            gpu_access: 1,
            pinned: false,
        };
        let mut exec = |esc: u32, top: &mut [u8], params: &mut [u8]| -> i32 {
            let call = Call {
                caller: who,
                escape: esc,
                control_node: true,
            };
            let mut writes = UserWrites::default();
            match node.prepare(&call, top) {
                Step::Finish(rc) => rc,
                Step::Copy { .. } => node.execute(&call, top, params, &mut writes),
            }
        };

        let mut root_req = [0u8; 0x30];
        assert_eq!(exec(escape::RM_ALLOC, &mut root_req, &mut []), 0);
        let client = u32::from_le_bytes(root_req[8..12].try_into().unwrap());

        let mut dev_params = [0u8; 56];
        dev_params[4..8].copy_from_slice(&client.to_le_bytes());
        dev_params[48] = 2;
        let mut dev_req = [0u8; 0x30];
        dev_req[0..4].copy_from_slice(&client.to_le_bytes());
        dev_req[4..8].copy_from_slice(&client.to_le_bytes());
        dev_req[12..16].copy_from_slice(&0x80u32.to_le_bytes());
        dev_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        assert_eq!(exec(escape::RM_ALLOC, &mut dev_req, &mut dev_params), 0);
        let device = u32::from_le_bytes(dev_req[8..12].try_into().unwrap());

        let mut sub_params = [0u8; 4];
        let mut sub_req = [0u8; 0x30];
        sub_req[0..4].copy_from_slice(&client.to_le_bytes());
        sub_req[4..8].copy_from_slice(&device.to_le_bytes());
        sub_req[12..16].copy_from_slice(&0x2080u32.to_le_bytes());
        sub_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        assert_eq!(exec(escape::RM_ALLOC, &mut sub_req, &mut sub_params), 0);
        let subdevice = u32::from_le_bytes(sub_req[8..12].try_into().unwrap());

        let mut va_params = [0u8; PARAMS_BYTES];
        let mut va_req = [0u8; 0x30];
        va_req[0..4].copy_from_slice(&client.to_le_bytes());
        va_req[4..8].copy_from_slice(&device.to_le_bytes());
        va_req[12..16].copy_from_slice(&CLASS_VASPACE.to_le_bytes());
        va_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        assert_eq!(exec(escape::RM_ALLOC, &mut va_req, &mut va_params), 0);
        let vaspace = u32::from_le_bytes(va_req[8..12].try_into().unwrap());
        let st_va_alloc = u32::from_le_bytes(va_req[40..44].try_into().unwrap());

        let mut ctrl = |obj: u32, cmd: u32, params: &mut [u8]| -> u32 {
            let mut top = [0u8; RmControl::SIZE];
            RmControl {
                h_client: client,
                h_object: obj,
                cmd,
                flags: 0,
                params: 0x1000,
                params_size: params.len() as u32,
                status: 0,
            }
            .encode(&mut top)
            .unwrap();
            assert_eq!(exec(escape::RM_CONTROL, &mut top, params), 0);
            RmControl::decode(&top).unwrap().status
        };

        let mut p_num_sub = [0u8; 4];
        let st_num_sub = ctrl(device, CMD_NUM_SUBDEVICES, &mut p_num_sub);
        let num_sub = u32::from_le_bytes(p_num_sub);

        let mut p_mfg = [0u8; 4];
        let st_mfg = ctrl(subdevice, CMD_MC_GET_MANUFACTURER, &mut p_mfg);

        let mut va_caps = [0u8; VA_CAPS_BYTES];
        va_caps[164..168].copy_from_slice(&vaspace.to_le_bytes());
        let st_va_caps = ctrl(device, CMD_VA_CAPS, &mut va_caps);

        (
            facts_copy,
            st_num_sub,
            num_sub,
            st_mfg,
            st_va_alloc,
            st_va_caps,
        )
    };

    let (gv100, st_sub_100, num_100, st_mfg_100, st_va_100, st_caps_100) =
        run_for_boot0(0x1400_00a1, 0x1db5);
    assert!(gv100.is_gv100());
    assert!(!gv100.is_gv11b());
    assert!(gv100.is_volta());
    assert_eq!(st_sub_100, status::OK.0);
    assert_eq!(num_100, 1);
    assert_eq!(st_mfg_100, status::OK.0);
    assert_eq!(st_va_100, status::OK.0);
    assert_eq!(st_caps_100, status::OK.0);

    let (gv11b, st_sub_11b, num_11b, st_mfg_11b, st_va_11b, st_caps_11b) =
        run_for_boot0(0x15b0_00a2, 0x15b0);
    assert!(!gv11b.is_gv100());
    assert!(gv11b.is_gv11b());
    assert!(gv11b.is_volta());
    assert_eq!(st_sub_11b, status::OK.0);
    assert_eq!(num_11b, 1);
    assert_eq!(st_mfg_11b, status::OK.0);
    assert_eq!(st_va_11b, status::OK.0);
    assert_eq!(st_caps_11b, status::OK.0);

    let (unidentified, st_sub_other, _, st_mfg_other, st_va_other, st_caps_other) =
        run_for_boot0(0, 0x1e04);
    assert!(!unidentified.is_volta());
    assert_eq!(st_sub_other, status::NOT_SUPPORTED.0);
    assert_eq!(st_mfg_other, status::NOT_SUPPORTED.0);
    assert_eq!(st_va_other, status::NOT_SUPPORTED.0);
    assert_eq!(st_caps_other, status::NOT_SUPPORTED.0);
}

#[test]
fn gv100_get_pids_and_get_pid_info_report_processes_and_vram() {
    use crate::rmapi::pid_info as pi;

    let mut node = Box::new(Node::new());
    let mut gpu = v100(0);
    let mut facts = GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1);
    facts.video = Some(crate::rmapi::memory::VideoRegion {
        base: 0,
        last: (32u64 << 30) - 1,
    });
    gpu.facts = Some(facts);
    node.gpus.add(gpu).unwrap();
    node.gpu_open(0).unwrap();

    let c1 = Caller {
        pid: 4100,
        ..caller(1, false, 1)
    };
    let c2 = Caller {
        pid: 4200,
        ..caller(2, false, 1)
    };

    let mut alloc_subdev = |who: Caller| -> (u32, u32, u32) {
        let client = root(&mut node, &who);
        let mut dev_req = [0u8; 0x30];
        dev_req[0..4].copy_from_slice(&client.to_le_bytes());
        dev_req[4..8].copy_from_slice(&client.to_le_bytes());
        dev_req[12..16].copy_from_slice(&CLASS_DEVICE.to_le_bytes());
        dev_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        let mut dev_params = device_block(client).to_vec();
        let (rc, reply) = escape_call(
            &mut node,
            &Call {
                caller: who,
                escape: escape::RM_ALLOC,
                control_node: true,
            },
            &dev_req,
            &mut dev_params,
        );
        assert_eq!((rc, word(&reply, 40)), (0, status::OK.0));
        let dev = word(&reply, 8);

        let mut sub_req = [0u8; 0x30];
        sub_req[0..4].copy_from_slice(&client.to_le_bytes());
        sub_req[4..8].copy_from_slice(&dev.to_le_bytes());
        sub_req[12..16].copy_from_slice(&CLASS_SUBDEVICE.to_le_bytes());
        sub_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
        let mut sub_params = std::vec![0u8; 4];
        let (rc, reply) = escape_call(
            &mut node,
            &Call {
                caller: who,
                escape: escape::RM_ALLOC,
                control_node: true,
            },
            &sub_req,
            &mut sub_params,
        );
        assert_eq!((rc, word(&reply, 40)), (0, status::OK.0));
        let sub = word(&reply, 8);
        (client, dev, sub)
    };

    let (client1, dev1, sub1) = alloc_subdev(c1);
    let _ = alloc_subdev(c2);

    // Allocate 4 MiB video memory (class 0x40) for client1 (PID 4100) via NV_ESC_RM_ALLOC.
    let mut vid_req = [0u8; 0x30];
    vid_req[0..4].copy_from_slice(&client1.to_le_bytes());
    vid_req[4..8].copy_from_slice(&dev1.to_le_bytes());
    vid_req[8..12].copy_from_slice(&0x300u32.to_le_bytes());
    vid_req[12..16].copy_from_slice(&0x40u32.to_le_bytes());
    vid_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    let mut vid_params = std::vec![0u8; crate::rmapi::memory::PARAMS];
    vid_params[0..4].copy_from_slice(&client1.to_le_bytes()); // owner
    vid_params[64..72].copy_from_slice(&(4u64 << 20).to_le_bytes()); // size
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_ALLOC,
            control_node: true,
        },
        &vid_req,
        &mut vid_params,
    );
    assert_eq!((rc, word(&reply, 40)), (0, status::OK.0));

    // 1. NV2080_CTRL_CMD_GPU_GET_PIDS (0x2080_018d) for NV20_SUBDEVICE_0 (0x2080) lists both PIDs.
    let mut pids_params = std::vec![0u8; pi::GET_PIDS_PARAMS];
    pids_params[4..8].copy_from_slice(&0x2080u32.to_le_bytes());
    let mut ctrl_top = [0u8; 32];
    ctrl_top[0..4].copy_from_slice(&client1.to_le_bytes());
    ctrl_top[4..8].copy_from_slice(&sub1.to_le_bytes());
    ctrl_top[8..12].copy_from_slice(&pi::CMD_GET_PIDS.to_le_bytes());
    ctrl_top[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&(pi::GET_PIDS_PARAMS as u32).to_le_bytes());
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &ctrl_top,
        &mut pids_params,
    );
    assert_eq!((rc, word(&reply, 28)), (0, status::OK.0));
    assert_eq!(word(&pids_params, 8), 2);
    let mut got_pids = [word(&pids_params, 12), word(&pids_params, 16)];
    got_pids.sort();
    assert_eq!(got_pids, [4100, 4200]);

    // 2. NV2080_CTRL_CMD_GPU_GET_PID_INFO (0x2080_018e) reports 4 MiB private VRAM for PID 4100.
    let mut info_params = std::vec![0u8; pi::GET_PID_INFO_PARAMS];
    info_params[0..4].copy_from_slice(&2u32.to_le_bytes());
    info_params[8..12].copy_from_slice(&4100u32.to_le_bytes());
    info_params[80..84].copy_from_slice(&4200u32.to_le_bytes());
    ctrl_top[8..12].copy_from_slice(&pi::CMD_GET_PID_INFO.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&(pi::GET_PID_INFO_PARAMS as u32).to_le_bytes());
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &ctrl_top,
        &mut info_params,
    );
    assert_eq!((rc, word(&reply, 28)), (0, status::OK.0));
    assert_eq!(word(&info_params, 16), status::OK.0);
    assert_eq!(
        u64::from_le_bytes(info_params[24..32].try_into().unwrap()),
        4u64 << 20
    );
    assert_eq!(word(&info_params, 88), status::OK.0);
    assert_eq!(
        u64::from_le_bytes(info_params[96..104].try_into().unwrap()),
        0
    );
}

#[test]
fn deprecated_v1_nvdec_get_caps_and_perf_get_level_info_match_580_178_04() {
    use crate::rmapi::channel::NoEngine;
    use crate::rmapi::memory::NoOs;

    let mut node = Box::new(Node::new());
    let mut gpu = v100(0);
    gpu.facts = Some(GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1));
    node.gpus.add(gpu).unwrap();
    node.gpu_open(0).unwrap();
    let c1 = caller(1, false, 1);

    let client = root(&mut node, &c1);

    let mut dev_req = [0u8; 0x30];
    dev_req[0..4].copy_from_slice(&client.to_le_bytes());
    dev_req[4..8].copy_from_slice(&client.to_le_bytes());
    dev_req[12..16].copy_from_slice(&CLASS_DEVICE.to_le_bytes());
    dev_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    let mut dev_params = device_block(client).to_vec();
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_ALLOC,
            control_node: true,
        },
        &dev_req,
        &mut dev_params,
    );
    assert_eq!((rc, word(&reply, 40)), (0, status::OK.0));
    let dev = word(&reply, 8);

    let mut sub_req = [0u8; 0x30];
    sub_req[0..4].copy_from_slice(&client.to_le_bytes());
    sub_req[4..8].copy_from_slice(&dev.to_le_bytes());
    sub_req[12..16].copy_from_slice(&CLASS_SUBDEVICE.to_le_bytes());
    sub_req[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    let mut sub_params = std::vec![0u8; 4];
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_ALLOC,
            control_node: true,
        },
        &sub_req,
        &mut sub_params,
    );
    assert_eq!((rc, word(&reply, 40)), (0, status::OK.0));
    let sub = word(&reply, 8);

    // 1. 0x0080_1c01 NV0080_CTRL_CMD_NVDEC_GET_CAPS (`_nv012973rm`, 24 B):
    //    capsTblSize == 8 with non-null capsTbl populates nested [0x01, 0, 0, 0, 0x16, 0, 0, 0].
    let mut nvdec_p = [0u8; 24];
    nvdec_p[0..4].copy_from_slice(&8u32.to_le_bytes());
    nvdec_p[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
    let mut ctrl_top = [0u8; 32];
    ctrl_top[0..4].copy_from_slice(&client.to_le_bytes());
    ctrl_top[4..8].copy_from_slice(&dev.to_le_bytes());
    ctrl_top[8..12].copy_from_slice(&0x0080_1c01u32.to_le_bytes());
    ctrl_top[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&24u32.to_le_bytes());
    let nested = Node::nested_plan(&ctrl_top, &nvdec_p);
    assert_eq!(nested.map(|n| n.len), Some(8));
    let mut caps_buf = [0xffu8; 8];
    let mut writes = UserWrites::new();
    let rc = node.execute_full(
        &mut NoOs,
        &mut NoEngine,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &mut ctrl_top,
        &mut nvdec_p,
        &mut caps_buf,
        &mut writes,
    );
    assert_eq!((rc, word(&ctrl_top, 28)), (0, status::OK.0));
    assert_eq!(caps_buf, [0x01, 0, 0, 0, 0x16, 0, 0, 0]);

    // Invalid capsTblSize != 8 returns INVALID_ARGUMENT.
    nvdec_p[0..4].copy_from_slice(&4u32.to_le_bytes());
    ctrl_top[28..32].fill(0);
    let rc = node.execute_full(
        &mut NoOs,
        &mut NoEngine,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &mut ctrl_top,
        &mut nvdec_p,
        &mut [],
        &mut writes,
    );
    assert_eq!((rc, word(&ctrl_top, 28)), (0, status::INVALID_ARGUMENT.0));

    // 2. 0x2080_2002 NV2080_CTRL_CMD_PERF_GET_LEVEL_INFO (`_nv012984rm`, 24 B):
    //    size > 32 -> INVALID_ARGUMENT; valid size -> delegates to 0x2080_200b (NOT_SUPPORTED).
    let mut perf_p = std::vec![0u8; 24];
    perf_p[16..20].copy_from_slice(&33u32.to_le_bytes());
    ctrl_top = [0u8; 32];
    ctrl_top[0..4].copy_from_slice(&client.to_le_bytes());
    ctrl_top[4..8].copy_from_slice(&sub.to_le_bytes());
    ctrl_top[8..12].copy_from_slice(&0x2080_2002u32.to_le_bytes());
    ctrl_top[16..24].copy_from_slice(&0x1000u64.to_le_bytes());
    ctrl_top[24..28].copy_from_slice(&24u32.to_le_bytes());
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &ctrl_top,
        &mut perf_p,
    );
    assert_eq!((rc, word(&reply, 28)), (0, status::INVALID_ARGUMENT.0));

    perf_p[16..20].copy_from_slice(&0u32.to_le_bytes());
    let (rc, reply) = escape_call(
        &mut node,
        &Call {
            caller: c1,
            escape: escape::RM_CONTROL,
            control_node: true,
        },
        &ctrl_top,
        &mut perf_p,
    );
    assert_eq!((rc, word(&reply, 28)), (0, status::NOT_SUPPORTED.0));
}

#[test]
fn first_subdevice_for_gpu_matches_gpu_id_zero_exactly() {
    let mut node = Node::new();
    node.classes
        .insert_entry(Entry {
            client: 0xc1d0_0001,
            handle: 0x2081,
            parent: 0x8001,
            kind: Kind::Subdevice,
            gpu_id: 1,
            instance: 1,
            cache_instance: None,
            watchdog: crate::rmapi::providers::kernel_rc::Requests::default(),
            va_mode: 0,
            va_plain: false,
            ctxdma_flags: 0,
            ctxdma_offset: 0,
            ctxdma_limit: 0,
            is_notifier: false,
        })
        .unwrap();
    // Exact lookup for GPU 0 must NOT return GPU 1's subdevice.
    assert_eq!(
        node.classes.first_subdevice_for_gpu(0xc1d0_0001, Some(0)),
        None
    );
    // Explicit wildcard (`None`) still matches any GPU.
    assert_eq!(
        node.classes.first_subdevice_for_gpu(0xc1d0_0001, None),
        Some(0x2081)
    );
    // Once GPU 0 has its own subdevice, `Some(0)` returns GPU 0's subdevice.
    node.classes
        .insert_entry(Entry {
            client: 0xc1d0_0001,
            handle: 0x2080,
            parent: 0x8000,
            kind: Kind::Subdevice,
            gpu_id: 0,
            instance: 0,
            cache_instance: None,
            watchdog: crate::rmapi::providers::kernel_rc::Requests::default(),
            va_mode: 0,
            va_plain: false,
            ctxdma_flags: 0,
            ctxdma_offset: 0,
            ctxdma_limit: 0,
            is_notifier: false,
        })
        .unwrap();
    assert_eq!(
        node.classes.first_subdevice_for_gpu(0xc1d0_0001, Some(0)),
        Some(0x2080)
    );
    assert_eq!(
        node.classes.first_subdevice_for_gpu(0xc1d0_0001, Some(1)),
        Some(0x2081)
    );
}

/// Both strings as stock 580.178.04 returns them on a physical Tesla P40.
#[test]
fn tesla_p40_name_strings_match_stock() {
    use crate::rmapi::gpu::{gpu_name_string, gpu_short_name_string};

    let p40 = GpuFacts::new(0x1320_00a1, 0x1b38_10de, 0x11d9_10de, 0xa1);
    let mut name = [0xaau8; 132];
    name[..4].fill(0);
    assert_eq!(gpu_name_string(&p40, &mut name), status::OK);
    assert_eq!(&name[4..14], b"Tesla P40\0");

    let mut short = [0xaau8; 64];
    assert_eq!(gpu_short_name_string(&p40, &mut short), status::OK);
    assert_eq!(&short[..10], b"GP102GL-A\0");

    // TITAN Xp (0x1b02) resolves its stock product-table name; an unlisted GP102 ID
    // falls back to the generic Pascal string while keeping the GP10x short name.
    let titan_xp = GpuFacts::new(0x1320_00a1, 0x1b02_10de, 0, 0xa1);
    assert_eq!(gpu_name_string(&titan_xp, &mut name), status::OK);
    assert_eq!(&name[4..20], b"NVIDIA TITAN Xp\0");

    let unlisted = GpuFacts::new(0x1320_00a1, 0x1bff_10de, 0, 0xa1);
    assert_eq!(gpu_name_string(&unlisted, &mut name), status::OK);
    assert_eq!(&name[4..24], b"NVIDIA Pascal GP10x\0");
    assert_eq!(gpu_short_name_string(&unlisted, &mut short), status::OK);
    assert_eq!(&short[..6], b"GP10x\0");
}

/// Product-table name resolution covers Ada (RTX 4070 Ti SUPER 0x2705, #533),
/// CMP unlock SKUs (CMP 100-210 0x1df4, #399), subsystem-specific SKUs,
/// UTF-16LE output (`flags == 1`), and architecture fallback for unlisted IDs.
#[test]
fn product_table_gpu_name_strings_resolve_stock_and_subsystem_names() {
    use crate::rmapi::gpu::gpu_name_string;

    let cases: &[(u32, u32, u32, &[u8])] = &[
        // Ada Lovelace AD103: GeForce RTX 4070 Ti SUPER (#533)
        (
            0x1930_00a1,
            0x2705_10de,
            0,
            b"NVIDIA GeForce RTX 4070 Ti SUPER",
        ),
        // Ada Lovelace AD102: GeForce RTX 4090
        (0x1920_00a1, 0x2684_10de, 0, b"NVIDIA GeForce RTX 4090"),
        // Volta CMP 100-210 12 GB (#399, CMP_UNLOCK_PRODUCTS fallback)
        (
            0x1400_00a1,
            0x1df4_10de,
            0,
            b"NVIDIA CMP 100-210 (GV100 Unlocked)",
        ),
        // Subsystem-specific SKU: Tesla V100-SXM2-32GB-LS (subvendor 0x10de, subdevice 0x1308)
        (
            0x1400_00a1,
            0x1db5_10de,
            0x1308_10de,
            b"Tesla V100-SXM2-32GB-LS",
        ),
        // Subsystem-specific SKU: GA107M RTX 3050 Laptop GPU
        (
            0x1770_00a1,
            0x25a2_10de,
            0x0b19_1028,
            b"NVIDIA GeForce RTX 3050 Laptop GPU",
        ),
        // Blackwell GB202: GeForce RTX 5090
        (0x1b20_00a1, 0x2b85_10de, 0, b"NVIDIA GeForce RTX 5090"),
        // Unlisted Ada device falls back to architecture name
        (0x1930_00a1, 0x27ff_10de, 0, b"NVIDIA Ada Lovelace AD10x"),
    ];
    for &(boot0, pci_dev, pci_sub, expected) in cases {
        let gpu = GpuFacts::new(boot0, pci_dev, pci_sub, 0xa1);
        let mut ascii = [0xaa_u8; 132];
        ascii[..4].fill(0);
        assert_eq!(gpu_name_string(&gpu, &mut ascii), status::OK);
        let nul = ascii[4..].iter().position(|&b| b == 0).unwrap();
        assert_eq!(&ascii[4..4 + nul], expected);
        assert!(ascii[4 + nul..].iter().all(|&b| b == 0));
    }

    // UTF-16LE encoding (flags == 1) for RTX 4070 Ti SUPER (0x2705)
    let rtx4070tis = GpuFacts::new(0x1930_00a1, 0x2705_10de, 0, 0xa1);
    let mut wide = [0xaa_u8; 132];
    wide[..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(gpu_name_string(&rtx4070tis, &mut wide), status::OK);
    let expected = b"NVIDIA GeForce RTX 4070 Ti SUPER";
    for (i, &b) in expected.iter().enumerate() {
        assert_eq!(wide[4 + 2 * i], b);
        assert_eq!(wide[4 + 2 * i + 1], 0);
    }
    assert_eq!(wide[4 + 2 * expected.len()], 0);
    assert_eq!(wide[4 + 2 * expected.len() + 1], 0);
}

/// Both strings as stock 580.196.07 returns them on a GeForce GTX 1080 Ti
/// (ASUS `1043:85f1`, VBIOS 86.02.39.00.54; userspace ioctl capture of `cuInit`
/// and `nvidia-smi`, reported on #545).
#[test]
fn gtx_1080_ti_name_strings_match_stock() {
    use crate::rmapi::gpu::{gpu_name_string, gpu_short_name_string};

    let gtx1080ti = GpuFacts::new(0x1320_00a1, 0x1b06_10de, 0x85f1_1043, 0xa1);
    let mut name = [0xaau8; 132];
    name[..4].fill(0);
    assert_eq!(gpu_name_string(&gtx1080ti, &mut name), status::OK);
    assert_eq!(&name[..4], &[0, 0, 0, 0]);
    assert_eq!(&name[4..31], b"NVIDIA GeForce GTX 1080 Ti\0");
    assert!(name[31..].iter().all(|&b| b == 0));

    let mut short = [0xaau8; 64];
    assert_eq!(gpu_short_name_string(&gtx1080ti, &mut short), status::OK);
    assert_eq!(&short[..8], b"GP102-A\0");
    assert!(short[8..].iter().all(|&b| b == 0));
}

#[test]
fn gv11b_sm72_identity_and_ce_caps_match_xavier() {
    use crate::rmapi::gpu::{
        ce_all_caps_for_arch, gpu_name_string, gpu_short_name_string, gr_arch_sm_params,
        gr_global_sm_order_for_arch, gr_info_for_arch,
    };
    use crate::rmapi::providers::kernel_ce::{CeMapping, GRCE_COUNT, PCE_COUNT};

    let arch = [0x150, 0xb, 0xa2];
    assert_eq!(gr_arch_sm_params(arch), (2, 0x702));

    let fs = GrFloorsweeping {
        gpc_mask: 0x1,
        tpc_masks: [0xf, 0, 0, 0, 0, 0, 0, 0],
    };
    let mut params = [0u8; 16];
    params[0..4].copy_from_slice(&4u32.to_le_bytes());
    params[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
    let mut nested = [0u8; 32];
    for (i, idx) in [0x07u32, 0x08, 0x09, 0x0c].into_iter().enumerate() {
        nested[8 * i..8 * i + 4].copy_from_slice(&idx.to_le_bytes());
    }
    assert_eq!(
        gr_info_for_arch(arch, &fs, &params, &mut nested),
        status::OK
    );
    let got: [u32; 4] =
        [0, 1, 2, 3].map(|i| u32::from_le_bytes(nested[8 * i + 4..8 * i + 8].try_into().unwrap()));
    assert_eq!(got, [1, 8, 4, 0x702]);

    let mut sm_order = [0u8; 9240];
    assert_eq!(
        gr_global_sm_order_for_arch(arch, &fs, &mut sm_order),
        status::OK
    );
    assert_eq!(u16::from_le_bytes([sm_order[0x2400], sm_order[0x2401]]), 8);
    assert_eq!(u16::from_le_bytes([sm_order[0x2402], sm_order[0x2403]]), 4);

    let facts = GpuFacts::new(0x15b0_00a2, 0x15b0_10de, 0x15b0_10de, 0xa2);
    let mut name_params = [0u8; 132];
    assert_eq!(gpu_name_string(&facts, &mut name_params), status::OK);
    let nul = name_params[4..].iter().position(|&b| b == 0).unwrap();
    assert_eq!(
        &name_params[4..4 + nul],
        b"NVIDIA Jetson AGX Xavier (GV11B)"
    );

    let mut short = [0u8; 64];
    assert_eq!(gpu_short_name_string(&facts, &mut short), status::OK);
    let snul = short.iter().position(|&b| b == 0).unwrap();
    assert_eq!(&short[..snul], b"GV11B");

    let mut regs = [0xbadf_1000u32; PCE_COUNT + GRCE_COUNT];
    regs[0] = 2;
    regs[1] = 3;
    regs[9] = 0x4000_0002;
    regs[10] = 0x4000_0003;
    let ce = CeMapping::from_registers_for_arch(arch, &regs).unwrap();
    assert_eq!((!ce.stubbed()) & 0x1ff, 0x0f);
    let mut ce_caps = [0u8; 136];
    assert_eq!(
        ce_all_caps_for_arch(arch, 0xff, &ce, &mut ce_caps),
        status::OK
    );
    assert_eq!(ce_caps[0x80], 0x0f);

    let mut partial = [0xbadf_1000u32; PCE_COUNT + GRCE_COUNT];
    partial[0] = 2;
    partial[1] = 3;
    let partial_ce = CeMapping::from_registers_for_arch(arch, &partial).unwrap();
    let mut partial_caps = [0u8; 136];
    assert_eq!(
        ce_all_caps_for_arch(arch, 0, &partial_ce, &mut partial_caps),
        status::OK
    );
    assert_eq!(partial_caps[0x80], 0x0c);
    assert_eq!(&partial_caps[0..4], &[0, 0, 0, 0]);
    assert_eq!(
        u16::from_le_bytes([partial_caps[4], partial_caps[5]]),
        0x03e4
    );
    assert_eq!(
        u16::from_le_bytes([partial_caps[6], partial_caps[7]]),
        0x03e8
    );
}

#[test]
fn gv11b_facts_initialize_xavier_15w_power_limit_default() {
    let gv11b = GpuFacts::new(0x15b0_00a2, 0x15b0_10de, 0x15b0_10de, 0xa2);
    assert_eq!(gv11b.power_limit_mw, 15_000);

    let gv100 = GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0x1249_10de, 0xa1);
    assert_eq!(gv100.power_limit_mw, 300_000);
}

/// Runs `cmd` on a fresh subdevice of a GPU with the given `PMC_BOOT_0` and PCI device id,
/// with a caller-filled parameter block, and returns `(status, reply)`.
fn subdevice_control_on(boot0: u32, device_id: u16, cmd: u32, params: Vec<u8>) -> (u32, Vec<u8>) {
    subdevice_control_on_gpu(boot0, device_id, false, cmd, params)
}

/// As `subdevice_control_on`, with the GPU's virtual flag (`GpuProps::is_virtual`, GPU+0xe00).
fn subdevice_control_on_gpu(
    boot0: u32,
    device_id: u16,
    is_virtual: bool,
    cmd: u32,
    mut params: Vec<u8>,
) -> (u32, Vec<u8>) {
    let mut node = Box::new(Node::new());
    let mut g = v100(0);
    g.card.pci_info.device_id = device_id;
    g.facts = Some(GpuFacts::new(
        boot0,
        (u32::from(device_id) << 16) | 0x10de,
        0,
        boot0 as u8,
    ));
    if let Some(f) = g.facts.as_mut() {
        f.props.is_virtual = is_virtual;
    }
    node.gpus.add(g).unwrap();
    node.gpu_open(0).unwrap();
    let who = caller(0, true, 1);
    let client = root(&mut node, &who);
    let block = device_block(client);
    let (st, device) = alloc(&mut node, &who, client, CLASS_DEVICE, &block);
    assert_eq!(st, 0);
    let (st, subdev) = alloc(&mut node, &who, device, CLASS_SUBDEVICE, &[0; 4]);
    assert_eq!(st, 0);
    let mut req = [0u8; 32];
    req[0..4].copy_from_slice(&client.to_le_bytes());
    req[4..8].copy_from_slice(&subdev.to_le_bytes());
    req[8..12].copy_from_slice(&cmd.to_le_bytes());
    req[16..24].copy_from_slice(&0x2000u64.to_le_bytes());
    req[24..28].copy_from_slice(&(params.len() as u32).to_le_bytes());
    let call = Call {
        caller: who,
        escape: escape::RM_CONTROL,
        control_node: true,
    };
    let (rc, top) = escape_call(&mut node, &call, &req, &mut params);
    assert_eq!(rc, 0);
    (word(&top, 28), params)
}

/// `0x20803001` / `0x20803002` on pre-GSP chips without a KernelNvlink child (#371).
///
/// 580.178.04 `_nv047202rm` (caps, reached through `_nv057428rm` -> Subdevice+0x1d0 =
/// `_nv057429rm` on PF_MONOLITHIC) and `_nv057433rm` (status) read KernelNvlink at
/// GPU+0x2320; when it is NULL caps clears +0x08..+0x30 and status clears +0x00..+0x04 and
/// +0x08..+0x18, both return NV_OK, and every other byte of the copied-in block is left as
/// the caller wrote it [A]. The child exists only where the chip's presence list
/// (GPU+0x2e0, chosen by `_nv005978rm`) has class 0xce6818: GP100 (`_nv030448rm`) and
/// GV100 (`_nv030452rm`) [A][E]. Stock GP102 status reply: status 0, all zero [O] (#371,
/// recorded on 580.196.07).
#[test]
fn nvlink_caps_and_status_without_kernel_nvlink_on_pre_gsp_chips() {
    const SENTINEL: u8 = 0xa5;
    // (boot0, PCI device id): GM107, GM108, GM200, GM204, GM206, GP102, GP104, GP106,
    // GP107, GP108.
    let absent: [(u32, u16); 10] = [
        (0x1170_00a2, 0x1380),
        (0x1180_00a2, 0x1340),
        (0x1200_00a1, 0x17c8),
        (0x1240_00a1, 0x13c2),
        (0x1260_00a1, 0x1401),
        (0x1320_00a1, 0x1b06),
        (0x1340_00a1, 0x1b80),
        (0x1360_00a1, 0x1c03),
        (0x1370_00a1, 0x1c82),
        (0x1380_00a1, 0x1d01),
    ];
    for (boot0, device_id) in absent {
        let (st, caps) =
            subdevice_control_on(boot0, device_id, CMD_NVLINK_CAPS, std::vec![SENTINEL; 48]);
        assert_eq!(st, 0, "caps status, boot0 {boot0:#x}");
        for (i, &b) in caps.iter().enumerate() {
            let want = if (0x08..0x30).contains(&i) {
                0
            } else {
                SENTINEL
            };
            assert_eq!(b, want, "caps byte {i:#x}, boot0 {boot0:#x}");
        }
        let (st, status) = subdevice_control_on(
            boot0,
            device_id,
            CMD_NVLINK_STATUS,
            std::vec![SENTINEL; 13344],
        );
        assert_eq!(st, 0, "status status, boot0 {boot0:#x}");
        for (i, &b) in status.iter().enumerate() {
            let cleared = i < 0x04 || (0x08..0x18).contains(&i);
            let want = if cleared { 0 } else { SENTINEL };
            assert_eq!(b, want, "status byte {i:#x}, boot0 {boot0:#x}");
        }
        // The #371 request: libcuda passes a zeroed block; stock answers all zero.
        let (st, status) =
            subdevice_control_on(boot0, device_id, CMD_NVLINK_STATUS, std::vec![0; 13344]);
        assert_eq!(st, 0);
        assert!(status.iter().all(|&b| b == 0), "boot0 {boot0:#x}");
    }

    // GV100 keeps its KernelNvlink child: the existing reply (6-link mask 0x3f) is unchanged.
    let (st, caps) = subdevice_control_on(0x1400_00a1, 0x1db5, CMD_NVLINK_CAPS, std::vec![0; 48]);
    assert_eq!(st, 0);
    assert_eq!(word(&caps, 0x00), 0x111f);
    assert_eq!(word(&caps, 0x0c), 0x3f);
    let (st, status) =
        subdevice_control_on(0x1400_00a1, 0x1db5, CMD_NVLINK_STATUS, std::vec![0; 13344]);
    assert_eq!(st, 0);
    assert_eq!(word(&status, 0x00), 0x3f);
}

/// The no-KernelNvlink replies are derived only for a physical GPU (GPU+0xe00 clear; a VF
/// installs `_nv057430rm` for caps and `_nv057433rm` takes its virtual branch) and only for the
/// 580 status layout (13,344 B). A virtual GPU and an R620-sized (27,704 B) status request keep
/// the prior GV100-shaped replies.
#[test]
fn nvlink_no_kernel_nvlink_reply_is_limited_to_physical_gpu_and_580_layout() {
    // GP102 (#371 board), GM204, GP108.
    for (boot0, device_id) in [
        (0x1320_00a1u32, 0x1b06u16),
        (0x1240_00a1, 0x13c2),
        (0x1380_00a1, 0x1d01),
    ] {
        let (st, caps) =
            subdevice_control_on_gpu(boot0, device_id, true, CMD_NVLINK_CAPS, std::vec![0; 48]);
        assert_eq!(st, 0);
        assert_eq!(word(&caps, 0x00), 0x111f, "virtual caps, boot0 {boot0:#x}");
        assert_eq!(word(&caps, 0x0c), 0x3f, "virtual caps, boot0 {boot0:#x}");
        let (st, status) = subdevice_control_on_gpu(
            boot0,
            device_id,
            true,
            CMD_NVLINK_STATUS,
            std::vec![0; 13344],
        );
        assert_eq!(st, 0);
        assert_eq!(
            word(&status, 0x00),
            0x3f,
            "virtual status, boot0 {boot0:#x}"
        );
        let (st, status) =
            subdevice_control_on(boot0, device_id, CMD_NVLINK_STATUS, std::vec![0; 27_704]);
        assert_eq!(st, 0);
        assert_eq!(word(&status, 0x00), 0x3f, "R620 status, boot0 {boot0:#x}");
    }
}

#[test]
fn gv11b_clock_defaults_follow_bpmp_dvfs_policy() {
    use crate::gpu::gv11b_dvfs::{max_gpcclk_for_power_mw, GV11B_GPCCLK_OPP_KHZ};
    use crate::rmapi::nvml_ctrl::GV11B_PWR_LIMITS;

    let gv11b_boot0 = 0x15b0_00a2;
    let (base, boost, mclk) = GpuFacts::arch_clock_defaults(gv11b_boot0);

    // Base and boost are the OPP ceilings of the default and maximum power envelopes.
    assert_eq!(base, max_gpcclk_for_power_mw(GV11B_PWR_LIMITS.default_mw));
    assert_eq!(boost, max_gpcclk_for_power_mw(GV11B_PWR_LIMITS.max_mw));
    assert_eq!((base, boost), (675_750, 905_250));
    assert!(GV11B_GPCCLK_OPP_KHZ.contains(&base));
    assert!(GV11B_GPCCLK_OPP_KHZ.contains(&boost));
    assert!(base < boost);
    // EMC belongs to BPMP: no borrowed HBM2 default.
    assert_eq!(mclk, 0);

    let facts = GpuFacts::new(gv11b_boot0, 0x15b0_10de, 0, 0xa2);
    assert!(facts.is_gv11b());
    assert_eq!(facts.live_gpc_khz, base);
    assert_eq!(facts.live_mclk_khz, 0);
    assert_eq!(facts.power_limit_mw, GV11B_PWR_LIMITS.default_mw);
}

#[test]
fn gv11b_virtual_pstate_reports_dvfs_clocks_without_borrowed_mclk() {
    let read = |vpstate: u32| {
        let mut params = std::vec![0u8; 532];
        params[0..4].copy_from_slice(&vpstate.to_le_bytes());
        params[16..20].copy_from_slice(&2u32.to_le_bytes());
        params[20..24].copy_from_slice(&0x0000_0001u32.to_le_bytes()); // GPCCLK
        params[36..40].copy_from_slice(&0x0000_0010u32.to_le_bytes()); // MCLK
        let (st, reply) = subdevice_control_on(
            0x15b0_00a2,
            0x15b0,
            CMD_PERF_GET_VIRTUAL_PSTATE_INFO,
            params,
        );
        assert_eq!(st, status::OK.0);
        let word = |o: usize| u32::from_le_bytes(reply[o..o + 4].try_into().unwrap());
        (word(28), word(44))
    };
    let (base, boost, _) = GpuFacts::arch_clock_defaults(0x15b0_00a2);
    assert_eq!(read(0x0001_0000), (boost, 0)); // CUDA_MAX
    assert_eq!(read(0x0000_0800), (base, 0)); // FULL_DEFLECTION
    assert_eq!(read(0x0000_0400), (boost, 0)); // INFLECTION0
}
