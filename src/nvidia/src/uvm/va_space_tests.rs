//! Tests of the CPU side of the UVM file interface.
//!
//! * Unit cases transcribed from the public source of nvidia-uvm 580.178.04 (class [S]):
//!   each names the function whose rule it checks. They are not an oracle of the loaded
//!   module; the capture replay below is the only comparison with observed behaviour.
//! * `ioctl_layout_matches_the_public_headers` (ignored): the routing table and the field
//!   offsets the handlers use against `target/uvm/ioctl-layout.txt`.
//! * `captured_uvm_requests_are_answered_as_by_the_original` (ignored): the 192 UVM ioctls
//!   of a captured libcuda run on the original driver, replied byte for byte.
use super::gpu_ops::Unavailable;
use super::ioctl::{self, put32, put64, MappingAttributes};
use super::status;
use super::va_space::*;
use nv_rs_abi::NvStatus;
extern crate std;
use std::{format, string::String, vec, vec::Vec};

type TestFile = File<64, 40>;
const ENV: Environment = Environment::PROPRIETARY_BUILD;
const MM_ENV: Environment = Environment {
    va_space_mm: true,
    pageable_memory: true,
    ..Environment::PROPRIETARY_BUILD
};
const UUID_A: [u8; 16] = [0xa1; 16];
const UUID_B: [u8; 16] = [0xb2; 16];
const UUID_C: [u8; 16] = [0xc3; 16];

/// A backend that accepts everything, records what it was asked and fails one operation
/// on request.
#[derive(Default)]
struct Mock {
    log: Vec<String>,
    fail: Option<(&'static str, NvStatus)>,
    known: Vec<[u8; 16]>,
    next_token: u64,
    /// Resources `retain_channel` reports, by channel object handle.
    channels: Vec<(u32, Option<u32>, Vec<ChannelResource>)>,
}

impl Mock {
    fn step(&mut self, name: &'static str, text: String) -> NvStatus {
        self.log.push(text);
        match self.fail {
            Some((failing, result)) if failing == name => result,
            _ => status::OK,
        }
    }
    fn taken(&mut self) -> Vec<String> {
        core::mem::take(&mut self.log)
    }
}

impl Backend for Mock {
    fn retain_gpu(
        &mut self,
        uuid: &[u8; 16],
        rm: &RmUserObject,
    ) -> Result<Result<GpuProperties, NvStatus>, Unavailable> {
        let result = self.step(
            "retain_gpu",
            format!("retain_gpu {:x} {:x}", uuid[0], rm.client),
        );
        if result != status::OK {
            return Ok(Err(result));
        }
        let id = match self.known.iter().position(|known| known == uuid) {
            Some(id) => id,
            None => {
                self.known.push(*uuid);
                self.known.len() - 1
            }
        };
        Ok(Ok(GpuProperties::volta(id as u8, *uuid)))
    }
    fn release_gpu(&mut self, gpu: u8) -> Result<(), Unavailable> {
        self.log.push(format!("release_gpu {gpu}"));
        Ok(())
    }
    fn create_gpu_va_space(
        &mut self,
        gpu: u8,
        rm: &RmUserObject,
    ) -> Result<Result<u64, NvStatus>, Unavailable> {
        self.next_token += 1;
        let token = 0x100 + self.next_token;
        let result = self.step(
            "create_gpu_va_space",
            format!(
                "create_gpu_va_space {gpu} {:x} {:x} -> {token:x}",
                rm.client, rm.object
            ),
        );
        Ok(if result == status::OK {
            Ok(token)
        } else {
            Err(result)
        })
    }
    fn set_page_directory(&mut self, token: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "set_page_directory",
            format!("set_page_directory {token:x}"),
        ))
    }
    fn destroy_gpu_va_space(&mut self, token: u64) -> Result<(), Unavailable> {
        self.log.push(format!("destroy_gpu_va_space {token:x}"));
        Ok(())
    }
    fn map_external(
        &mut self,
        token: u64,
        memory: &RmUserObject,
        base: u64,
        length: u64,
        offset: u64,
        attributes: &MappingAttributes,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_external",
            format!(
                "map_external {token:x} {:x} {base:x} {length:x} {offset:x} {}",
                memory.object, attributes.mapping_type
            ),
        ))
    }
    fn unmap_external(&mut self, token: u64, base: u64, length: u64) -> Result<(), Unavailable> {
        self.log
            .push(format!("unmap_external {token:x} {base:x} {length:x}"));
        Ok(())
    }
    fn retain_channel(
        &mut self,
        token: u64,
        channel: &RmUserObject,
    ) -> Result<Result<ChannelInfo, NvStatus>, Unavailable> {
        let result = self.step(
            "retain_channel",
            format!("retain_channel {token:x} {:x}", channel.object),
        );
        if result != status::OK {
            return Ok(Err(result));
        }
        let mut info = ChannelInfo {
            token: 0x9000 + u64::from(channel.object),
            runlist_id: 0,
            tsg: None,
            resources: [ChannelResource::default(); MAX_CHANNEL_RESOURCES],
            resource_count: 0,
        };
        if let Some((_, tsg, resources)) =
            self.channels.iter().find(|entry| entry.0 == channel.object)
        {
            info.tsg = *tsg;
            info.resource_count = resources.len();
            info.resources[..resources.len()].copy_from_slice(resources);
        }
        Ok(Ok(info))
    }
    fn map_channel_resource(
        &mut self,
        token: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_channel_resource",
            format!("map_channel_resource {token:x} {} {va:x}", resource.id),
        ))
    }
    fn unmap_channel_resource(
        &mut self,
        token: u64,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable> {
        self.log
            .push(format!("unmap_channel_resource {token:x} {va:x} {size:x}"));
        Ok(())
    }
    fn bind_channel(
        &mut self,
        channel: u64,
        bindings: &[(u32, u64)],
    ) -> Result<NvStatus, Unavailable> {
        let pairs: Vec<String> = bindings
            .iter()
            .map(|(id, va)| format!("{id}@{va:x}"))
            .collect();
        Ok(self.step(
            "bind_channel",
            format!("bind_channel {channel:x} {}", pairs.join(",")),
        ))
    }
    fn stop_channel(&mut self, channel: u64) -> Result<(), Unavailable> {
        self.log.push(format!("stop_channel {channel:x}"));
        Ok(())
    }
    fn release_channel(&mut self, channel: u64) -> Result<(), Unavailable> {
        self.log.push(format!("release_channel {channel:x}"));
        Ok(())
    }
    fn semaphore_pool_alloc(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_alloc", format!("pool_alloc {base:x} {length:x}")))
    }
    fn semaphore_pool_map_kernel(&mut self, base: u64, gpu: u8) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_map_kernel", format!("pool_map_kernel {base:x} {gpu}")))
    }
    fn semaphore_pool_map_user(
        &mut self,
        base: u64,
        token: u64,
        protection: Protection,
        cacheable: bool,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "pool_map_user",
            format!("pool_map_user {base:x} {token:x} {protection:?} {cacheable}"),
        ))
    }
    fn semaphore_pool_unmap_user(&mut self, base: u64, token: u64) -> Result<(), Unavailable> {
        self.log.push(format!("pool_unmap_user {base:x} {token:x}"));
        Ok(())
    }
    fn semaphore_pool_map_cpu(&mut self, base: u64) -> Result<NvStatus, Unavailable> {
        Ok(self.step("pool_map_cpu", format!("pool_map_cpu {base:x}")))
    }
    fn semaphore_pool_free(&mut self, base: u64) -> Result<(), Unavailable> {
        self.log.push(format!("pool_free {base:x}"));
        Ok(())
    }
    fn map_sked_reflected(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "map_sked",
            format!("map_sked {token:x} {base:x} {length:x}"),
        ))
    }
    fn managed_prefetch_gpu(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "managed_prefetch_gpu",
            format!("managed_prefetch_gpu {token:x} {base:x} {length:x}"),
        ))
    }
    fn managed_unmap_gpu(&mut self, token: u64, base: u64, length: u64) -> Result<(), Unavailable> {
        self.log
            .push(format!("managed_unmap_gpu {token:x} {base:x} {length:x}"));
        Ok(())
    }
    fn semaphore_pool_release(&mut self, addr: u64, payload: u32) -> Result<NvStatus, Unavailable> {
        Ok(self.step(
            "semaphore_pool_release",
            format!("semaphore_pool_release {addr:x} {payload:#x}"),
        ))
    }
    fn unmap_sked_reflected(
        &mut self,
        token: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        self.log
            .push(format!("unmap_sked {token:x} {base:x} {length:x}"));
        Ok(())
    }
}

/// Issue one request; returns `rmStatus` and the block as copied back.
fn call(
    file: &mut TestFile,
    mock: &mut Mock,
    command: u32,
    fill: &[(usize, &[u8])],
) -> (u32, Vec<u8>) {
    call_in(&ENV, file, mock, command, fill)
}

fn call_in(
    environment: &Environment,
    file: &mut TestFile,
    mock: &mut Mock,
    command: u32,
    fill: &[(usize, &[u8])],
) -> (u32, Vec<u8>) {
    let route = ioctl::route_of(command).unwrap();
    let mut block = vec![0u8; route.size];
    // A stale status must be overwritten.
    put32(&mut block, route.status, 0xdead_beef);
    for (offset, bytes) in fill {
        block[*offset..*offset + bytes.len()].copy_from_slice(bytes);
    }
    let returned = file
        .ioctl(environment, mock, command, &mut block, MmTarget::NotUvm)
        .unwrap();
    assert_eq!(returned, 0);
    (ioctl::get32(&block, route.status), block)
}

fn range(file: &mut TestFile, mock: &mut Mock, command: u32, base: u64, length: u64) -> u32 {
    call(
        file,
        mock,
        command,
        &[(0, &base.to_le_bytes()), (8, &length.to_le_bytes())],
    )
    .0
}

fn attributes(uuid: &[u8; 16], types: [u32; 5]) -> Vec<u8> {
    let mut entry = uuid.to_vec();
    for value in types {
        entry.extend_from_slice(&value.to_le_bytes());
    }
    entry
}

/// UVM_MAP_EXTERNAL_ALLOCATION with the given attribute entries.
fn map(
    file: &mut TestFile,
    mock: &mut Mock,
    base: u64,
    length: u64,
    entries: &[Vec<u8>],
    count: u64,
) -> u32 {
    let route = ioctl::route_of(ioctl::UVM_MAP_EXTERNAL_ALLOCATION).unwrap();
    let mut block = vec![0u8; route.size];
    put64(&mut block, 0, base);
    put64(&mut block, 8, length);
    for (index, entry) in entries.iter().enumerate() {
        block[0x18 + 0x24 * index..0x18 + 0x24 * (index + 1)].copy_from_slice(entry);
    }
    put64(&mut block, 0x2418, count);
    put32(&mut block, 0x2420, 8);
    put32(&mut block, 0x2424, 0xc1d0_0001);
    put32(&mut block, 0x2428, 0x5c00_0052);
    assert_eq!(
        file.ioctl(&ENV, mock, route.command, &mut block, MmTarget::NotUvm),
        Ok(0)
    );
    ioctl::get32(&block, route.status)
}

fn pool(
    file: &mut TestFile,
    mock: &mut Mock,
    base: u64,
    length: u64,
    entries: &[Vec<u8>],
    count: u64,
) -> u32 {
    let route = ioctl::route_of(ioctl::UVM_ALLOC_SEMAPHORE_POOL).unwrap();
    let mut block = vec![0u8; route.size];
    put64(&mut block, 0, base);
    put64(&mut block, 8, length);
    for (index, entry) in entries.iter().enumerate() {
        block[0x10 + 0x24 * index..0x10 + 0x24 * (index + 1)].copy_from_slice(entry);
    }
    put64(&mut block, 0x2410, count);
    assert_eq!(
        file.ioctl(&ENV, mock, route.command, &mut block, MmTarget::NotUvm),
        Ok(0)
    );
    ioctl::get32(&block, route.status)
}

