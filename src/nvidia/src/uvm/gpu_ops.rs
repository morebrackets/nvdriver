//! RM side of the UVM interface: the `rm_gpu_ops_*` entry points `nvidia-uvm` reaches
//! through `nvUvmInterface*` (580.178.04).
//!
//! Implemented here, each from the original's instructions and compared with them by
//! `tools/check_uvm_gpu_ops_binary.py` (record `target/uvm/original-gpu-ops.txt`, replayed
//! by `uvm::gpu_ops_tests`):
//!
//! | entry point | thunk target | public name |
//! |---|---|---|
//! | `rm_gpu_ops_create_session` | `_nv046789rm` (+ `_nv046788rm`) | nvGpuOpsCreateSession |
//! | `rm_gpu_ops_destroy_session` | `_nv046793rm` | nvGpuOpsDestroySession |
//! | `rm_gpu_ops_get_gpu_info` | `_nv046818rm` (+ `_nv028356rm`, `_nv017016rm`, `_nv029342rm`, `_nv029343rm`, `_nv018690rm`, `_nv054095rm`) | nvGpuOpsGetGpuInfo |
//!
//! These functions are compositions of RM API operations on the kernel interface
//! (`rmapiGetInterface(RMAPI_EXTERNAL_KERNEL)`, `_nv054239rm(1)`) and of a few direct reads
//! of GPU engine objects. Both are provider traits here: `RmApi` and `GpuLookup`. A
//! provider that cannot answer returns `Unavailable`, which is passed up unchanged; an
//! executed original status is the `Ok` value.
//!
//! The per-context entry points live in sibling modules and share the providers defined
//! here and in `objects`: `device` (device_create, device_destroy) and `address_space`
//! (dup_address_space, address_space_create, address_space_destroy, set_page_directory,
//! unset_page_directory), `external_ptes` (dup_memory, free_duped_handle,
//! get_external_alloc_ptes) and `channel` (get_channel_resource_ptes, release_channel),
//! compared with the original by `tools/check_uvm_gpu_ops2_binary.py`.
//!
//! Every other entry point of the interface is listed in `ENTRY_POINTS` with the engine
//! state its original needs and is refused by `refuse`; see
//! `analysis/closed-driver-580/uvm.md`.
use super::status;
use nv_rs_abi::NvStatus;

/// A provider (or a branch of the original that this module does not reproduce) is not
/// available. The text names the missing producer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unavailable(pub &'static str);

/// Parameter block of an allocation.
pub enum AllocParams<'a> {
    /// NULL pointer, size 0.
    None,
    /// The block is the object handle word itself (how NV01_ROOT is allocated: the
    /// original passes the same pointer as handle and as parameters, size 4).
    Handle,
    Bytes(&'a mut [u8]),
}

/// `RS_SHARE_POLICY` the original installs on each client it creates for UVM: target 0,
/// access mask `RS_ACCESS_DUP_OBJECT`, type `RS_SHARE_TYPE_ALL`, action
/// `RS_SHARE_ACTION_FLAG_REVOKE` (12 bytes as passed to the Share slot).
pub const REVOKE_DUP_FROM_ALL: [u8; 12] = [0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 1, 0];

/// The slots of the original's `RM_API` table these paths call: Alloc (+0x00), Free
/// (+0x18), Control (+0x38) and Share (+0x60).
pub trait RmApi {
    fn alloc(
        &mut self,
        client: u32,
        parent: u32,
        object: &mut u32,
        class: u32,
        params: AllocParams<'_>,
    ) -> Result<NvStatus, Unavailable>;
    fn control(
        &mut self,
        client: u32,
        object: u32,
        command: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, Unavailable>;
    /// `NV0080_CTRL_CMD_GPU_GET_CLASSLIST` (0x800201). Its parameter block carries a kernel
    /// pointer, so it has a method of its own: `count` is `numClasses` in and out, and
    /// `classes` is the list buffer (absent in the sizing call).
    fn class_list(
        &mut self,
        client: u32,
        device: u32,
        count: &mut u32,
        classes: Option<&mut [u32]>,
    ) -> Result<NvStatus, Unavailable>;
    fn free(&mut self, client: u32, object: u32) -> Result<NvStatus, Unavailable>;
    fn share(
        &mut self,
        client: u32,
        object: u32,
        policy: &[u8; 12],
    ) -> Result<NvStatus, Unavailable>;
    /// Selects the table (`rmapiGetInterface`, `_nv054239rm`) the following requests go
    /// through. The session and device paths use `ExternalKernel` only, which is the
    /// state a provider starts in; the per-context paths switch to `GpuLockInternal`
    /// after taking the locks themselves.
    fn interface(&mut self, interface: Interface) -> Result<(), Unavailable> {
        match interface {
            Interface::ExternalKernel => Ok(()),
            Interface::GpuLockInternal => Err(Unavailable(
                "RM API provider without the GPU-lock-internal interface",
            )),
        }
    }
    /// DupObject (+0x50): `object` is the requested handle (0 = generate) and receives
    /// the new one.
    fn dup_object(
        &mut self,
        client: u32,
        parent: u32,
        object: &mut u32,
        source_client: u32,
        source_object: u32,
        flags: u32,
    ) -> Result<NvStatus, Unavailable> {
        let _ = (client, parent, object, source_client, source_object, flags);
        Err(Unavailable("RM API provider without DupObject"))
    }
    /// MapToCpu (+0x70) of `length` bytes at `offset` of `memory`.
    fn map_to_cpu(
        &mut self,
        client: u32,
        device: u32,
        memory: u32,
        offset: u64,
        length: u64,
        flags: u32,
    ) -> Result<Result<CpuMapping, NvStatus>, Unavailable> {
        let _ = (client, device, memory, offset, length, flags);
        Err(Unavailable("RM API provider without MapToCpu"))
    }
    /// UnmapFromCpu (+0x88).
    fn unmap_from_cpu(
        &mut self,
        client: u32,
        device: u32,
        memory: u32,
        mapping: CpuMapping,
        flags: u32,
    ) -> Result<NvStatus, Unavailable> {
        let _ = (client, device, memory, mapping, flags);
        Err(Unavailable("RM API provider without UnmapFromCpu"))
    }
}

/// The two RM API tables the original's UVM paths use: `RMAPI_EXTERNAL_KERNEL` (1), which
/// takes the RM locks per request, and `RMAPI_GPU_LOCK_INTERNAL` (4), used after the
/// entry point has taken the API lock, the client lock and the GPU locks itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    ExternalKernel = 1,
    GpuLockInternal = 4,
}