fn register_gpu(file: &mut TestFile, mock: &mut Mock, uuid: &[u8; 16]) -> (u32, Vec<u8>) {
    let fd = (-1i32).to_le_bytes();
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_GPU,
        &[(0, uuid), (0x18, &fd)],
    )
}

fn register_va_space(file: &mut TestFile, mock: &mut Mock, uuid: &[u8; 16]) -> u32 {
    let handles = [
        8u32.to_le_bytes(),
        0xc1d0_0001u32.to_le_bytes(),
        0x5c00_0038u32.to_le_bytes(),
    ];
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_GPU_VASPACE,
        &[
            (0, uuid),
            (0x10, &handles[0]),
            (0x14, &handles[1]),
            (0x18, &handles[2]),
        ],
    )
    .0
}

fn register_channel(
    file: &mut TestFile,
    mock: &mut Mock,
    uuid: &[u8; 16],
    channel: u32,
    base: u64,
    length: u64,
) -> u32 {
    call(
        file,
        mock,
        ioctl::UVM_REGISTER_CHANNEL,
        &[
            (0, uuid),
            (0x14, &0xc1d0_0001u32.to_le_bytes()),
            (0x18, &channel.to_le_bytes()),
            (0x20, &base.to_le_bytes()),
            (0x28, &length.to_le_bytes()),
        ],
    )
    .0
}

fn unregister_channel(file: &mut TestFile, mock: &mut Mock, channel: u32) -> u32 {
    call(
        file,
        mock,
        ioctl::UVM_UNREGISTER_CHANNEL,
        &[
            (0x10, &0xc1d0_0001u32.to_le_bytes()),
            (0x14, &channel.to_le_bytes()),
        ],
    )
    .0
}

/// An initialized file with GPU A registered together with its GPU VA space.
fn ready() -> (TestFile, Mock) {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, 0);
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    mock.taken();
    (file, mock)
}

const ADDRESS: u32 = status::INVALID_ADDRESS.0;
const ARGUMENT: u32 = status::INVALID_ARGUMENT.0;
const DEVICE: u32 = status::INVALID_DEVICE.0;
const IN_USE: u32 = status::UVM_ADDRESS_IN_USE.0;

#[test]
fn file_states_follow_uvm_ioctl_and_uvm_api_initialize() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    // __UVM_ROUTE_CMD_STACK (uvm_api.h): every handler with the init check answers
    // NV_ERR_ILLEGAL_ACTION on a file without a VA space, and the block is copied back.
    for route in ioctl::ROUTES.iter().filter(|route| route.needs_va_space) {
        let (result, block) = call(&mut file, &mut mock, route.command, &[]);
        assert_eq!(result, status::ILLEGAL_ACTION.0, "{}", route.name);
        assert!(block
            .iter()
            .enumerate()
            .all(|(at, byte)| { *byte == 0 || (route.status..route.status + 4).contains(&at) }));
    }
    // uvm_ioctl: UVM_DEINITIALIZE returns 0; an unrouted number reaches uvm_test_ioctl,
    // which returns -ENOSYS when the built-in tests are disabled (uvm_test.c).
    let mut none = [0u8; 0];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_DEINITIALIZE,
            &mut none,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    for command in [0u32, 0x20, 0x51, 0x52, 0x53, 0x7fe, 0x3000_0003] {
        assert_eq!(
            file.ioctl(&ENV, &mut mock, command, &mut none, MmTarget::NotUvm),
            Ok(-38)
        );
    }
    // uvm_va_space_create: flags outside UVM_INIT_FLAGS_MASK; the file stays untyped.
    let bad = call(
        &mut file,
        &mut mock,
        ioctl::UVM_INITIALIZE,
        &[(0, &4u64.to_le_bytes())],
    );
    assert_eq!(bad.0, ARGUMENT);
    assert!(file.va_space().is_none());
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &1u64.to_le_bytes())]
        )
        .0,
        0
    );
    // uvm_api_initialize on a VA space file: success iff the flags match.
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &1u64.to_le_bytes())]
        )
        .0,
        0
    );
    assert_eq!(
        call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        ARGUMENT
    );
    // The global fatal error replaces every handler (uvm_global_get_status).
    let broken = Environment {
        global_status: NvStatus(0x71),
        ..ENV
    };
    assert_eq!(
        call_in(
            &broken,
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS,
            &[]
        )
        .0,
        0x71
    );
    assert_eq!(
        call_in(&broken, &mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        0x71
    );
    // Tools ioctls (0x3e, 0x3f, 0x40, 0x4d) are all routed and follow uvm_tools.c (45/45 routes).
    let mut tools_read = [0u8; 0x28];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_READ_PROCESS_MEMORY,
            &mut tools_read,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&tools_read, 0x20), status::OK.0);
    ioctl::put64(&mut tools_read, 8, 64);
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_WRITE_PROCESS_MEMORY,
            &mut tools_read,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&tools_read, 0x20), status::INVALID_ARGUMENT.0);
    let mut uuid_tbl = [0u8; 0x10];
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE,
            &mut uuid_tbl,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&uuid_tbl, 0x8), status::INVALID_ADDRESS.0);
    ioctl::put64(&mut uuid_tbl, 0, 0x7fff_0000);
    assert_eq!(
        file.ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_TOOLS_GET_PROCESSOR_UUID_TABLE_V2,
            &mut uuid_tbl,
            MmTarget::NotUvm
        ),
        Ok(0)
    );
    assert_eq!(ioctl::get32(&uuid_tbl, 0x8), status::OK.0);
    // The adapter must pass the routed size.
    let mut block = [0u8; 0x14];
    assert!(file
        .ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_FREE,
            &mut block,
            MmTarget::NotUvm
        )
        .is_err());
    assert!(mock.log.is_empty());
}

#[test]
fn mm_initialize_follows_uvm_api_mm_initialize() {
    let mut mock = Mock::default();
    let mm = |caller: &mut TestFile, environment: &Environment, target: MmTarget<'_, 64, 40>| {
        let mut block = [9u8, 0, 0, 0, 0xee, 0xee, 0xee, 0xee];
        let mut mock = Mock::default();
        assert_eq!(
            caller.ioctl(
                environment,
                &mut mock,
                ioctl::UVM_MM_INITIALIZE,
                &mut block,
                target
            ),
            Ok(0)
        );
        ioctl::get32(&block, 4)
    };
    let mut target = TestFile::open();
    let mut caller = TestFile::open();
    // Not a UVM file, or a UVM file that is not a VA space: NV_ERR_INVALID_ARGUMENT.
    assert_eq!(mm(&mut caller, &ENV, MmTarget::NotUvm), ARGUMENT);
    assert_eq!(
        mm(&mut caller, &ENV, MmTarget::Other(&mut target)),
        ARGUMENT
    );
    assert_eq!(mm(&mut caller, &ENV, MmTarget::Caller), ARGUMENT);
    assert_eq!(
        call(&mut target, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        0
    );
    // Without an mm association the mm file is not needed: NV_WARN_NOTHING_TO_DO, the
    // reply the original gave libcuda.
    assert_eq!(
        mm(&mut caller, &ENV, MmTarget::Other(&mut target)),
        0x1_0006
    );
    assert!(matches!(caller, File::Uninitialized));
    // With MMU notifiers: the caller becomes the mm file; a second one is refused
    // (UVM_VA_SPACE_MM_STATE_ALIVE), and a typed caller fails uvm_fd_type_init.
    assert_eq!(mm(&mut caller, &MM_ENV, MmTarget::Other(&mut target)), 0);
    assert!(matches!(caller, File::Mm));
    let mut second = TestFile::open();
    assert_eq!(
        mm(&mut second, &MM_ENV, MmTarget::Other(&mut target)),
        status::INVALID_STATE.0
    );
    assert!(matches!(second, File::Uninitialized));
    assert_eq!(mm(&mut caller, &MM_ENV, MmTarget::Other(&mut target)), 0x17);
    assert_eq!(mm(&mut target, &MM_ENV, MmTarget::Caller), 0x17);
    assert_eq!(mm(&mut target, &ENV, MmTarget::Caller), 0x1_0006);
    // Multi-process sharing mode has no mm association either.
    let mut shared = TestFile::open();
    assert_eq!(
        call(
            &mut shared,
            &mut mock,
            ioctl::UVM_INITIALIZE,
            &[(0, &2u64.to_le_bytes())]
        )
        .0,
        0
    );
    assert_eq!(
        mm(&mut second, &MM_ENV, MmTarget::Other(&mut shared)),
        0x1_0006
    );
    // An mm file is not a VA space file.
    assert_eq!(
        call(&mut caller, &mut mock, ioctl::UVM_INITIALIZE, &[]).0,
        ARGUMENT
    );
    assert_eq!(
        call(&mut caller, &mut mock, ioctl::UVM_FREE, &[]).0,
        status::ILLEGAL_ACTION.0
    );
    // uvm_api_pageable_mem_access.
    let (result, block) = call_in(
        &MM_ENV,
        &mut target,
        &mut mock,
        ioctl::UVM_PAGEABLE_MEM_ACCESS,
        &[(0, &[0xff; 4])],
    );
    assert_eq!((result, &block[..4]), (0, &[1u8, 0xff, 0xff, 0xff][..]));
    let (result, block) = call(
        &mut target,
        &mut mock,
        ioctl::UVM_PAGEABLE_MEM_ACCESS,
        &[(0, &[0xff; 4])],
    );
    assert_eq!((result, block[0]), (0, 0));
}

#[test]
fn range_groups_follow_uvm_range_group_c() {
    let (mut file, mut mock) = ready();
    let create = |file: &mut TestFile, mock: &mut Mock| {
        let (result, block) = call(
            file,
            mock,
            ioctl::UVM_CREATE_RANGE_GROUP,
            &[(0, &[0x77; 8])],
        );
        (result, ioctl::get64(&block, 0))
    };
    // atomic64_inc_return on a counter that starts at 0.
    assert_eq!(create(&mut file, &mut mock), (0, 1));
    assert_eq!(create(&mut file, &mut mock), (0, 2));
    let destroy = |file: &mut TestFile, mock: &mut Mock, id: u64| {
        call(
            file,
            mock,
            ioctl::UVM_DESTROY_RANGE_GROUP,
            &[(0, &id.to_le_bytes())],
        )
        .0
    };
    assert_eq!(destroy(&mut file, &mut mock, 1), 0);
    // radix_tree_delete finds nothing: NV_ERR_OBJECT_NOT_FOUND.
    assert_eq!(destroy(&mut file, &mut mock, 1), status::OBJECT_NOT_FOUND.0);
    assert_eq!(destroy(&mut file, &mut mock, 0), status::OBJECT_NOT_FOUND.0);
    assert_eq!(destroy(&mut file, &mut mock, 7), status::OBJECT_NOT_FOUND.0);
    // Ids are not reused.
    assert_eq!(create(&mut file, &mut mock), (0, 3));
    assert!(mock.log.is_empty());
}

#[test]
fn external_ranges_follow_uvm_create_external_range_and_uvm_free() {
    let (mut file, mut mock) = ready();
    let create = ioctl::UVM_CREATE_EXTERNAL_RANGE;
    // uvm_api_range_invalid_4k: alignment, zero base, zero length, wrap-around.
    for (base, length) in [
        (0, 0x1000),
        (0x1000, 0),
        (0x1001, 0x1000),
        (0x1000, 0x1001),
        (0xffff_ffff_ffff_f000, 0x1000),
        (0xffff_ffff_ffff_f000, 0x2000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, create, base, length),
            ADDRESS,
            "{base:x}"
        );
        assert_eq!(
            range(&mut file, &mut mock, ioctl::UVM_FREE, base, length),
            ADDRESS
        );
    }
    assert_eq!(range(&mut file, &mut mock, create, 0x20_0000, 0x40_0000), 0);
    // uvm_range_tree_add: any overlap is NV_ERR_UVM_ADDRESS_IN_USE; neighbours are fine.
    for (base, length) in [
        (0x20_0000, 0x40_0000),
        (0x10_0000, 0x10_1000),
        (0x5f_f000, 0x1000),
        (0x30_0000, 0x1000),
        (0x1000, 0x1_0000_0000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, create, base, length),
            IN_USE,
            "{base:x}"
        );
    }
    assert_eq!(range(&mut file, &mut mock, create, 0x60_0000, 0x1000), 0);
    assert_eq!(range(&mut file, &mut mock, create, 0x1f_f000, 0x1000), 0);
    // uvm_api_validate_va_range: exact extent only, no alignment rule of its own.
    let validate = ioctl::UVM_VALIDATE_VA_RANGE;
    assert_eq!(
        range(&mut file, &mut mock, validate, 0x20_0000, 0x40_0000),
        0
    );
    for (base, length) in [
        (0x20_0000, 0x3f_f000),
        (0x20_1000, 0x3f_f000),
        (0x20_0000, 0x40_1000),
        (0x80_0000, 0x1000),
        (0, 0),
    ] {
        assert_eq!(range(&mut file, &mut mock, validate, base, length), ADDRESS);
    }
    // uvm_free: the range must match exactly (no partial free of a non-managed range).
    for (base, length) in [
        (0x20_0000, 0x20_0000),
        (0x30_0000, 0x30_0000),
        (0x20_0000, 0x40_1000),
        (0x80_0000, 0x1000),
    ] {
        assert_eq!(
            range(&mut file, &mut mock, ioctl::UVM_FREE, base, length),
            ADDRESS
        );
    }
    assert!(mock.log.is_empty());
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x20_0000, 0x40_0000),
        0
    );
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x20_0000, 0x40_0000),
        ADDRESS
    );
    assert_eq!(
        range(&mut file, &mut mock, validate, 0x20_0000, 0x40_0000),
        ADDRESS
    );
    // A range without mappings is freed without GPU work.
    assert!(mock.log.is_empty());
    assert_eq!(file.va_space().unwrap().ranges().count(), 2);
}

#[test]
fn external_mappings_follow_uvm_map_external_allocation() {
    let (mut file, mut mock) = ready();
    let default = attributes(&UUID_A, [1, 0, 0, 0, 0]);
    let one = core::slice::from_ref(&default);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0000_0000,
            0x40_0000
        ),
        0
    );
    // Order of the checks: range form, attribute count, covering external range.
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0800, 0x1000, one, 1),
        ADDRESS
    );
    assert_eq!(map(&mut file, &mut mock, 0, 0x1000, one, 0), ADDRESS);
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, one, 0),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, one, 0x101),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x3_0000_0000, 0x1000, one, 0x101),
        ARGUMENT
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x3_0000_0000, 0x1000, one, 1),
        ADDRESS
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x40_1000, one, 1),
        ADDRESS
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x2_003f_f000, 0x2000, one, 1),
        ADDRESS
    );
    // uvm_api_mapping_type_invalid, uvm_api_caching_type_invalid, uvm_api_kind_type_invalid.
    for types in [
        [4, 0, 0, 0, 0],
        [0, 3, 0, 0, 0],
        [0, 0, 0, 0, 2],
        [0, 0, 2, 1, 0],
        [0, 0, 1, 3, 0],
        [0, 0, 1, 7, 0],
        [0, 0, 1, 0, 0],
        [0, 0, 0, 1, 0],
    ] {
        let entry = attributes(&UUID_A, types);
        assert_eq!(
            map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, &[entry], 1),
            ARGUMENT,
            "{types:?}"
        );
    }
    // The type checks precede the GPU lookup; an unknown GPU and a GPU without a GPU VA
    // space are NV_ERR_INVALID_DEVICE.
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [4, 0, 0, 0, 0])],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [0; 5])],
            1
        ),
        DEVICE
    );
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_B, [0; 5])],
            1
        ),
        DEVICE
    );
    // uvm_map_external_allocation_on_gpu: no post-L2 compression on Volta.
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0000_0000,
            0x1000,
            &[attributes(&UUID_A, [0, 0, 0, 0, 1])],
            1
        ),
        DEVICE
    );
    mock.taken();
    // Valid kinds reach the backend with every parameter.
    for types in [[0, 0, 0, 0, 0], [3, 2, 1, 6, 0], [2, 1, 1, 1, 0]] {
        assert_eq!(
            map(
                &mut file,
                &mut mock,
                0x2_0000_0000,
                0x1000,
                &[attributes(&UUID_A, types)],
                1
            ),
            0
        );
    }
    assert_eq!(
        mock.taken(),
        [
            "map_external 101 5c000052 200000000 1000 0 0",
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 1000 0 3",
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 1000 0 2",
        ]
    );
    // A backend status (DupMemory, placement, size, PTE errors) is returned as is and
    // leaves no mapping behind.
    mock.fail = Some(("map_external", NvStatus(0x37)));
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0010_0000, 0x1000, one, 1),
        0x37
    );
    mock.fail = None;
    assert_eq!(
        mock.taken(),
        ["map_external 101 5c000052 200100000 1000 0 1"]
    );
    // Two entries: when the second fails, the first mapping of this call is torn down.
    let unknown = attributes(&UUID_C, [0; 5]);
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x2_0020_0000,
            0x1000,
            &[default.clone(), unknown],
            2
        ),
        DEVICE
    );
    assert_eq!(
        mock.taken(),
        [
            "map_external 101 5c000052 200200000 1000 0 1",
            "unmap_external 101 200200000 1000"
        ]
    );
    // A larger request swallows the mappings inside it; a partial overlap splits the
    // existing mapping (`uvm_ext_gpu_map_split`) instead of returning EOPNOTSUPP.
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0000_0000, 0x40_0000, one, 1),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 400000 0 1"
        ]
    );
    // 1) Head split: map [2_0000_0000, +1000) trims [2_0000_0000, +40_0000) to [2_0000_1000, +3f_f000).
    assert_eq!(map(&mut file, &mut mock, 0x2_0000_0000, 0x1000, one, 1), 0);
    assert_eq!(
        mock.taken(),
        [
            "unmap_external 101 200000000 1000",
            "map_external 101 5c000052 200000000 1000 0 1"
        ]
    );
    // 2) Middle hole-punch split: map [2_0010_0000, +1_0000) splits [2_0000_1000, +3f_f000)
    //    into [2_0000_1000, +f_f000) and [2_0011_0000, +2f_0000).
    assert_eq!(
        map(&mut file, &mut mock, 0x2_0010_0000, 0x1_0000, one, 1),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "unmap_external 101 200100000 10000",
            "map_external 101 5c000052 200100000 10000 0 1"
        ]
    );
    // 3) Partial UVM_UNMAP_EXTERNAL trims tail of [2_0011_0000, +2f_0000) -> [2_0011_0000, +1f_0000).
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_UNMAP_EXTERNAL,
            &[
                (0, &0x2_0030_0000u64.to_le_bytes()),
                (8, &0x10_0000u64.to_le_bytes()),
                (0x10, &UUID_A),
            ],
        )
        .0,
        0
    );
    assert_eq!(mock.taken(), ["unmap_external 101 200300000 100000"]);
    // UVM_FREE destroys all remaining split mappings in the range.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_0000_0000,
            0x40_0000
        ),
        0
    );
    let mut freed = mock.taken();
    freed.sort();
    assert_eq!(
        freed,
        [
            "unmap_external 101 200000000 1000",
            "unmap_external 101 200001000 ff000",
            "unmap_external 101 200100000 10000",
            "unmap_external 101 200110000 1f0000",
        ]
    );
}

#[test]
fn addressable_range_follows_uvm_gpu_can_address() {
    let (mut file, mut mock) = ready();
    let default = [attributes(&UUID_A, [0; 5])];
    // A 49-bit GPU on a 48-bit CPU address space: canonical 48-bit addresses only, so the
    // range must end below 1 << 47 or start at 0xffff_8000_0000_0000.
    for (base, expected) in [
        (0x7fff_ffff_f000u64, 0),
        (0x8000_0000_0000, status::OUT_OF_RANGE.0),
        (0x1_0000_0000_0000, status::OUT_OF_RANGE.0),
        (0xffff_7fff_ffff_f000, status::OUT_OF_RANGE.0),
        (0xffff_8000_0000_0000, 0),
    ] {
        assert_eq!(
            range(
                &mut file,
                &mut mock,
                ioctl::UVM_CREATE_EXTERNAL_RANGE,
                base,
                0x1000
            ),
            0
        );
        assert_eq!(
            map(&mut file, &mut mock, base, 0x1000, &default, 1),
            expected,
            "{base:x}"
        );
    }
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7fff_ffff_e000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7fff_ffff_f000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x8000_0000_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7fff_ffff_e000,
            0x1000
        ),
        0
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7fff_ffff_e000,
            0x3000
        ),
        0
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x7fff_ffff_e000, 0x3000, &default, 1),
        status::OUT_OF_RANGE.0
    );
    assert_eq!(
        map(&mut file, &mut mock, 0x7fff_ffff_e000, 0x2000, &default, 1),
        0
    );
}

#[test]
fn sked_reflected_ranges_follow_uvm_map_sked_reflected_range() {
    let (mut file, mut mock) = ready();
    let sked = |file: &mut TestFile, mock: &mut Mock, base: u64, length: u64, uuid: &[u8; 16]| {
        call(
            file,
            mock,
            ioctl::UVM_MAP_DYNAMIC_PARALLELISM_REGION,
            &[
                (0, &base.to_le_bytes()),
                (8, &length.to_le_bytes()),
                (0x10, uuid),
            ],
        )
        .0
    };
    assert_eq!(sked(&mut file, &mut mock, 0x1800, 0x1000, &UUID_A), ADDRESS);
    // The GPU lookup precedes the page-size rule.
    assert_eq!(sked(&mut file, &mut mock, 0x4000, 0x3000, &UUID_B), DEVICE);
    assert_eq!(
        sked(&mut file, &mut mock, 0x8000_0000_0000, 0x1000, &UUID_A),
        status::OUT_OF_RANGE.0
    );
    // One supported GPU page (4K, 64K, 2M), aligned to its own size.
    for (base, length) in [
        (0x4000, 0x3000),
        (0x4000, 0x2000),
        (0x1000, 0x1_0000),
        (0x1_0000, 0x10_0000),
        (0x40_0000, 0x40_0000),
    ] {
        assert_eq!(
            sked(&mut file, &mut mock, base, length, &UUID_A),
            ADDRESS,
            "{base:x} {length:x}"
        );
    }
    assert!(mock.log.is_empty());
    assert_eq!(
        sked(&mut file, &mut mock, 0x7f8d_fac0_0000, 0x1000, &UUID_A),
        0
    );
    assert_eq!(sked(&mut file, &mut mock, 0x1_0000, 0x1_0000, &UUID_A), 0);
    assert_eq!(sked(&mut file, &mut mock, 0x20_0000, 0x20_0000, &UUID_A), 0);
    assert_eq!(
        sked(&mut file, &mut mock, 0x1_0000, 0x1_0000, &UUID_A),
        IN_USE
    );
    mock.taken();
    // A failed PTE write removes the range again.
    mock.fail = Some(("map_sked", status::NO_MEMORY));
    assert_eq!(
        sked(&mut file, &mut mock, 0x40_0000, 0x1000, &UUID_A),
        status::NO_MEMORY.0
    );
    mock.fail = None;
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x40_0000,
            0x1000
        ),
        ADDRESS
    );
    mock.taken();
    // UVM_FREE of the range libcuda creates (one 4K page) clears the PTE.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7f8d_fac0_0000,
            0x1000
        ),
        0
    );
    assert_eq!(mock.taken(), ["unmap_sked 101 7f8dfac00000 1000"]);
}