/// A kernel CPU mapping made by the RM API provider. The paths only store it and hand it
/// back; the adapter knows what it points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuMapping(pub u64);

/// nvGpuOpsCreateClient (`_nv046788rm`).
fn create_client(api: &mut impl RmApi) -> Result<Result<u32, NvStatus>, Unavailable> {
    let mut client = 0;
    let result = api.alloc(0, 0, &mut client, 0, AllocParams::Handle)?;
    if result != status::OK {
        return Ok(Err(result));
    }
    let result = api.share(client, client, &REVOKE_DUP_FROM_ALL)?;
    if result != status::OK {
        api.free(client, client)?;
        return Ok(Err(result));
    }
    Ok(Ok(client))
}

/// `struct gpuSession` of the original (0x28 bytes: handle, device tree, device lock, P2P
/// tree, P2P lock). The trees start empty; the two locks are the caller's concern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub handle: u32,
}

/// `rm_gpu_ops_create_session` -> `_nv046789rm`.
pub fn create_session(api: &mut impl RmApi) -> Result<Result<Session, NvStatus>, Unavailable> {
    Ok(create_client(api)?.map(|handle| Session { handle }))
}

/// `rm_gpu_ops_destroy_session` -> `_nv046793rm`. A NULL session is accepted.
pub fn destroy_session(
    api: &mut impl RmApi,
    session: Option<Session>,
) -> Result<NvStatus, Unavailable> {
    if let Some(session) = session {
        api.free(session.handle, session.handle)?;
    }
    Ok(status::OK)
}

/// Category `_nv028356rm` (findDeviceClasses) files a class under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassKind {
    Host,
    CopyEngine,
    Compute,
    FaultBuffer,
    AccessCounterBuffer,
    Sec2,
}

/// The class `_nv028356rm` skips before classifying (PHYSICAL_CHANNEL_GPFIFO).
pub const PHYSICAL_CHANNEL_GPFIFO: u32 = 0xc572;

/// Classification by `_nv028356rm`. The host predicate is the original's channel class
/// table (`_nv000100rm`, type 1); it was executed for every class id of the original's
/// class table and of the public predicates, which is the set a class list can contain.
pub fn class_kind(class: u32) -> Option<ClassKind> {
    Some(match class {
        0x906f | 0xa06f | 0xa16f | 0xb06f | 0xc06f | 0xc36f | 0xc46f | 0xc56f | 0xc86f | 0xc96f
        | 0xca6f => ClassKind::Host,
        0xb0b5 | 0xc0b5 | 0xc1b5 | 0xc3b5 | 0xc5b5 | 0xc6b5 | 0xc7b5 | 0xc8b5 | 0xc9b5 | 0xcab5 => {
            ClassKind::CopyEngine
        }
        0xb0c0 | 0xb1c0 | 0xc0c0 | 0xc1c0 | 0xc3c0 | 0xc4c0 | 0xc5c0 | 0xc6c0 | 0xc7c0 | 0xc9c0
        | 0xcbc0 | 0xcdc0 | 0xcec0 => ClassKind::Compute,
        0xb069 | 0xc369 => ClassKind::FaultBuffer,
        0xc365 => ClassKind::AccessCounterBuffer,
        0x95a1 | 0xcba2 => ClassKind::Sec2,
        _ => return None,
    })
}

/// Largest class of each category in a device's class list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceClasses {
    pub host: u32,
    pub copy_engine: u32,
    pub compute: u32,
    pub fault_buffer: u32,
    pub access_counter_buffer: u32,
    /// Not reset by the original: the caller's previous value takes part in the maximum.
    pub sec2: u32,
}

/// Capacity of the class list buffer. The original allocates `numClasses` words; its class
/// table has 279 entries.
pub const MAX_CLASSES: usize = 512;

/// findDeviceClasses (`_nv028356rm`). The five reset categories are written even when a
/// query fails.
pub fn find_device_classes(
    api: &mut impl RmApi,
    client: u32,
    device: u32,
    classes: &mut DeviceClasses,
    list: &mut [u32; MAX_CLASSES],
) -> Result<NvStatus, Unavailable> {
    *classes = DeviceClasses {
        sec2: classes.sec2,
        ..DeviceClasses::default()
    };
    let mut count = 0;
    let result = api.class_list(client, device, &mut count, None)?;
    if result != status::OK {
        return Ok(result);
    }
    // portMemAllocNonPaged(0) is NULL in the original.
    if count == 0 {
        return Ok(status::INSUFFICIENT_RESOURCES);
    }
    let capacity = count as usize;
    if capacity > MAX_CLASSES {
        return Err(Unavailable("class list longer than the fixed buffer"));
    }
    let result = api.class_list(client, device, &mut count, Some(&mut list[..capacity]))?;
    if result != status::OK {
        return Ok(result);
    }
    if count as usize > capacity {
        // The original would read past its allocation.
        return Err(Unavailable("class list grew between the two queries"));
    }
    for &class in &list[..count as usize] {
        if class == PHYSICAL_CHANNEL_GPFIFO {
            continue;
        }
        let slot = match class_kind(class) {
            Some(ClassKind::Host) => &mut classes.host,
            Some(ClassKind::CopyEngine) => &mut classes.copy_engine,
            Some(ClassKind::Compute) => &mut classes.compute,
            Some(ClassKind::FaultBuffer) => &mut classes.fault_buffer,
            Some(ClassKind::AccessCounterBuffer) => &mut classes.access_counter_buffer,
            Some(ClassKind::Sec2) => &mut classes.sec2,
            None => continue,
        };
        *slot = (*slot).max(class);
    }
    Ok(status::OK)
}