#[test]
fn semaphore_pools_follow_uvm_va_range_create_semaphore_pool() {
    let (mut file, mut mock) = ready();
    let entry = |uuid: &[u8; 16], mapping, caching| attributes(uuid, [mapping, caching, 0, 0, 0]);
    // uvm_api_range_invalid (PAGE_SIZE), then the attribute count.
    assert_eq!(pool(&mut file, &mut mock, 0x800, 0x1000, &[], 0), ADDRESS);
    assert_eq!(
        pool(&mut file, &mut mock, 0x800, 0x1000, &[], 0x101),
        ADDRESS
    );
    assert_eq!(
        pool(&mut file, &mut mock, 0x1000, 0x1000, &[], 0x101),
        ARGUMENT
    );
    // The range enters the tree first, so a collision wins over a bad attribute.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x10_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x10_0000,
            0x1000,
            &[entry(&UUID_A, 9, 0)],
            1
        ),
        IN_USE
    );
    // uvm_mem_translate_gpu_attributes: mapping type, caching type, then the GPU.
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 4, 0)],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 0, 3)],
            1
        ),
        ARGUMENT
    );
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x20_0000,
            0x1000,
            &[entry(&UUID_B, 0, 0)],
            1
        ),
        DEVICE
    );
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    // At most one GPU may cache the pool, even when it is named twice.
    let cached = [entry(&UUID_A, 0, 2), entry(&UUID_B, 0, 2)];
    assert_eq!(
        pool(&mut file, &mut mock, 0x20_0000, 0x1000, &cached, 2),
        ARGUMENT
    );
    let twice = [entry(&UUID_A, 0, 2), entry(&UUID_A, 0, 2)];
    assert_eq!(
        pool(&mut file, &mut mock, 0x20_0000, 0x1000, &twice, 2),
        ARGUMENT
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x20_0000,
            0x1000
        ),
        ADDRESS
    );
    mock.taken();
    // What libcuda sends: one entry, ReadWriteAtomic, ForceUncached. The pool is mapped
    // in every registered GPU's kernel space and at its own address where a GPU VA space
    // exists.
    assert_eq!(
        pool(
            &mut file,
            &mut mock,
            0x2_06a0_0000,
            0x20_0000,
            &[entry(&UUID_A, 1, 1)],
            1
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "pool_alloc 206a00000 200000",
            "pool_map_kernel 206a00000 0",
            "pool_map_user 206a00000 101 ReadWriteAtomic false",
            "pool_map_kernel 206a00000 1",
        ]
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x2_06a0_0000,
            0x20_0000
        ),
        0
    );
    // mmap of exactly the pool maps it for the CPU; then UVM_FREE is refused until the
    // VMA is gone (uvm_free_semaphore_pool).
    let vma = Vma {
        start: 0x2_06a0_0000,
        end: 0x2_06c0_0000,
        offset: 0x2_06a0_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(0));
    assert_eq!(mock.taken(), ["pool_map_cpu 206a00000"]);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_06a0_0000,
            0x20_0000
        ),
        ARGUMENT
    );
    file.vma_closed(0x2_06a0_0000);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x2_06a0_0000,
            0x20_0000
        ),
        0
    );
    assert_eq!(mock.taken(), ["pool_free 206a00000"]);
    // Protections and the caching owner reach the user mapping; a GPU VA space registered
    // later maps existing pools.
    let mixed = [entry(&UUID_A, 3, 2), entry(&UUID_B, 2, 0)];
    assert_eq!(pool(&mut file, &mut mock, 0x30_0000, 0x1000, &mixed, 2), 0);
    assert_eq!(mock.taken()[2], "pool_map_user 300000 101 ReadOnly true");
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_B), 0);
    assert_eq!(mock.taken()[2], "pool_map_user 300000 102 ReadWrite false");
    // A failing step frees the pool again.
    mock.fail = Some(("pool_map_user", status::NO_MEMORY));
    assert_eq!(
        pool(&mut file, &mut mock, 0x40_0000, 0x1000, &[], 0),
        status::NO_MEMORY.0
    );
    mock.fail = None;
    assert_eq!(mock.taken().last().unwrap(), "pool_free 400000");
    // uvm_mem_map_gpu_user: the pool address must be addressable by the GPU.
    assert_eq!(
        pool(&mut file, &mut mock, 0x8000_0000_0000, 0x1000, &[], 0),
        status::OUT_OF_RANGE.0
    );
}

#[test]
fn gpu_registration_follows_uvm_va_space_register_gpu() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    // A status of uvm_gpu_retain_by_uuid is returned and the block keeps its inputs.
    mock.fail = Some(("retain_gpu", status::GPU_UUID_NOT_FOUND));
    let (result, block) = register_gpu(&mut file, &mut mock, &UUID_A);
    assert_eq!(
        (result, &block[..0x24]),
        (
            0x12,
            &[[0xa1u8; 16].as_slice(), &[0; 8], &[0xff; 4], &[0; 8]].concat()[..]
        )
    );
    mock.fail = None;
    // Success: the GPU's UUID, numaEnabled 0 and numaNodeId -1 as in the capture.
    let (result, block) = register_gpu(&mut file, &mut mock, &UUID_A);
    assert_eq!(result, 0);
    assert_eq!(
        &block[..0x18],
        &[[0xa1u8; 16].as_slice(), &[0; 4], &[0xff; 4]].concat()[..]
    );
    mock.taken();
    // Registered twice: NV_ERR_INVALID_DEVICE after the GPU was retained, then released.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, DEVICE);
    assert_eq!(mock.taken(), ["retain_gpu a1 0", "release_gpu 0"]);
    // uvm_va_space_register_gpu_va_space: the GPU must be registered in this VA space.
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_B), DEVICE);
    assert!(mock.log.is_empty());
    // A failed SetPageDirectory destroys the GPU VA space that was just created.
    mock.fail = Some(("set_page_directory", status::NOT_SUPPORTED));
    assert_eq!(
        register_va_space(&mut file, &mut mock, &UUID_A),
        status::NOT_SUPPORTED.0
    );
    mock.fail = None;
    assert_eq!(
        mock.taken(),
        [
            "create_gpu_va_space 0 c1d00001 5c000038 -> 101",
            "set_page_directory 101",
            "destroy_gpu_va_space 101"
        ]
    );
    mock.fail = Some(("create_gpu_va_space", status::INVALID_FLAGS));
    assert_eq!(
        register_va_space(&mut file, &mut mock, &UUID_A),
        status::INVALID_FLAGS.0
    );
    mock.fail = None;
    mock.taken();
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    // A second registration duplicates the address space before check_gpu_va_space
    // rejects it.
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), DEVICE);
    assert_eq!(
        mock.taken(),
        [
            "create_gpu_va_space 0 c1d00001 5c000038 -> 103",
            "set_page_directory 103",
            "create_gpu_va_space 0 c1d00001 5c000038 -> 104",
            "destroy_gpu_va_space 104",
        ]
    );
    // With an mm association the mm file must have been initialized.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_B).0, 0);
    let (result, _) = call_in(
        &MM_ENV,
        &mut file,
        &mut mock,
        ioctl::UVM_REGISTER_GPU_VASPACE,
        &[(0, &UUID_B)],
    );
    assert_eq!(result, status::PAGE_TABLE_NOT_AVAIL.0);
    // Unregistering.
    let unregister = |file: &mut TestFile, mock: &mut Mock, command, uuid: &[u8; 16]| {
        call(file, mock, command, &[(0, uuid)]).0
    };
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_B
        ),
        DEVICE
    );
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_C
        ),
        DEVICE
    );
    mock.taken();
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_A
        ),
        0
    );
    assert_eq!(mock.taken(), ["destroy_gpu_va_space 103"]);
    assert_eq!(
        unregister(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &UUID_A
        ),
        DEVICE
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_C),
        DEVICE
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_A),
        0
    );
    assert_eq!(
        unregister(&mut file, &mut mock, ioctl::UVM_UNREGISTER_GPU, &UUID_A),
        DEVICE
    );
    assert_eq!(mock.taken(), ["release_gpu 0"]);
}

fn resource(id: u32, alignment: u64, size: u64, page_size: u64) -> ChannelResource {
    ChannelResource {
        id,
        descriptor: 0x7700 + u64::from(id),
        alignment,
        size,
        page_size,
    }
}

#[test]
fn channels_follow_uvm_register_channel() {
    let (mut file, mut mock) = ready();
    // A copy-engine channel has no resources: base and length are not looked at.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_B, 0x84, 0, 0),
        DEVICE
    );
    assert!(mock.log.is_empty());
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        0
    );
    assert_eq!(
        mock.taken(),
        ["retain_channel 101 84", "bind_channel 9084 "]
    );
    // find_user_channel: the same (client, channel) pair again is NV_ERR_INVALID_CHANNEL.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(
        mock.taken(),
        ["retain_channel 101 84", "release_channel 9084"]
    );
    mock.fail = Some(("retain_channel", status::INVALID_CHANNEL));
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x85, 0, 0),
        status::INVALID_CHANNEL.0
    );
    mock.fail = None;
    mock.taken();
    // A group of two graphics channels sharing three buffers. Sizes are rounded up to the
    // page size and the alignment is at least the page size (get_rm_channel_resources).
    let buffers = vec![
        resource(0, 0x1000, 0x2345, 0x1000),
        resource(2, 0x1_0000, 0x1000, 0x1000),
        resource(4, 0x1000, 0x1_0001, 0x1_0000),
    ];
    mock.channels = vec![
        (0x60, Some(5), buffers.clone()),
        (0x66, Some(5), buffers.clone()),
        (0x70, None, buffers.clone()),
        (0x72, Some(6), buffers),
    ];
    // uvm_api_range_invalid on the window, only when there are resources.
    for (base, length) in [
        (0, 0x10_0000),
        (0x2_0560_0800, 0x10_0000),
        (0x2_0560_0000, 0),
        (0x2_0560_0000, 0x800),
    ] {
        assert_eq!(
            register_channel(&mut file, &mut mock, &UUID_A, 0x60, base, length),
            ADDRESS
        );
    }
    // The window must end below max_channel_va (1 << 40 on Volta).
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0xff_ffff_0000,
            0x2_0000
        ),
        status::OUT_OF_RANGE.0
    );
    // find_va_in_range fails when a buffer does not fit: NV_ERR_INVALID_ADDRESS, and the
    // ranges created so far are destroyed.
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x60, 0x2_0560_0000, 0x2_2000),
        ADDRESS
    );
    assert_eq!(file.va_space().unwrap().ranges().count(), 0);
    mock.taken();
    // Placement: descending alignment, first fit inside the window, skipping existing
    // ranges.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0561_0000,
            0x1000
        ),
        0
    );
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "retain_channel 101 60",
            "map_channel_resource 101 2 205620000",
            "map_channel_resource 101 4 205630000",
            "map_channel_resource 101 0 205601000",
            "bind_channel 9060 2@205620000,4@205630000,0@205601000",
        ]
    );
    let extents: Vec<(u64, u64)> = file
        .va_space()
        .unwrap()
        .ranges()
        .filter(|range| matches!(range.kind, RangeKind::Channel { .. }))
        .map(|range| (range.start, range.end))
        .collect();
    assert_eq!(
        extents,
        [
            (0x2_0562_0000, 0x2_0562_0fff),
            (0x2_0563_0000, 0x2_0564_ffff),
            (0x2_0560_1000, 0x2_0560_3fff)
        ]
    );
    // The second channel of the group reuses the ranges: nothing is mapped again, and its
    // own window is not consulted, but the buffers are bound for it too.
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x66,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        [
            "retain_channel 101 66",
            "bind_channel 9066 2@205620000,4@205630000,0@205601000"
        ]
    );
    // Another group, or a channel outside a group, gets ranges of its own.
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x72,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken()[4],
        "bind_channel 9072 2@205650000,4@205660000,0@205604000"
    );
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x70,
            0x2_0560_1000,
            0x10_0000
        ),
        0
    );
    assert_eq!(
        mock.taken()[4],
        "bind_channel 9070 2@205680000,4@205690000,0@205607000"
    );
    // Channel ranges cannot be freed or mapped over by the caller.
    assert_eq!(
        range(&mut file, &mut mock, ioctl::UVM_FREE, 0x2_0562_0000, 0x1000),
        ADDRESS
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x2_0562_0000,
            0x1000
        ),
        IN_USE
    );
    // uvm_unregister_channel: stop, then drop the range references; the mappings go with
    // the last channel of the group.
    assert_eq!(
        unregister_channel(&mut file, &mut mock, 0x61),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(unregister_channel(&mut file, &mut mock, 0x60), 0);
    assert_eq!(mock.taken(), ["stop_channel 9060", "release_channel 9060"]);
    assert_eq!(
        unregister_channel(&mut file, &mut mock, 0x60),
        status::INVALID_CHANNEL.0
    );
    assert_eq!(unregister_channel(&mut file, &mut mock, 0x66), 0);
    assert_eq!(
        mock.taken(),
        [
            "stop_channel 9066",
            "unmap_channel_resource 101 205620000 1000",
            "unmap_channel_resource 101 205630000 20000",
            "unmap_channel_resource 101 205601000 3000",
            "release_channel 9066",
        ]
    );
    // A failed mapping or bind undoes the registration.
    mock.fail = Some(("bind_channel", status::NOT_SUPPORTED));
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0570_0000,
            0x10_0000
        ),
        status::NOT_SUPPORTED.0
    );
    mock.fail = None;
    let log = mock.taken();
    assert_eq!(log.len(), 9);
    assert_eq!(log[8], "release_channel 9060");
    assert_eq!(file.va_space().unwrap().registered_channels(), 3);
    // A transient NO_MEMORY during bind_channel (e.g. global context PT OOM) unwinds cleanly
    // and allows a subsequent bind retry to succeed.
    mock.fail = Some(("bind_channel", status::NO_MEMORY));
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0570_0000,
            0x10_0000
        ),
        status::NO_MEMORY.0
    );
    assert_eq!(file.va_space().unwrap().registered_channels(), 3);
    mock.fail = None;
    mock.taken();
    assert_eq!(
        register_channel(
            &mut file,
            &mut mock,
            &UUID_A,
            0x60,
            0x2_0570_0000,
            0x10_0000
        ),
        0
    );
    assert_eq!(file.va_space().unwrap().registered_channels(), 4);
    assert_eq!(unregister_channel(&mut file, &mut mock, 0x60), 0);
    mock.taken();
    assert_eq!(file.va_space().unwrap().registered_channels(), 3);
    // Unregistering the GPU VA space stops and releases what is left, then destroys it.
    assert_eq!(
        call(
            &mut file,
            &mut mock,
            ioctl::UVM_UNREGISTER_GPU_VASPACE,
            &[(0, &UUID_A)]
        )
        .0,
        0
    );
    let log = mock.taken();
    assert_eq!(
        &log[..3],
        [
            "stop_channel 9084",
            "stop_channel 9072",
            "stop_channel 9070"
        ]
    );
    assert_eq!(log.last().unwrap(), "destroy_gpu_va_space 101");
    assert_eq!(file.va_space().unwrap().registered_channels(), 0);
    assert_eq!(file.va_space().unwrap().ranges().count(), 1);
}

#[test]
fn mmap_and_release_follow_uvm_mmap_and_uvm_release() {
    let (mut file, mut mock) = (TestFile::open(), Mock::default());
    let vma = Vma {
        start: 0x7f00_0000_0000,
        end: 0x7f00_0020_0000,
        offset: 0x7f00_0000_0000,
        shared_rw: true,
        same_mm: true,
    };
    // Before UVM_INITIALIZE: -EBADFD.
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(-77));
    assert_eq!(call(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &[]).0, 0);
    // offset must equal the address; the mapping must be shared and writable: -EINVAL.
    assert_eq!(
        file.mmap(&ENV, &mut mock, &Vma { offset: 0, ..vma }),
        Ok(-22)
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                shared_rw: false,
                ..vma
            }
        ),
        Ok(-22)
    );
    // With an mm association, only the creating mm may map: -EOPNOTSUPP.
    assert_eq!(
        file.mmap(
            &MM_ENV,
            &mut mock,
            &Vma {
                same_mm: false,
                ..vma
            }
        ),
        Ok(-95)
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                same_mm: false,
                ..vma
            }
        ),
        Ok(0)
    );
    // The VMA became a managed range: a collision is -EADDRINUSE, and UVM_FREE refuses it.
    assert_eq!(file.mmap(&ENV, &mut mock, &vma), Ok(-98));
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x7f00_0010_0000,
            0x1000
        ),
        IN_USE
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_FREE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        ADDRESS
    );
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        0
    );
    // An external range is not one that expects an mmap.
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            0x1000,
            0x1000
        ),
        0
    );
    assert_eq!(
        file.mmap(
            &ENV,
            &mut mock,
            &Vma {
                start: 0x1000,
                end: 0x2000,
                offset: 0x1000,
                ..vma
            }
        ),
        Ok(-98)
    );
    // Managed memory cannot be handed to a GPU VA space here.
    assert_eq!(register_gpu(&mut file, &mut mock, &UUID_A).0, 0);
    let mut block = [0u8; 0x20];
    block[..16].copy_from_slice(&UUID_A);
    assert!(file
        .ioctl(
            &ENV,
            &mut mock,
            ioctl::UVM_REGISTER_GPU_VASPACE,
            &mut block,
            MmTarget::NotUvm
        )
        .is_err());
    file.vma_closed(0x7f00_0000_0000);
    assert_eq!(
        range(
            &mut file,
            &mut mock,
            ioctl::UVM_VALIDATE_VA_RANGE,
            0x7f00_0000_0000,
            0x20_0000
        ),
        ADDRESS
    );
    // Closing the file tears everything down: channels, mappings, pools, the GPU VA
    // space, and the GPU reference (libcuda never issues UVM_UNREGISTER_GPU).
    assert_eq!(register_va_space(&mut file, &mut mock, &UUID_A), 0);
    assert_eq!(
        register_channel(&mut file, &mut mock, &UUID_A, 0x84, 0, 0),
        0
    );
    assert_eq!(
        map(
            &mut file,
            &mut mock,
            0x1000,
            0x1000,
            &[attributes(&UUID_A, [0; 5])],
            1
        ),
        0
    );
    assert_eq!(pool(&mut file, &mut mock, 0x2000, 0x1000, &[], 0), 0);
    mock.taken();
    file.release(&mut mock).unwrap();
    assert_eq!(
        mock.taken(),
        [
            "stop_channel 9084",
            "release_channel 9084",
            "unmap_external 101 1000 1000",
            "pool_unmap_user 2000 101",
            "destroy_gpu_va_space 101",
            "pool_free 2000",
            "release_gpu 0",
        ]
    );
    assert!(matches!(file, File::Uninitialized));
}

#[test]
fn a_full_table_answers_no_memory() {
    let (mut file, mut mock) = (File::<2, 1>::open(), Mock::default());
    let request = |file: &mut File<2, 1>, mock: &mut Mock, command: u32, base: u64| {
        let route = ioctl::route_of(command).unwrap();
        let mut block = vec![0u8; route.size];
        put64(&mut block, 0, base);
        put64(&mut block, 8, 0x1000);
        file.ioctl(&ENV, mock, command, &mut block, MmTarget::NotUvm)
            .unwrap();
        ioctl::get32(&block, route.status)
    };
    assert_eq!(request(&mut file, &mut mock, ioctl::UVM_INITIALIZE, 0), 0);
    for base in [0x1000, 0x2000] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, base),
            0
        );
    }
    // The module allocates the range object before it looks for collisions.
    for base in [0x3000, 0x1000] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_EXTERNAL_RANGE, base),
            status::NO_MEMORY.0
        );
    }
    for expected in [0, 0, status::NO_MEMORY.0] {
        assert_eq!(
            request(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, 0),
            expected
        );
    }
}