/// What `_nv046818rm` reads from the GPU object and its engine children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuView {
    /// osIsGpuAccessible (`nv_is_gpu_accessible` on the GPU's `nv_state_t`).
    pub accessible: bool,
    /// IS_MIG_IN_USE (`_nv041838rm`): KernelMIGManager present (GPU+0x1fc8), GPU+0x92d set
    /// and its instancing state enabled.
    pub mig_in_use: bool,
    /// KernelGraphicsManager (GPU+0x1fd0) legacy static information: `bInitialized`
    /// (+0x298).
    pub gr_initialized: bool,
    /// Its `pGrInfo` (+0x290): LITTER_NUM_TPC_PER_GPC (+0xbc) and LITTER_NUM_GPCS (+0xa4).
    pub gr_info: Option<GrInfo>,
    /// Its floorsweeping GPC mask (+0x110).
    pub gpc_mask: u32,
    /// kgraphicsGetStaticInfo of KernelGraphics[0] (`_nv041025rm`, GPU+0x2018): present
    /// when the block at +0x1c0 exists and its first byte is set; the value is
    /// SHADER_PIPE_SUB_COUNT (+0x4c of its `pGrInfo`).
    pub shader_pipe_sub_count: Option<u32>,
    /// KernelMemorySystem (GPU+0x1ec8): coherentCpuFbBase (+0x458), coherentCpuFbEnd
    /// (+0x460).
    pub memory_system: Option<(u64, u64)>,
    /// PDB_PROP_GPU_ATS_SUPPORTED (GPU+0x922).
    pub ats_supported: bool,
    /// memmgrLocalEgmBaseAddress (MemoryManager GPU+0x1ed0, +0x448).
    pub local_egm_base: u64,
    /// KernelNvlink (GPU+0x2320).
    pub nvlink: Option<NvlinkBases>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrInfo {
    pub tpc_per_gpc: u32,
    pub gpcs: u32,
}

/// KernelNvlink fields: unique fabric base (+0x1648), unique fabric EGM base (+0x1650),
/// direct-connect base (+0x1658).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvlinkBases {
    pub fabric: u64,
    pub fabric_egm: u64,
    pub direct_connect: u64,
}

pub trait GpuLookup {
    /// gpumgrGetGpuFromUuid (`_nv031406rm`) with the SHA-1 binary format flags (2).
    fn gpu_from_uuid(&mut self, uuid: &[u8; 16]) -> Result<Option<GpuView>, Unavailable>;
}

pub const GPU_INFO_SIZE: usize = 0xf0;
pub const NVLINK_STATUS_SIZE: usize = 0x3420;

/// `UvmGpuInfo` (nv_uvm_types.h, 0xf0 bytes). The original writes single fields of the
/// caller's block, so the block is kept as bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuInfo(pub [u8; GPU_INFO_SIZE]);

/// Field offsets of `UvmGpuInfo`.
pub mod info {
    pub const NAME: usize = 0x00;
    pub const NAME_LENGTH: usize = 0x40;
    pub const UUID: usize = 0x40;
    pub const GPU_ARCH: usize = 0x50;
    pub const GPU_IMPLEMENTATION: usize = 0x54;
    pub const HOST_CLASS: usize = 0x58;
    pub const CE_CLASS: usize = 0x5c;
    pub const COMPUTE_CLASS: usize = 0x60;
    pub const GPU_IN_TCC: usize = 0x64;
    pub const SUBDEVICE_COUNT: usize = 0x68;
    pub const VIRT_MODE: usize = 0x6c;
    pub const IS_SIMULATED: usize = 0x70;
    pub const GPC_COUNT: usize = 0x74;
    pub const MAX_GPC_COUNT: usize = 0x78;
    pub const TPC_COUNT: usize = 0x7c;
    pub const MAX_TPC_PER_GPC_COUNT: usize = 0x80;
    pub const ACCESS_CNTR_BUFFER_COUNT: usize = 0x84;
    pub const SMC_ENABLED: usize = 0x88;
    pub const SMC_SWIZZ_ID: usize = 0x8c;
    pub const SMC_USER_CLIENT_INFO: usize = 0x90;
    pub const CONF_COMPUTING_ENABLED: usize = 0x98;
    pub const KEY_ROTATION_ENABLED: usize = 0x99;
    pub const SYSMEM_LINK: usize = 0x9c;
    pub const SYSMEM_LINK_RATE_MBPS: usize = 0xa0;
    pub const SYSTEM_MEMORY_WINDOW_START: usize = 0xa8;
    pub const SYSTEM_MEMORY_WINDOW_SIZE: usize = 0xb0;
    pub const CONNECTED_TO_SWITCH: usize = 0xb8;
    pub const NVSWITCH_MEMORY_WINDOW_START: usize = 0xc0;
    pub const EGM_ENABLED: usize = 0xc8;
    pub const EGM_PEER_ID: usize = 0xc9;
    pub const EGM_BASE_ADDR: usize = 0xd0;
    pub const NVSWITCH_EGM_MEMORY_WINDOW_START: usize = 0xd8;
    pub const ATS_SUPPORT: usize = 0xe0;
    pub const NON_PASID_ATS_SUPPORT: usize = 0xe1;
    pub const CDMM_ENABLED: usize = 0xe2;
    pub const NVL_DIRECT_CONNECT: usize = 0xe3;
    pub const NVL_DIRECT_CONNECT_MEMORY_WINDOW_START: usize = 0xe8;
}