#[test]
#[ignore = "needs NV_RS_UVM_IOCTL_LAYOUT (target/uvm/ioctl-layout.txt)"]
fn ioctl_layout_matches_the_public_headers() {
    let text = std::fs::read_to_string(std::env::var("NV_RS_UVM_IOCTL_LAYOUT").unwrap()).unwrap();
    let hex = |text: &str| usize::from_str_radix(text, 16).unwrap();
    // Offsets the handlers of `va_space` read and write.
    let used: &[(&str, &str, usize, usize)] = &[
        ("UVM_INITIALIZE", "flags", 0, 8),
        ("UVM_MM_INITIALIZE", "uvmFd", 0, 4),
        ("UVM_PAGEABLE_MEM_ACCESS", "pageableMemAccess", 0, 1),
        ("UVM_REGISTER_GPU", "gpu_uuid", 0, 16),
        ("UVM_REGISTER_GPU", "numaEnabled", 0x10, 1),
        ("UVM_REGISTER_GPU", "numaNodeId", 0x14, 4),
        ("UVM_REGISTER_GPU", "rmCtrlFd", 0x18, 4),
        ("UVM_REGISTER_GPU", "hClient", 0x1c, 4),
        ("UVM_REGISTER_GPU", "hSmcPartRef", 0x20, 4),
        ("UVM_UNREGISTER_GPU", "gpu_uuid", 0, 16),
        ("UVM_CREATE_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_DESTROY_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_SET_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_SET_RANGE_GROUP", "requestedBase", 8, 8),
        ("UVM_SET_RANGE_GROUP", "length", 0x10, 8),
        (
            "UVM_PREVENT_MIGRATION_RANGE_GROUPS",
            "rangeGroupIds",
            0,
            0x100,
        ),
        (
            "UVM_PREVENT_MIGRATION_RANGE_GROUPS",
            "numGroupIds",
            0x100,
            8,
        ),
        (
            "UVM_ALLOW_MIGRATION_RANGE_GROUPS",
            "rangeGroupIds",
            0,
            0x100,
        ),
        ("UVM_ALLOW_MIGRATION_RANGE_GROUPS", "numGroupIds", 0x100, 8),
        ("UVM_MIGRATE_RANGE_GROUP", "rangeGroupId", 0, 8),
        ("UVM_MIGRATE_RANGE_GROUP", "destinationUuid", 8, 16),
        ("UVM_SET_PREFERRED_LOCATION", "requestedBase", 0, 8),
        ("UVM_SET_PREFERRED_LOCATION", "length", 8, 8),
        ("UVM_SET_PREFERRED_LOCATION", "preferredLocation", 0x10, 16),
        (
            "UVM_SET_PREFERRED_LOCATION",
            "preferredCpuNumaNode",
            0x20,
            4,
        ),
        ("UVM_UNSET_PREFERRED_LOCATION", "requestedBase", 0, 8),
        ("UVM_UNSET_PREFERRED_LOCATION", "length", 8, 8),
        ("UVM_SET_ACCESSED_BY", "requestedBase", 0, 8),
        ("UVM_SET_ACCESSED_BY", "length", 8, 8),
        ("UVM_SET_ACCESSED_BY", "accessedByUuid", 0x10, 16),
        ("UVM_UNSET_ACCESSED_BY", "requestedBase", 0, 8),
        ("UVM_UNSET_ACCESSED_BY", "length", 8, 8),
        ("UVM_UNSET_ACCESSED_BY", "accessedByUuid", 0x10, 16),
        ("UVM_ENABLE_READ_DUPLICATION", "requestedBase", 0, 8),
        ("UVM_ENABLE_READ_DUPLICATION", "length", 8, 8),
        ("UVM_DISABLE_READ_DUPLICATION", "requestedBase", 0, 8),
        ("UVM_DISABLE_READ_DUPLICATION", "length", 8, 8),
        ("UVM_MIGRATE", "base", 0, 8),
        ("UVM_MIGRATE", "length", 8, 8),
        ("UVM_MIGRATE", "destinationUuid", 0x10, 16),
        ("UVM_MIGRATE", "flags", 0x20, 4),
        ("UVM_MIGRATE", "semaphoreAddress", 0x28, 8),
        ("UVM_MIGRATE", "semaphorePayload", 0x30, 4),
        ("UVM_MIGRATE", "cpuNumaNode", 0x34, 4),
        ("UVM_MIGRATE", "userSpaceStart", 0x38, 8),
        ("UVM_MIGRATE", "userSpaceLength", 0x40, 8),
        ("UVM_DISCARD", "base", 0, 8),
        ("UVM_DISCARD", "length", 8, 8),
        ("UVM_DISCARD", "flags", 0x10, 8),
        ("UVM_PAGEABLE_MEM_ACCESS_ON_GPU", "gpu_uuid", 0, 16),
        (
            "UVM_PAGEABLE_MEM_ACCESS_ON_GPU",
            "pageableMemAccess",
            0x10,
            1,
        ),
        ("UVM_ENABLE_PEER_ACCESS", "gpuUuidA", 0, 16),
        ("UVM_ENABLE_PEER_ACCESS", "gpuUuidB", 0x10, 16),
        ("UVM_DISABLE_PEER_ACCESS", "gpuUuidA", 0, 16),
        ("UVM_DISABLE_PEER_ACCESS", "gpuUuidB", 0x10, 16),
        ("UVM_REGISTER_GPU_VASPACE", "gpuUuid", 0, 16),
        ("UVM_REGISTER_GPU_VASPACE", "rmCtrlFd", 0x10, 4),
        ("UVM_REGISTER_GPU_VASPACE", "hClient", 0x14, 4),
        ("UVM_REGISTER_GPU_VASPACE", "hVaSpace", 0x18, 4),
        ("UVM_UNREGISTER_GPU_VASPACE", "gpuUuid", 0, 16),
        ("UVM_REGISTER_CHANNEL", "gpuUuid", 0, 16),
        ("UVM_REGISTER_CHANNEL", "rmCtrlFd", 0x10, 4),
        ("UVM_REGISTER_CHANNEL", "hClient", 0x14, 4),
        ("UVM_REGISTER_CHANNEL", "hChannel", 0x18, 4),
        ("UVM_REGISTER_CHANNEL", "base", 0x20, 8),
        ("UVM_REGISTER_CHANNEL", "length", 0x28, 8),
        // Present in the block but not read by uvm_api_unregister_channel.
        ("UVM_UNREGISTER_CHANNEL", "gpuUuid", 0, 16),
        ("UVM_UNREGISTER_CHANNEL", "hClient", 0x10, 4),
        ("UVM_UNREGISTER_CHANNEL", "hChannel", 0x14, 4),
        ("UVM_CREATE_EXTERNAL_RANGE", "base", 0, 8),
        ("UVM_CREATE_EXTERNAL_RANGE", "length", 8, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "base", 0, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "length", 8, 8),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "offset", 0x10, 8),
        (
            "UVM_MAP_EXTERNAL_ALLOCATION",
            "perGpuAttributes",
            0x18,
            0x2400,
        ),
        (
            "UVM_MAP_EXTERNAL_ALLOCATION",
            "gpuAttributesCount",
            0x2418,
            8,
        ),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "rmCtrlFd", 0x2420, 4),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "hClient", 0x2424, 4),
        ("UVM_MAP_EXTERNAL_ALLOCATION", "hMemory", 0x2428, 4),
        ("UVM_FREE", "base", 0, 8),
        ("UVM_FREE", "length", 8, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "base", 0, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "length", 8, 8),
        ("UVM_MAP_DYNAMIC_PARALLELISM_REGION", "gpuUuid", 0x10, 16),
        ("UVM_ALLOC_SEMAPHORE_POOL", "base", 0, 8),
        ("UVM_ALLOC_SEMAPHORE_POOL", "length", 8, 8),
        ("UVM_ALLOC_SEMAPHORE_POOL", "perGpuAttributes", 0x10, 0x2400),
        ("UVM_ALLOC_SEMAPHORE_POOL", "gpuAttributesCount", 0x2410, 8),
        ("UVM_VALIDATE_VA_RANGE", "base", 0, 8),
        ("UVM_VALIDATE_VA_RANGE", "length", 8, 8),
    ];
    let (mut routes, mut fields, mut attribute_fields) = (0, 0, 0);
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let field: Vec<&str> = line.split(' ').collect();
        match field[0] {
            "ioctl" => {
                let route = ioctl::ROUTES[routes];
                assert_eq!(
                    (
                        hex(field[1]) as u32,
                        field[2],
                        hex(field[3]),
                        hex(field[4]),
                        field[5] == "1",
                        field[6] == "1"
                    ),
                    (
                        route.command,
                        route.name,
                        route.size,
                        route.status,
                        route.needs_va_space,
                        route.heap
                    )
                );
                routes += 1;
            }
            "field" if field[2] == "rmStatus" => {
                let route = ioctl::ROUTES
                    .iter()
                    .find(|route| route.name == field[1])
                    .unwrap();
                assert_eq!((hex(field[3]), hex(field[4])), (route.status, 4));
            }
            "field" => {
                let expected = used
                    .iter()
                    .find(|entry| entry.0 == field[1] && entry.1 == field[2]);
                let expected = expected.unwrap_or_else(|| panic!("{line} is not used"));
                assert_eq!(
                    (hex(field[3]), hex(field[4])),
                    (expected.2, expected.3),
                    "{line}"
                );
                fields += 1;
            }
            "attributes" => assert_eq!(hex(field[1]), ioctl::ATTRIBUTES_SIZE),
            "attribute" => {
                let offsets = [
                    ("gpuUuid", 0, 16),
                    ("gpuMappingType", 0x10, 4),
                    ("gpuCachingType", 0x14, 4),
                    ("gpuFormatType", 0x18, 4),
                    ("gpuElementBits", 0x1c, 4),
                    ("gpuCompressionType", 0x20, 4),
                ];
                assert!(
                    offsets.contains(&(field[1], hex(field[2]), hex(field[3]))),
                    "{line}"
                );
                attribute_fields += 1;
            }
            "constant" => {
                let value = u64::from_str_radix(field[2], 16).unwrap();
                let expected = match field[1] {
                    "UVM_DEINITIALIZE" => u64::from(ioctl::UVM_DEINITIALIZE),
                    "UVM_MAX_GPUS" => ioctl::MAX_GPUS as u64,
                    "UVM_INIT_FLAGS_MASK" => ioctl::INIT_FLAGS_MASK,
                    other => panic!("constant {other}"),
                };
                assert_eq!(value, expected, "{line}");
            }
            other => panic!("record {other}"),
        }
    }
    assert_eq!(
        (routes, fields, attribute_fields),
        (ioctl::ROUTES.len(), used.len(), 6)
    );
}

/// Value of `"key":` in one flat JSON object line (a string without escapes, or a number).
fn json<'a>(line: &'a str, key: &str) -> &'a str {
    let start = line.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
    let rest = &line[start..];
    match rest.strip_prefix('"') {
        Some(text) => &text[..text.find('"').unwrap()],
        None => &rest[..rest.find([',', '}']).unwrap()],
    }
}

#[test]
#[ignore = "needs NV_RS_UVM_CAPTURE (captured ioctl payloads of the original)"]
fn captured_uvm_requests_are_answered_as_by_the_original() {
    // analysis-580.178.04/reports/cuda-compute-exact-allocation-ioctl-payloads.jsonl: a
    // libcuda context on the original driver with eight V100s visible. Each line has the
    // parameter block before and after the ioctl.
    //
    // The environment is the loaded module's (no MMU notifiers). The backend accepts every
    // request, reports each GPU as a Volta GPU without NUMA onlining under the UUID it was
    // asked for, and reports no context buffers for any channel: which buffers the eight
    // graphics channels have is RM state (nvUvmInterfaceRetainChannel) that the capture
    // does not contain, and no reply byte depends on it.
    //
    // Masks: none. Every byte of every reply is compared.
    let text = std::fs::read_to_string(std::env::var("NV_RS_UVM_CAPTURE").unwrap()).unwrap();
    let mut va_file = File::<128, 40>::open();
    let mut mm_file = File::<128, 40>::open();
    let mut mock = Mock::default();
    let mut counts = std::collections::BTreeMap::<u32, usize>::new();
    let mut mapped_pool = false;
    for line in text
        .lines()
        .filter(|line| json(line, "device") == "/dev/nvidia-uvm")
    {
        let command =
            u32::from_str_radix(json(line, "request").trim_start_matches("0x"), 16).unwrap();
        let parse = |key| -> Vec<u8> {
            let text = json(line, key);
            (0..text.len() / 2)
                .map(|at| u8::from_str_radix(&text[2 * at..2 * at + 2], 16).unwrap())
                .collect()
        };
        let (mut block, after) = (parse("before"), parse("after"));
        let route = ioctl::route_of(command).unwrap();
        assert_eq!(block.len(), route.size, "captured size of {}", route.name);
        assert_eq!(
            (json(line, "return"), json(line, "size_requested")),
            ("0", &*format!("{}", route.size))
        );
        // Descriptor 9 is the VA space file, 10 the mm file (it names 9).
        let returned = match json(line, "fd") {
            "9" => {
                if command == ioctl::UVM_FREE && ioctl::get64(&block, 0) == 0x2_06a0_0000 {
                    // libcuda replaced the pool's mapping by an anonymous one first.
                    assert!(mapped_pool);
                    va_file.vma_closed(0x2_06a0_0000);
                }
                va_file.ioctl(&ENV, &mut mock, command, &mut block, MmTarget::NotUvm)
            }
            "10" => {
                assert_eq!(
                    (command, ioctl::get32(&block, 0)),
                    (ioctl::UVM_MM_INITIALIZE, 9)
                );
                mm_file.ioctl(
                    &ENV,
                    &mut mock,
                    command,
                    &mut block,
                    MmTarget::Other(&mut va_file),
                )
            }
            other => panic!("descriptor {other}"),
        };
        assert_eq!(returned, Ok(0));
        assert_eq!(
            block,
            after,
            "reply of {} (request {})",
            route.name,
            counts.values().sum::<usize>() + 1
        );
        *counts.entry(command).or_default() += 1;
        if command == ioctl::UVM_ALLOC_SEMAPHORE_POOL {
            // The strace of the same sequence shows the pool mapped right after this
            // ioctl: mmap(0x206a00000, 2 MiB, MAP_SHARED | MAP_FIXED, offset = address).
            let vma = Vma {
                start: 0x2_06a0_0000,
                end: 0x2_06c0_0000,
                offset: 0x2_06a0_0000,
                shared_rw: true,
                same_mm: true,
            };
            assert_eq!(va_file.mmap(&ENV, &mut mock, &vma), Ok(0));
            mapped_pool = true;
        }
    }
    let seen: Vec<(u32, usize)> = counts.into_iter().collect();
    assert_eq!(
        seen,
        [
            (0x17, 15),
            (0x18, 14),
            (0x19, 1),
            (0x1a, 1),
            (0x1b, 32),
            (0x1c, 32),
            (0x21, 27),
            (0x22, 29),
            (0x25, 8),
            (0x27, 1),
            (0x41, 1),
            (0x44, 1),
            (0x48, 1),
            (0x49, 27),
            (0x4b, 1),
            (0x3000_0001, 1)
        ]
    );
    // What is left when libcuda is done: nothing but the eight registered GPUs.
    let va_space = va_file.va_space().unwrap();
    assert_eq!(
        (va_space.ranges().count(), va_space.registered_channels()),
        (0, 0)
    );
    assert_eq!(
        mock.log
            .iter()
            .filter(|line| line.starts_with("map_external"))
            .count(),
        27
    );
    assert_eq!(
        mock.log
            .iter()
            .filter(|line| line.starts_with("unmap_external"))
            .count(),
        27
    );
    mock.taken();
    va_file.release(&mut mock).unwrap();
    assert_eq!(mock.log.len(), 8);
    assert!(mock.log.iter().all(|line| line.starts_with("release_gpu")));
    std::println!("192 captured UVM ioctls replied identically, no mask");
}

/// Keep the helper types in use where a test does not need them.
#[test]
fn environment_of_the_proprietary_build() {
    assert_eq!(
        (ENV.va_space_mm, ENV.pageable_memory, ENV.cpu_va_bits),
        (false, false, 48)
    );
    assert_eq!(GpuProperties::volta(3, UUID_C).max_channel_va, 1 << 40);
    let _: Option<String> = None;
}

#[test]
fn pageable_on_gpu_atomics_and_maintenance_ioctls_match_580() {
    let (mut file, mut mock) = (File::<8, 4>::open(), Mock::default());
    let run = |file: &mut File<8, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]| -> u32 {
        file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm)
            .unwrap();
        let route = ioctl::route_of(cmd).unwrap();
        ioctl::get32(block, route.status)
    };
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // Unregistered GPU -> INVALID_DEVICE (0x1b) for pageable_on_gpu & system_wide_atomics.
    let mut pg_gpu = vec![0u8; 0x18];
    pg_gpu[0..16].copy_from_slice(&UUID_A);
    pg_gpu[16] = 0xff;
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS_ON_GPU,
            &mut pg_gpu
        ),
        status::INVALID_DEVICE.0
    );
    let mut atomics = vec![0u8; 0x14];
    atomics[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::INVALID_DEVICE.0
    );

    // Register GPU A.
    let mut reg = vec![0u8; 0x28];
    reg[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg),
        0
    );

    // Registered GPU A -> pageable_on_gpu succeeds (0 on non-HMM ENV), atomics -> NOT_SUPPORTED on Volta+.
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PAGEABLE_MEM_ACCESS_ON_GPU,
            &mut pg_gpu
        ),
        0
    );
    assert_eq!(pg_gpu[16], 0);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::NOT_SUPPORTED.0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_SYSTEM_WIDE_ATOMICS,
            &mut atomics
        ),
        status::NOT_SUPPORTED.0
    );

    // Maintenance ioctls: flush events, clean up zombie resources, clear access counters.
    for cmd in [
        ioctl::UVM_TOOLS_FLUSH_EVENTS,
        ioctl::UVM_CLEAN_UP_ZOMBIE_RESOURCES,
        ioctl::UVM_CLEAR_ALL_ACCESS_COUNTERS,
    ] {
        let mut blk = vec![0u8; 4];
        assert_eq!(run(&mut file, &mut mock, cmd, &mut blk), 0);
    }

    // Range group migration policy & set_range_group.
    let mut create_rg = vec![0u8; 0x10];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_RANGE_GROUP,
            &mut create_rg
        ),
        0
    );
    let rg_id = ioctl::get64(&create_rg, 0);
    let mut mig_rg = vec![0u8; 0x110];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut mig_rg, 0, rg_id);
    put64(&mut mig_rg, 0x100, 1);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOW_MIGRATION_RANGE_GROUPS,
            &mut mig_rg
        ),
        0
    );
    let mut set_rg = vec![0u8; 0x20];
    put64(&mut set_rg, 0, 999);
    put64(&mut set_rg, 8, 0x10000);
    put64(&mut set_rg, 16, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        status::OBJECT_NOT_FOUND.0
    );
    put64(&mut set_rg, 0, rg_id);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        status::INVALID_ADDRESS.0
    );

    // Peer access: register GPU B, enable A<->B, duplicate enable fails, disable succeeds, double disable fails.
    let mut reg_b = vec![0u8; 0x28];
    reg_b[0..16].copy_from_slice(&UUID_B);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_b),
        0
    );
    let mut peer = vec![0u8; 0x24];
    peer[0..16].copy_from_slice(&UUID_A);
    peer[16..32].copy_from_slice(&UUID_B);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_PEER_ACCESS,
            &mut peer
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_PEER_ACCESS,
            &mut peer
        ),
        status::INVALID_DEVICE.0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_PEER_ACCESS,
            &mut peer
        ),
        0
    );
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_DISABLE_PEER_ACCESS,
            &mut peer
        ),
        status::INVALID_DEVICE.0
    );

    // Memory policy & discard ioctls (uvm_policy.c error ordering).
    for cmd in [
        ioctl::UVM_SET_PREFERRED_LOCATION,
        ioctl::UVM_UNSET_PREFERRED_LOCATION,
        ioctl::UVM_ENABLE_READ_DUPLICATION,
        ioctl::UVM_DISABLE_READ_DUPLICATION,
        ioctl::UVM_SET_ACCESSED_BY,
        ioctl::UVM_UNSET_ACCESSED_BY,
    ] {
        let route = ioctl::route_of(cmd).unwrap();
        let mut blk = vec![0u8; route.size];
        assert_eq!(
            run(&mut file, &mut mock, cmd, &mut blk),
            status::INVALID_ADDRESS.0
        );
    }
    let mut discard = vec![0u8; 0x20];
    put64(&mut discard, 16, 2); // invalid flags -> INVALID_ARGUMENT before range check
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut discard, 16, 1); // UVM_DISCARD_FLAGS_UNMAP -> INVALID_ADDRESS on non-managed range
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        status::INVALID_ADDRESS.0
    );

    // UVM_MIGRATE_RANGE_GROUP (0x35): rangeGroupId @ 0, destinationUuid @ 8.
    let mut mig_rg_io = vec![0u8; 0x20];
    put64(&mut mig_rg_io, 0, 999);
    mig_rg_io[8..24].copy_from_slice(&CPU_UUID); // CPU UUID
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg_io
        ),
        status::OBJECT_NOT_FOUND.0
    );
    put64(&mut mig_rg_io, 0, rg_id);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg_io
        ),
        0
    );

    // UVM_MIGRATE (0x33): invalid range -> INVALID_ADDRESS, invalid flags -> INVALID_ARGUMENT,
    // missing GPU VA space -> INVALID_DEVICE.
    let mut mig = vec![0u8; 0x50];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_ADDRESS.0
    );
    put64(&mut mig, 0, 0x10000);
    put64(&mut mig, 8, 0x1000);
    put32(&mut mig, 32, 4); // test-only flag -> INVALID_ARGUMENT
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_ARGUMENT.0
    );
    put32(&mut mig, 32, 0);
    mig[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig),
        status::INVALID_DEVICE.0
    );

    // UVM_ALLOC_DEVICE_P2P (0x4e): invalid range -> INVALID_ARGUMENT, unregistered -> INVALID_DEVICE, registered -> NOT_SUPPORTED.
    let mut p2p_alloc = vec![0u8; 0x38];
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::INVALID_ARGUMENT.0
    );
    put64(&mut p2p_alloc, 0, 0x10000);
    put64(&mut p2p_alloc, 8, 0x1000);
    p2p_alloc[24..40].copy_from_slice(&UUID_C);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::INVALID_DEVICE.0
    );
    p2p_alloc[24..40].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_DEVICE_P2P,
            &mut p2p_alloc
        ),
        status::NOT_SUPPORTED.0
    );

    // UVM_POPULATE_PAGEABLE (0x47): non-zero flags -> INVALID_ARGUMENT, invalid range -> INVALID_ADDRESS, valid -> OK.
    let mut pop = vec![0u8; 0x18];
    put32(&mut pop, 16, 1);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        status::INVALID_ARGUMENT.0
    );
    put32(&mut pop, 16, 0);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        status::INVALID_ADDRESS.0
    );
    put64(&mut pop, 0, 0x10000);
    put64(&mut pop, 8, 0x2000);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_POPULATE_PAGEABLE, &mut pop),
        0
    );

    // UVM_MAP_EXTERNAL_SPARSE (0x4a): unaligned/missing range -> INVALID_ADDRESS, missing VA space -> INVALID_DEVICE.
    let mut sparse = vec![0u8; 0x28];
    put64(&mut sparse, 0, 0x1000);
    put64(&mut sparse, 8, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MAP_EXTERNAL_SPARSE,
            &mut sparse
        ),
        status::INVALID_ADDRESS.0
    );
    let mut ext = vec![0u8; 0x18];
    put64(&mut ext, 0, 0x10_0000);
    put64(&mut ext, 8, 0x20_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_CREATE_EXTERNAL_RANGE,
            &mut ext
        ),
        0
    );
    put64(&mut sparse, 0, 0x10_0000);
    put64(&mut sparse, 8, 0x10_0000);
    sparse[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MAP_EXTERNAL_SPARSE,
            &mut sparse
        ),
        status::INVALID_DEVICE.0
    );
}

#[test]
fn managed_range_policy_and_migrate_match_uvm_policy_c() {
    fn run(file: &mut File<16, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(
            file.ioctl(
                &Environment::PROPRIETARY_BUILD,
                mock,
                cmd,
                block,
                MmTarget::NotUvm,
            )
            .unwrap(),
            0
        );
        let off = ioctl::route_of(cmd).unwrap().status;
        u32::from_le_bytes(block[off..off + 4].try_into().unwrap())
    }
    let mut mock = Mock::default();
    let mut file = File::<16, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // mmap creates a RangeKind::Managed range [0x4000_0000, 0x4020_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4020_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(
        file.mmap(&Environment::PROPRIETARY_BUILD, &mut mock, &vma)
            .unwrap(),
        0
    );

    // UVM_DISABLE_READ_DUPLICATION / UVM_ENABLE_READ_DUPLICATION succeed on managed subrange.
    for cmd in [
        ioctl::UVM_DISABLE_READ_DUPLICATION,
        ioctl::UVM_ENABLE_READ_DUPLICATION,
        ioctl::UVM_UNSET_PREFERRED_LOCATION,
    ] {
        let route = ioctl::route_of(cmd).unwrap();
        let mut blk = vec![0u8; route.size];
        put64(&mut blk, 0, 0x4000_0000);
        put64(&mut blk, 8, 0x20_0000);
        assert_eq!(run(&mut file, &mut mock, cmd, &mut blk), 0);
    }

    // UVM_SET_PREFERRED_LOCATION with CPU UUID succeeds; unknown GPU -> INVALID_DEVICE.
    let mut pref = vec![
        0u8;
        ioctl::route_of(ioctl::UVM_SET_PREFERRED_LOCATION)
            .unwrap()
            .size
    ];
    put64(&mut pref, 0, 0x4000_0000);
    put64(&mut pref, 8, 0x1_0000);
    pref[16..32].copy_from_slice(&CPU_UUID);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    pref[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        status::INVALID_DEVICE.0
    );

    // UVM_DISCARD and UVM_MIGRATE to CPU succeed on managed range.
    let mut discard = vec![0u8; 0x20];
    put64(&mut discard, 0, 0x4000_0000);
    put64(&mut discard, 8, 0x1_0000);
    put64(&mut discard, 16, 0);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_DISCARD, &mut discard),
        0
    );

    let mut mig = vec![0u8; 0x50];
    put64(&mut mig, 0, 0x4000_0000);
    put64(&mut mig, 8, 0x1_0000);
    mig[16..32].copy_from_slice(&CPU_UUID);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
}