impl GpuInfo {
    fn put8(&mut self, offset: usize, value: u8) {
        self.0[offset] = value;
    }
    fn put32(&mut self, offset: usize, value: u32) {
        self.0[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn put64(&mut self, offset: usize, value: u64) {
        self.0[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    pub fn get32(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.0[offset..offset + 4].try_into().unwrap())
    }
}

/// Buffers the original takes from the heap during `_nv046818rm`. The caller owns them so
/// that nothing of this size lives on a kernel stack.
pub struct Scratch {
    pub classes: [u32; MAX_CLASSES],
    pub nvlink: [u8; NVLINK_STATUS_SIZE],
    pub wide: [u8; 0x404],
}

impl Scratch {
    pub const fn new() -> Self {
        Self {
            classes: [0; MAX_CLASSES],
            nvlink: [0; NVLINK_STATUS_SIZE],
            wide: [0; 0x404],
        }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// UVM link types (`UVM_LINK_TYPE_*`).
pub mod link {
    pub const NONE: u32 = 0;
    pub const PCIE: u32 = 1;
    pub const NVLINK_1: u32 = 2;
    pub const NVLINK_2: u32 = 3;
    pub const NVLINK_3: u32 = 4;
    pub const NVLINK_4: u32 = 5;
    pub const NVLINK_5: u32 = 6;
    pub const C2C: u32 = 7;
}

/// rmControlToUvmNvlinkVersion (`_nv054095rm`): the NVLINK status version code to a UVM
/// link type. An unknown code asserts in the original and yields all ones.
pub fn nvlink_version_to_link(version: u32) -> u32 {
    match version {
        0xff => link::NONE,
        1 => link::NVLINK_1,
        2 | 4 => link::NVLINK_2,
        5 | 6 => link::NVLINK_3,
        7 => link::NVLINK_4,
        8 => link::NVLINK_5,
        _ => u32::MAX,
    }
}

/// calculatePCIELinkRateMBps (`_nv018690rm`): lanes and the link capability speed code.
pub fn pcie_link_rate_mbps(lanes: u32, speed: u32) -> Result<u32, NvStatus> {
    Ok(match speed {
        1 => lanes.wrapping_mul(20000) / 0x50,
        2 => lanes.wrapping_mul(40000) / 0x50,
        3 => lanes.wrapping_mul(0xfa000) / 0x410,
        4 => lanes.wrapping_mul(0x1f4000) / 0x410,
        5 => lanes.wrapping_mul(0x3e8000) / 0x410,
        6 => lanes.wrapping_mul(0xec5400) >> 11,
        _ => return Err(status::INVALID_STATE),
    })
}

/// Remote device types of an NVLINK status entry.
const REMOTE_NPU: u64 = 1;
const REMOTE_GPU: u64 = 2;
const REMOTE_SWITCH: u64 = 3;
const VERSION_INVALID: u32 = 0xff;

/// One `linkInfo` entry of NV2080_CTRL_CMD_NVLINK_GET_NVLINK_STATUS (0xd0 bytes each,
/// from +0x20) restricted to the fields the scans read.
struct Link {
    version: u32,
    rate: u32,
    remote: u64,
}

/// The links the three scans consider: enabled (bit set in the 32-bit `enabledLinkMask` at
/// +0 or in the 64-bit word at +0x10, convertLinkMasksToBitVector `_nv021659rm`),
/// connected (+0x38) and not looped back (+0x39).
fn usable_links(status: &[u8; NVLINK_STATUS_SIZE]) -> impl Iterator<Item = Link> + '_ {
    let enabled =
        u64::from(word(status, 0)) | u64::from_le_bytes(status[0x10..0x18].try_into().unwrap());
    (0..64usize).filter_map(move |index| {
        let entry = &status[0x20 + 0xd0 * index..0x20 + 0xd0 * (index + 1)];
        if enabled >> index & 1 == 0 || entry[0x38] == 0 || entry[0x39] != 0 {
            return None;
        }
        Some(Link {
            version: u32::from(entry[0xf]),
            rate: word(entry, 0x24),
            remote: u64::from_le_bytes(entry[0x78..0x80].try_into().unwrap()),
        })
    })
}

/// getNvlinkConnectionToNpu (inlined) and getNvlinkConnectionToSwitch (`_nv029342rm`):
/// version of the first link to `remote` seen while the accumulated rate is still zero,
/// and the summed line rate.
fn nvlink_connection(status: &[u8; NVLINK_STATUS_SIZE], remote: u64) -> (u32, u32) {
    let (mut version, mut rate) = (VERSION_INVALID, 0u32);
    for link in usable_links(status).filter(|link| link.remote == remote) {
        // The capability byte (+0, bit 4, SYSMEM_ATOMICS) is only compared by an assertion.
        if rate == 0 {
            version = link.version;
            rate = link.rate;
        } else {
            rate = rate.wrapping_add(link.rate);
        }
    }
    (version, rate)
}

/// The scan of getNvlinkDirectConnectInfo: the common version of the links to GPUs, or
/// invalid when two of them differ.
fn nvlink_peer_version(status: &[u8; NVLINK_STATUS_SIZE]) -> u32 {
    let mut version = VERSION_INVALID;
    for link in usable_links(status).filter(|link| link.remote == REMOTE_GPU) {
        if version == VERSION_INVALID {
            version = link.version;
        } else if link.version != version {
            return VERSION_INVALID;
        }
    }
    version
}

/// allocNvlinkStatus (`_nv017016rm`): NOT_SUPPORTED counts as an all-zero status.
fn nvlink_status(
    api: &mut impl RmApi,
    client: u32,
    subdevice: u32,
    buffer: &mut [u8; NVLINK_STATUS_SIZE],
) -> Result<NvStatus, Unavailable> {
    buffer.fill(0);
    let result = api.control(client, subdevice, 0x2080_3002, buffer)?;
    if result == status::NOT_SUPPORTED {
        buffer.fill(0);
        return Ok(status::OK);
    }
    Ok(result)
}

/// One-entry query of NV2080_CTRL_CMD_BUS_GET_INFO_V2 (0x20801823, 0x1a4 bytes) or
/// NV2080_CTRL_CMD_GPU_GET_INFO_V2 (0x20800102, 0x234 bytes). The data word is read back
/// whatever the status.
fn info_entry(
    api: &mut impl RmApi,
    client: u32,
    subdevice: u32,
    command: u32,
    block: &mut [u8],
    index: u32,
) -> Result<(NvStatus, u32), Unavailable> {
    block.fill(0);
    block[0..4].copy_from_slice(&1u32.to_le_bytes());
    block[4..8].copy_from_slice(&index.to_le_bytes());
    let result = api.control(client, subdevice, command, block)?;
    Ok((result, word(block, 8)))
}

const DEVICE: u32 = 1;
const SUBDEVICE: u32 = 2;
const BUS_GET_INFO_V2: u32 = 0x2080_1823;
const GPU_GET_INFO_V2: u32 = 0x2080_0102;

/// `rm_gpu_ops_get_gpu_info` -> `_nv046818rm` (nvGpuOpsGetGpuInfo).
///
/// `client_info` (`UvmGpuClientInfo`: hClient, hSmcPartRef) is only read on a GPU with MIG
/// in use; that branch is refused.
pub fn get_gpu_info(
    api: &mut impl RmApi,
    gpus: &mut impl GpuLookup,
    uuid: &[u8; 16],
    client_info: (u32, u32),
    out: &mut GpuInfo,
    scratch: &mut Scratch,
) -> Result<NvStatus, Unavailable> {
    let _ = client_info;
    let Some(gpu) = gpus.gpu_from_uuid(uuid)? else {
        return Ok(status::GPU_UUID_NOT_FOUND);
    };
    if !gpu.accessible {
        return Ok(status::INSUFFICIENT_PERMISSIONS);
    }
    let client = match create_client(api)? {
        Ok(client) => client,
        Err(result) => return Ok(result),
    };
    // NV0000_CTRL_CMD_GPU_GET_UUID_INFO: binary format (2) at +0x100, device instance at
    // +0x108, subdevice instance at +0x10c.
    let mut uuid_info = [0u8; 0x110];
    uuid_info[..16].copy_from_slice(uuid);
    uuid_info[0x100] = 2;
    let mut result = api.control(client, client, 0x274, &mut uuid_info)?;
    if result == status::OK {
        let mut device = DEVICE;
        let mut device_params = [0u8; 0x38];
        device_params[..4].copy_from_slice(&uuid_info[0x108..0x10c]);
        result = api.alloc(
            client,
            client,
            &mut device,
            0x80,
            AllocParams::Bytes(&mut device_params),
        )?;
        if result == status::OK {
            let mut subdevice = SUBDEVICE;
            let mut subdevice_params = [0u8; 4];
            subdevice_params.copy_from_slice(&uuid_info[0x10c..0x110]);
            result = api.alloc(
                client,
                DEVICE,
                &mut subdevice,
                0x2080,
                AllocParams::Bytes(&mut subdevice_params),
            )?;
            if result == status::OK {
                result = match gpu_info_body(api, &gpu, uuid, client, out, scratch) {
                    Ok(result) => result,
                    Err(unavailable) => {
                        // Keep the RM state balanced before giving up.
                        api.free(client, SUBDEVICE)?;
                        api.free(client, DEVICE)?;
                        api.free(client, client)?;
                        return Err(unavailable);
                    }
                };
                api.free(client, SUBDEVICE)?;
            }
            api.free(client, DEVICE)?;
        }
    }
    api.free(client, client)?;
    Ok(result)
}

/// The part of `_nv046818rm` that runs with the temporary client, device (handle 1) and
/// subdevice (handle 2) allocated.
fn gpu_info_body(
    api: &mut impl RmApi,
    gpu: &GpuView,
    uuid: &[u8; 16],
    client: u32,
    out: &mut GpuInfo,
    scratch: &mut Scratch,
) -> Result<NvStatus, Unavailable> {
    out.0[info::UUID..info::UUID + 16].copy_from_slice(uuid);
    // NV2080_CTRL_CMD_MC_GET_ARCH_INFO: architecture and implementation.
    let mut arch = [0u8; 0x10];
    let result = api.control(client, SUBDEVICE, 0x2080_1701, &mut arch)?;
    if result != status::OK {
        return Ok(result);
    }
    out.0[info::GPU_ARCH..info::GPU_ARCH + 8].copy_from_slice(&arch[..8]);
    // NV2080_CTRL_CMD_GPU_GET_NAME_STRING, ASCII (flags 0); portStringCopy of 0x40 bytes.
    let mut name = [0u8; 0x84];
    let result = api.control(client, SUBDEVICE, 0x2080_0110, &mut name)?;
    if result != status::OK {
        return Ok(result);
    }
    let text = &name[4..4 + info::NAME_LENGTH];
    let length = text
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(info::NAME_LENGTH - 1);
    let length = length.min(info::NAME_LENGTH - 1);
    out.0[info::NAME..info::NAME + length].copy_from_slice(&text[..length]);
    out.put8(info::NAME + length, 0);
    // queryVirtMode.
    out.put32(info::VIRT_MODE, 0);
    let mut mode = [0u8; 8];
    let result = api.control(client, DEVICE, 0x80_0289, &mut mode)?;
    if result != status::OK {
        return Ok(result);
    }
    if word(&mode, 0) == 2 {
        // NV0080_CTRL_GPU_VIRTUALIZATION_MODE_VGX: ask the vGPU device (0xa080).
        let mut vgpu = 0;
        let result = api.alloc(client, DEVICE, &mut vgpu, 0xa080, AllocParams::None)?;
        if result != status::OK {
            return Ok(result);
        }
        let mut config = [0u8; 0x48];
        let result = api.control(client, vgpu, 0xa080_0301, &mut config)?;
        if result == status::OK {
            let capabilities = word(&config, 0x34);
            out.put32(
                info::VIRT_MODE,
                if capabilities & 0x800 == 0 {
                    1 // UVM_VIRT_MODE_LEGACY
                } else if capabilities & 0x8_0000 != 0 {
                    2 // UVM_VIRT_MODE_SRIOV_HEAVY
                } else {
                    3 // UVM_VIRT_MODE_SRIOV_STANDARD
                },
            );
        }
        api.free(client, vgpu)?;
        if result != status::OK {
            return Ok(result);
        }
    }
    out.put8(info::GPU_IN_TCC, 0);
    let mut classes = DeviceClasses::default();
    let result = find_device_classes(api, client, DEVICE, &mut classes, &mut scratch.classes)?;
    out.put32(info::HOST_CLASS, classes.host);
    out.put32(info::CE_CLASS, classes.copy_engine);
    out.put32(info::COMPUTE_CLASS, classes.compute);
    if result != status::OK {
        return Ok(result);
    }
    let mut subdevices = [0u8; 4];
    let result = api.control(client, DEVICE, 0x80_0280, &mut subdevices)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put32(info::SUBDEVICE_COUNT, word(&subdevices, 0));
    // getGpcTpcInfo: missing static information asserts and leaves zeros.
    out.put64(info::GPC_COUNT, 0);
    out.put64(info::TPC_COUNT, 0);
    if let (true, Some(gr)) = (gpu.gr_initialized, gpu.gr_info) {
        out.put32(info::MAX_TPC_PER_GPC_COUNT, gr.tpc_per_gpc);
        out.put32(info::MAX_GPC_COUNT, gr.gpcs);
        let gpcs = gpu.gpc_mask.count_ones();
        out.put32(info::GPC_COUNT, gpcs);
        if gpu.mig_in_use {
            out.put32(info::TPC_COUNT, gpcs.wrapping_mul(gr.tpc_per_gpc));
        } else if let Some(count) = gpu.shader_pipe_sub_count {
            out.put32(info::TPC_COUNT, count);
        }
    }
    // NV2080_CTRL_CMD_FB_GET_INFO_V2, index ACCESS_COUNTER_BUFFER_COUNT (0x39).
    let (result, count) = info_entry(api, client, SUBDEVICE, 0x2080_1303, &mut scratch.wide, 0x39)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put32(info::ACCESS_CNTR_BUFFER_COUNT, count);
    if gpu.mig_in_use {
        return Err(Unavailable(
            "MIG in use: the SMC partition branch of nvGpuOpsGetGpuInfo \
             (getSwizzIdFromUserSmcPartHandle, NVC637_CTRL_CMD_GET_UUID) is not implemented",
        ));
    }
    let mut simulation = [0u8; 4];
    let result = api.control(client, SUBDEVICE, 0x2080_0119, &mut simulation)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put8(info::IS_SIMULATED, u8::from(word(&simulation, 0) != 0));
    // nvGpuOpsQueryGpuConfidentialComputeCaps.
    out.put8(info::CONF_COMPUTING_ENABLED, 0);
    out.put8(info::KEY_ROTATION_ENABLED, 0);
    let mut conf_compute = 0;
    let mut owner = client.to_le_bytes();
    let result = api.alloc(
        client,
        client,
        &mut conf_compute,
        0xcb33,
        AllocParams::Bytes(&mut owner),
    )?;
    if result != status::OK {
        return Ok(result);
    }
    let mut capabilities = [0u8; 6];
    let mut result = api.control(client, conf_compute, 0xcb33_0101, &mut capabilities)?;
    if result == status::OK {
        out.put8(info::CONF_COMPUTING_ENABLED, 0);
        let (feature, multi_gpu_mode) = (capabilities[3], capabilities[5]);
        if feature == 1 {
            // NV_CONF_COMPUTE_SYSTEM_FEATURE_APM_ENABLED.
            result = status::NOT_SUPPORTED;
        } else if feature == 2 || multi_gpu_mode == 1 {
            out.put8(info::CONF_COMPUTING_ENABLED, 1);
            let mut rotation = [0u8; 8];
            rotation[..4].copy_from_slice(&SUBDEVICE.to_le_bytes());
            result = api.control(client, conf_compute, 0xcb33_010c, &mut rotation)?;
            // KERN_ENABLED (1) or BOTH_ENABLED (3).
            if result == status::OK && word(&rotation, 4) & !2 == 1 {
                out.put8(info::KEY_ROTATION_ENABLED, 1);
            }
        }
    }
    api.free(client, conf_compute)?;
    if result != status::OK {
        return Ok(result);
    }
    // getSysmemLinkInfo: NV2080_CTRL_BUS_INFO_INDEX_SYSMEM_CONNECTION_TYPE (0x33).
    out.put32(info::SYSMEM_LINK, link::NONE);
    let bus = &mut scratch.wide[..0x1a4];
    let (result, connection) = info_entry(api, client, SUBDEVICE, BUS_GET_INFO_V2, bus, 0x33)?;
    if result != status::OK {
        return Ok(result);
    }
    match connection {
        1 => {
            let result = nvlink_status(api, client, SUBDEVICE, &mut scratch.nvlink)?;
            if result != status::OK {
                return Ok(result);
            }
            let (version, rate) = nvlink_connection(&scratch.nvlink, REMOTE_NPU);
            out.put32(info::SYSMEM_LINK_RATE_MBPS, rate);
            out.put32(info::SYSMEM_LINK, nvlink_version_to_link(version));
        }
        2 => {
            // getC2CConnectionToCpu: NV2080_CTRL_CMD_BUS_GET_C2C_INFO.
            out.put32(info::SYSMEM_LINK_RATE_MBPS, 0);
            let mut c2c = [0u8; 0x1c];
            let result = api.control(client, SUBDEVICE, 0x2080_182b, &mut c2c)?;
            if result != status::OK {
                return Ok(result);
            }
            if c2c[0] != 1 || word(&c2c, 0x18) != 1 {
                return Ok(status::INVALID_STATE);
            }
            out.put32(
                info::SYSMEM_LINK_RATE_MBPS,
                word(&c2c, 4).wrapping_mul(word(&c2c, 0x10)),
            );
            out.put32(info::SYSMEM_LINK, link::C2C);
        }
        0 => {
            // getPCIELinkRateMBps: NV2080_CTRL_BUS_INFO_INDEX_PCIE_GPU_LINK_CAPS (3).
            out.put32(info::SYSMEM_LINK, link::PCIE);
            let (result, capabilities) =
                info_entry(api, client, SUBDEVICE, BUS_GET_INFO_V2, bus, 3)?;
            if result != status::OK {
                return Ok(result);
            }
            match pcie_link_rate_mbps(capabilities >> 4 & 0x3f, capabilities & 0xf) {
                Ok(rate) => out.put32(info::SYSMEM_LINK_RATE_MBPS, rate),
                Err(result) => {
                    out.put32(info::SYSMEM_LINK_RATE_MBPS, 0);
                    return Ok(result);
                }
            }
        }
        // An unknown connection type is only reported.
        _ => {}
    }
    // getSystemMemoryWindow.
    let Some((base, end)) = gpu.memory_system else {
        return Ok(status::OBJECT_NOT_FOUND);
    };
    let (start, size) = if gpu.ats_supported {
        (base, end.wrapping_sub(base))
    } else {
        (0, 0)
    };
    out.put64(info::SYSTEM_MEMORY_WINDOW_START, start);
    out.put64(info::SYSTEM_MEMORY_WINDOW_SIZE, size);
    // getNvswitchInfo.
    out.put8(info::CONNECTED_TO_SWITCH, 0);
    let result = nvlink_status(api, client, SUBDEVICE, &mut scratch.nvlink)?;
    if result != status::OK {
        return Ok(result);
    }
    let (version, _) = nvlink_connection(&scratch.nvlink, REMOTE_SWITCH);
    if nvlink_version_to_link(version) != link::NONE {
        out.put8(info::CONNECTED_TO_SWITCH, 1);
        let (fabric, egm) = gpu
            .nvlink
            .map_or((u64::MAX, u64::MAX), |n| (n.fabric, n.fabric_egm));
        out.put64(info::NVSWITCH_MEMORY_WINDOW_START, fabric);
        out.put64(info::NVSWITCH_EGM_MEMORY_WINDOW_START, egm);
    }
    // getNvlinkDirectConnectInfo.
    out.put8(info::NVL_DIRECT_CONNECT, 0);
    out.put64(info::NVL_DIRECT_CONNECT_MEMORY_WINDOW_START, u64::MAX);
    let result = nvlink_status(api, client, SUBDEVICE, &mut scratch.nvlink)?;
    if result != status::OK {
        return Ok(result);
    }
    if nvlink_version_to_link(nvlink_peer_version(&scratch.nvlink)) != link::NONE {
        let base = gpu.nvlink.map_or(u64::MAX, |nvlink| nvlink.direct_connect);
        out.put64(info::NVL_DIRECT_CONNECT_MEMORY_WINDOW_START, base);
        if base != u64::MAX {
            out.put8(info::NVL_DIRECT_CONNECT, 1);
        }
    }
    // getEgmInfo, getAtsInfo, getNonPasidAtsInfo, getCdmmInfo.
    let block = &mut scratch.wide[..0x234];
    let (result, egm) = info_entry(api, client, SUBDEVICE, GPU_GET_INFO_V2, block, 0x3a)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put8(info::EGM_ENABLED, egm as u8 & 1);
    out.put8(info::EGM_PEER_ID, (egm >> 1) as u8);
    out.put64(info::EGM_BASE_ADDR, gpu.local_egm_base);
    let (result, ats) = info_entry(api, client, SUBDEVICE, GPU_GET_INFO_V2, block, 0x30)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put8(info::ATS_SUPPORT, u8::from(ats == 1));
    let (result, non_pasid) = info_entry(api, client, SUBDEVICE, GPU_GET_INFO_V2, block, 0x42)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put8(info::NON_PASID_ATS_SUPPORT, u8::from(non_pasid == 1));
    let (result, coherent) = info_entry(api, client, SUBDEVICE, GPU_GET_INFO_V2, block, 0x44)?;
    if result != status::OK {
        return Ok(result);
    }
    out.put8(info::CDMM_ENABLED, u8::from(coherent == 2));
    Ok(status::OK)
}

/// Engine state an entry point's original needs before it can be reproduced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Implemented in this module.
    Implemented,
    /// RM object model and static GPU information only.
    ObjectModel,
    /// MemoryManager, heap and PMA.
    Memory,
    /// KernelGmmu: page-table formats, external page directory, TLB invalidation.
    Gmmu,
    /// KernelFifo channels, channel groups and a copy engine.
    Channels,
    /// MMU fault buffers and interrupt ownership.
    Faults,
    /// KernelGraphics context buffers.
    GraphicsContext,
    /// Confidential computing, SR-IOV heavy or access counters: not reached on a V100.
    NotOnVolta,
}

/// The 73 exported entry points: name after `rm_gpu_ops_`, the first call target of the
/// thunk in the original object, and what the inner function needs.
pub const ENTRY_POINTS: [(&str, &str, Needs); 73] = [
    ("address_space_create", "_nv046771rm", Needs::Implemented),
    ("address_space_destroy", "_nv046772rm", Needs::Implemented),
    (
        "bind_channel_resources",
        "_nv046776rm",
        Needs::GraphicsContext,
    ),
    ("ccsl_context_clear", "_nv046778rm", Needs::NotOnVolta),
    ("ccsl_context_init", "_nv046779rm", Needs::NotOnVolta),
    ("ccsl_decrypt", "_nv046780rm", Needs::NotOnVolta),
    ("ccsl_encrypt", "_nv046781rm", Needs::NotOnVolta),
    ("ccsl_encrypt_with_iv", "_nv046782rm", Needs::NotOnVolta),
    ("ccsl_increment_iv", "_nv046826rm", Needs::NotOnVolta),
    ("ccsl_log_encryption", "_nv046829rm", Needs::NotOnVolta),
    ("ccsl_query_message_pool", "_nv046852rm", Needs::NotOnVolta),
    ("ccsl_rotate_iv", "_nv046783rm", Needs::NotOnVolta),
    ("ccsl_rotate_key", "_nv046784rm", Needs::NotOnVolta),
    ("ccsl_sign", "_nv046785rm", Needs::NotOnVolta),
    ("channel_allocate", "_nv046786rm", Needs::Channels),
    ("channel_destroy", "_nv046787rm", Needs::Channels),
    ("create_session", "_nv046789rm", Needs::Implemented),
    ("destroy_access_cntr_info", "_nv046790rm", Needs::NotOnVolta),
    ("destroy_fault_info", "_nv046791rm", Needs::Faults),
    ("destroy_session", "_nv046793rm", Needs::Implemented),
    ("device_create", "_nv046795rm", Needs::Implemented),
    ("device_destroy", "_nv046796rm", Needs::Implemented),
    ("disable_access_cntr", "_nv046797rm", Needs::NotOnVolta),
    ("dup_address_space", "_nv046800rm", Needs::Implemented),
    ("dup_allocation", "_nv046801rm", Needs::Gmmu),
    ("dup_memory", "_nv046802rm", Needs::Implemented),
    ("enable_access_cntr", "_nv046803rm", Needs::NotOnVolta),
    (
        "flush_replayable_fault_buffer",
        "_nv046807rm",
        Needs::NotOnVolta,
    ),
    ("free_duped_handle", "_nv046808rm", Needs::Implemented),
    (
        "get_channel_resource_ptes",
        "_nv046811rm",
        Needs::Implemented,
    ),
    ("get_ecc_info", "_nv046812rm", Needs::ObjectModel),
    (
        "get_external_alloc_phys_addrs",
        "_nv046814rm",
        Needs::Memory,
    ),
    ("get_external_alloc_ptes", "_nv046815rm", Needs::Implemented),
    ("get_fb_info", "_nv046817rm", Needs::Memory),
    ("get_gpu_info", "_nv046818rm", Needs::Implemented),
    ("get_non_replayable_faults", "_nv046820rm", Needs::Faults),
    ("get_nvlink_info", "_nv046821rm", Needs::ObjectModel),
    ("get_p2p_caps", "_nv046822rm", Needs::ObjectModel),
    ("get_pma_object", "_nv046823rm", Needs::Memory),
    (
        "has_pending_non_replayable_faults",
        "_nv046825rm",
        Needs::Faults,
    ),
    ("init_access_cntr_info", "_nv046827rm", Needs::NotOnVolta),
    ("init_fault_info", "_nv046828rm", Needs::Faults),
    ("memory_alloc_fb", "_nv046833rm", Needs::Memory),
    ("memory_alloc_sys", "_nv046834rm", Needs::Gmmu),
    ("memory_cpu_map", "_nv046836rm", Needs::Memory),
    ("memory_cpu_ummap", "_nv046837rm", Needs::Memory),
    ("memory_free", "_nv046838rm", Needs::Memory),
    ("own_page_fault_intr", "_nv046839rm", Needs::Faults),
    ("p2p_object_create", "_nv046840rm", Needs::ObjectModel),
    ("p2p_object_destroy", "_nv046841rm", Needs::ObjectModel),
    ("paging_channel_allocate", "_nv046842rm", Needs::NotOnVolta),
    ("paging_channel_destroy", "_nv046843rm", Needs::NotOnVolta),
    (
        "paging_channel_push_stream",
        "_nv046844rm",
        Needs::NotOnVolta,
    ),
    ("paging_channels_map", "_nv046845rm", Needs::NotOnVolta),
    ("paging_channels_unmap", "_nv046846rm", Needs::NotOnVolta),
    ("pma_alloc_pages", "_nv046847rm", Needs::Memory),
    ("pma_free_pages", "_nv046848rm", Needs::Memory),
    ("pma_pin_pages", "_nv046849rm", Needs::Memory),
    ("pma_register_callbacks", "_nv051475rm", Needs::Memory),
    ("pma_unregister_callbacks", "_nv051496rm", Needs::Memory),
    ("query_caps", "_nv046850rm", Needs::ObjectModel),
    ("query_ces_caps", "_nv046851rm", Needs::Channels),
    ("release_channel", "_nv046853rm", Needs::Implemented),
    ("report_fatal_error", "_nv046854rm", Needs::ObjectModel),
    ("report_non_replayable_fault", "_nv046855rm", Needs::Faults),
    ("retain_channel", "_nv046857rm", Needs::Channels),
    ("service_device_interrupts_rm", "_nv046860rm", Needs::Faults),
    ("set_page_directory", "_nv046861rm", Needs::Implemented),
    ("stop_channel", "_nv046863rm", Needs::Channels),
    ("toggle_prefetch_faults", "_nv046864rm", Needs::NotOnVolta),
    ("tsg_allocate", "_nv046865rm", Needs::Channels),
    ("tsg_destroy", "_nv046866rm", Needs::Channels),
    ("unset_page_directory", "_nv046867rm", Needs::Implemented),
];

/// The refusal for an entry point that is not implemented: which engine state its
/// original needs. `None` for the implemented ones and for unknown names.
pub fn refuse(entry_point: &str) -> Option<Unavailable> {
    let (_, _, needs) = ENTRY_POINTS
        .iter()
        .find(|(name, _, _)| *name == entry_point)?;
    Some(Unavailable(match needs {
        Needs::Implemented => return None,
        Needs::ObjectModel => {
            "rm_gpu_ops entry point not implemented: needs the device object the UVM \
             session creates (rm_gpu_ops_device_create)"
        }
        Needs::Memory => {
            "rm_gpu_ops entry point not implemented: needs MemoryManager, heap and PMA state"
        }
        Needs::Gmmu => {
            "rm_gpu_ops entry point not implemented: needs KernelGmmu VA spaces (page-table \
             format, external page directory, TLB invalidation)"
        }
        Needs::Channels => {
            "rm_gpu_ops entry point not implemented: needs KernelFifo channels, channel \
             groups and a copy engine"
        }
        Needs::Faults => {
            "rm_gpu_ops entry point not implemented: needs MMU fault buffers and interrupt \
             ownership"
        }
        Needs::GraphicsContext => {
            "rm_gpu_ops entry point not implemented: needs KernelGraphics context buffers \
             and the context promotion control"
        }
        Needs::NotOnVolta => {
            "rm_gpu_ops entry point not implemented: confidential computing, SR-IOV or \
             access-counter path that stock UVM does not take on a V100"
        }
    }))
}