#[test]
fn managed_policy_tracking_prefetch_and_range_group_migration() {
    fn run(file: &mut File<32, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(
            file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm)
                .unwrap(),
            0
        );
        let off = ioctl::route_of(cmd).unwrap().status;
        u32::from_le_bytes(block[off..off + 4].try_into().unwrap())
    }

    let mut mock = Mock::default();
    let mut file = File::<32, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // Register GPU A and its GPU VA space BEFORE mmap (matching libcuda order).
    let mut reg_gpu = vec![0u8; 0x28];
    reg_gpu[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg_gpu),
        0
    );

    let mut reg_va = vec![0u8; 0x20];
    reg_va[..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_REGISTER_GPU_VASPACE,
            &mut reg_va
        ),
        0
    );

    // Allocate a semaphore pool for async UVM_MIGRATE semaphore release testing.
    let mut sem = vec![0u8; 0x2420];
    put64(&mut sem, 0, 0x2000_0000);
    put64(&mut sem, 8, 0x1000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ALLOC_SEMAPHORE_POOL,
            &mut sem
        ),
        0
    );

    // mmap creates a 256 KiB managed range [0x4000_0000, 0x4004_0000).
    let vma = Vma {
        start: 0x4000_0000,
        end: 0x4004_0000,
        offset: 0x4000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let _ = mock.taken();

    // 1. Set preferred location to GPU A on first 128 KiB, CPU on second 128 KiB -> splits range.
    let mut pref = vec![0u8; 0x28];
    put64(&mut pref, 0, 0x4000_0000);
    put64(&mut pref, 8, 0x2_0000);
    pref[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    put64(&mut pref, 0, 0x4002_0000);
    put64(&mut pref, 8, 0x2_0000);
    pref[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut pref, 32, (-1i32) as u32);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref
        ),
        0
    );
    let managed: Vec<Range> = file
        .va_space()
        .unwrap()
        .ranges()
        .copied()
        .filter(|r| matches!(r.kind, RangeKind::Managed { .. }))
        .collect();
    assert_eq!(managed.len(), 2);
    for r in &managed {
        let RangeKind::Managed { vma_base, policy } = r.kind else {
            unreachable!()
        };
        assert_eq!(vma_base, 0x4000_0000);
        if r.start == 0x4000_0000 {
            assert_eq!(r.end, 0x4001_ffff);
            assert_eq!(policy.preferred_location, Some(ProcessorId::Gpu(0)));
        } else {
            assert_eq!(r.start, 0x4002_0000);
            assert_eq!(r.end, 0x4003_ffff);
            assert_eq!(policy.preferred_location, Some(ProcessorId::Cpu));
            assert_eq!(policy.preferred_nid, -1);
        }
    }

    // 2. SET_ACCESSED_BY on GPU A eagerly maps GPU PTEs when read duplication is not enabled.
    let mut acc = vec![0u8; 0x28];
    put64(&mut acc, 0, 0x4000_0000);
    put64(&mut acc, 8, 0x2_0000);
    acc[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_SET_ACCESSED_BY, &mut acc),
        0
    );
    assert_eq!(
        mock.taken(),
        vec!["managed_prefetch_gpu 101 40000000 20000"]
    );

    // 3. Enable read duplication on second half, then SET_ACCESSED_BY -> read dup takes precedence (no eager map).
    let mut rd = vec![0u8; 0x18];
    put64(&mut rd, 0, 0x4002_0000);
    put64(&mut rd, 8, 0x2_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_ENABLE_READ_DUPLICATION,
            &mut rd
        ),
        0
    );
    put64(&mut acc, 0, 0x4002_0000);
    put64(&mut acc, 8, 0x2_0000);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_SET_ACCESSED_BY, &mut acc),
        0
    );
    assert!(mock.taken().is_empty());

    // 4. Async UVM_MIGRATE to GPU A eagerly populates PTEs and releases semaphore.
    let mut mig = vec![0u8; 0x50];
    put64(&mut mig, 0, 0x4000_0000);
    put64(&mut mig, 8, 0x4_0000);
    mig[16..32].copy_from_slice(&UUID_A);
    put32(&mut mig, 32, 1); // UVM_MIGRATE_FLAG_ASYNC
    put64(&mut mig, 40, 0x2000_0000);
    put32(&mut mig, 48, 0x42);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_prefetch_gpu 101 40000000 40000",
            "semaphore_pool_release 20000000 0x42",
        ]
    );

    // 5. Async UVM_MIGRATE to CPU unmaps GPU PTEs and releases semaphore.
    mig[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut mig, 48, 0x43);
    put32(&mut mig, 52, (-1i32) as u32);
    assert_eq!(run(&mut file, &mut mock, ioctl::UVM_MIGRATE, &mut mig), 0);
    assert_eq!(
        mock.taken(),
        vec![
            "managed_unmap_gpu 101 40000000 40000",
            "semaphore_pool_release 20000000 0x43",
        ]
    );

    // 6. UVM_SET_RANGE_GROUP + UVM_MIGRATE_RANGE_GROUP migrates member ranges.
    let mut rg = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut rg),
        0
    );
    let rg_id = u64::from_le_bytes(rg[0..8].try_into().unwrap());
    let mut set_rg = vec![0u8; 0x20];
    put64(&mut set_rg, 0, rg_id);
    put64(&mut set_rg, 8, 0x4000_0000);
    put64(&mut set_rg, 16, 0x2_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        0
    );
    let mut mig_rg = vec![0u8; 0x20];
    put64(&mut mig_rg, 0, rg_id);
    mig_rg[8..24].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_MIGRATE_RANGE_GROUP,
            &mut mig_rg
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        vec!["managed_prefetch_gpu 101 40000000 20000"]
    );

    // 7. vma_closed removes all split managed sub-ranges for that VMA.
    file.vma_closed(0x4000_0000);
    assert!(file
        .va_space()
        .unwrap()
        .ranges()
        .all(|r| !matches!(r.kind, RangeKind::Managed { .. })));
}

#[test]
fn set_range_group_matches_580_layout_and_non_migratable_migration() {
    fn run(file: &mut File<32, 4>, mock: &mut Mock, cmd: u32, block: &mut [u8]) -> u32 {
        assert_eq!(
            file.ioctl(&ENV, mock, cmd, block, MmTarget::NotUvm)
                .unwrap(),
            0
        );
        let off = ioctl::route_of(cmd).unwrap().status;
        u32::from_le_bytes(block[off..off + 4].try_into().unwrap())
    }

    let mut mock = Mock::default();
    let mut file = File::<32, 4>::open();
    let mut init = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_INITIALIZE, &mut init),
        0
    );

    // Register GPU A + VA space and mmap a 256 KiB managed VMA at 0x5000_0000.
    let mut reg = vec![0u8; 0x28];
    reg[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_REGISTER_GPU, &mut reg),
        0
    );
    let mut vas = vec![0u8; 0x20];
    vas[0..16].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_REGISTER_GPU_VASPACE,
            &mut vas
        ),
        0
    );
    let vma = Vma {
        start: 0x5000_0000,
        end: 0x5004_0000,
        offset: 0x5000_0000,
        shared_rw: true,
        same_mm: true,
    };
    assert_eq!(file.mmap(&ENV, &mut mock, &vma).unwrap(), 0);
    let _ = mock.taken();

    // 1. rangeGroupId == 0 (UVM_RANGE_GROUP_ID_NONE) @ +0x00, requestedBase @ +0x08, length @ +0x10.
    let mut set_none = vec![0u8; 0x20];
    put64(&mut set_none, 0, 0);
    put64(&mut set_none, 8, 0x5000_0000);
    put64(&mut set_none, 16, 0x4_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_none
        ),
        0
    );

    // 2. Create a range group and mark it non-migratable via UVM_PREVENT_MIGRATION_RANGE_GROUPS.
    let mut rg = vec![0u8; 0x10];
    assert_eq!(
        run(&mut file, &mut mock, ioctl::UVM_CREATE_RANGE_GROUP, &mut rg),
        0
    );
    let rg_id = u64::from_le_bytes(rg[0..8].try_into().unwrap());
    let mut prevent = vec![0u8; 0x110];
    put64(&mut prevent, 0, rg_id);
    put64(&mut prevent, 0x100, 1);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_PREVENT_MIGRATION_RANGE_GROUPS,
            &mut prevent
        ),
        0
    );

    // 3. Adding a managed range WITHOUT preferred_location to a non-migratable group fails with
    //    NV_ERR_INVALID_ADDRESS (uvm_range_group.c:336).
    let mut set_rg = vec![0u8; 0x20];
    put64(&mut set_rg, 0, rg_id);
    put64(&mut set_rg, 8, 0x5000_0000);
    put64(&mut set_rg, 16, 0x2_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        status::INVALID_ADDRESS.0
    );

    // 4. Set preferred_location = GPU A on [0x5000_0000, +128 KiB) and CPU on [+128 KiB, +128 KiB).
    let mut pref_gpu = vec![0u8; 0x28];
    put64(&mut pref_gpu, 0, 0x5000_0000);
    put64(&mut pref_gpu, 8, 0x2_0000);
    pref_gpu[16..32].copy_from_slice(&UUID_A);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref_gpu
        ),
        0
    );
    let mut pref_cpu = vec![0u8; 0x28];
    put64(&mut pref_cpu, 0, 0x5002_0000);
    put64(&mut pref_cpu, 8, 0x2_0000);
    pref_cpu[16..32].copy_from_slice(&CPU_UUID);
    put32(&mut pref_cpu, 32, u32::MAX);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_PREFERRED_LOCATION,
            &mut pref_cpu
        ),
        0
    );
    mock.taken();

    // 5. Now UVM_SET_RANGE_GROUP on the full 256 KiB succeeds and migrates each sub-range to its
    //    preferred location (GPU prefetch + CPU unmap).
    put64(&mut set_rg, 0, rg_id);
    put64(&mut set_rg, 8, 0x5000_0000);
    put64(&mut set_rg, 16, 0x4_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        vec![
            "managed_prefetch_gpu 101 50000000 20000",
            "managed_unmap_gpu 101 50020000 20000",
        ]
    );
    let rg_at = |file: &File<32, 4>, addr: u64| -> u64 {
        file.va_space()
            .unwrap()
            .ranges()
            .find_map(|r| {
                if r.start <= addr && addr <= r.end {
                    if let RangeKind::Managed { policy, .. } = r.kind {
                        return Some(policy.range_group_id);
                    }
                }
                None
            })
            .unwrap()
    };
    assert_eq!(rg_at(&file, 0x5000_0000), rg_id);
    assert_eq!(rg_at(&file, 0x5002_0000), rg_id);

    // 5b. Re-assigning an interior span to the same non-migratable range group still splits
    //     at the requested boundaries and migrates the interior span.
    put64(&mut set_rg, 0, rg_id);
    put64(&mut set_rg, 8, 0x5000_8000);
    put64(&mut set_rg, 16, 0x1_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        0
    );
    assert_eq!(
        mock.taken(),
        vec!["managed_prefetch_gpu 101 50008000 10000"]
    );
    assert_eq!(rg_at(&file, 0x5000_8000), rg_id);

    // 6. Clearing back to UVM_RANGE_GROUP_ID_NONE (0) detaches the range group.
    put64(&mut set_rg, 0, 0);
    put64(&mut set_rg, 8, 0x5000_0000);
    put64(&mut set_rg, 16, 0x4_0000);
    assert_eq!(
        run(
            &mut file,
            &mut mock,
            ioctl::UVM_SET_RANGE_GROUP,
            &mut set_rg
        ),
        0
    );
    assert_eq!(rg_at(&file, 0x5000_0000), 0);
    assert_eq!(rg_at(&file, 0x5002_0000), 0);
}
