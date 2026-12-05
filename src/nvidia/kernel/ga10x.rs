//! GA10x GPUs run by GSP-RM: the per-GPU state, its lifetime, and the RM RPCs the kernel side sends.
//!
//! A GA10x GPU is booted at its first runtime open (`gsp_bringup::boot_gsp_rm`) and stays up until the GPU is
//! removed (`nv_rs_rmapi_gpu_remove`); later opens find it running. The state is published in a slot table that
//! escapes read without a lock: a slot is reserved (`BOOTING`) before the boot, its fields are written, and only
//! then is it marked `ACTIVE` with release ordering; readers load the state with acquire ordering and see a slot
//! only once it is complete. Teardown marks the slot `ENDING` first. Everything else (RPCs, the kernel-side
//! memory, the object tables) runs under the RM API node's lock, or in the boot before the slot is published.
use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::ga10x_events::Events;
use crate::ga10x_gsp::{
    self, Ga10xGsp, Heap, PciInfo, EBUSY, EINVAL, EIO, ENODEV, ENOMEM, EREMOTEIO,
};
use crate::ga10x_mem::Ga10xMem;
use crate::ga10x_objects::{GoldenTemps, Objects, SysPool};
use nv_rs_core::gpu::ga10x_gsp::{self as fw, function};
use nv_rs_core::gpu::gsp_rpc::{
    FREE_PAYLOAD_BYTES, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
};

unsafe extern "C" {
    fn nv_rs_ga10x_gsp_enabled() -> bool;
    fn nv_rs_pci_gpu_id(pci: *mut c_void) -> u32;
    fn nv_rs_pci_dsn(pci: *mut c_void) -> u64;
    fn nv_rs_ga10x_pci_info(pci: *mut c_void, info: *mut PciInfo) -> i32;
    fn nv_rs_runtime_park(pci: *mut c_void);
    fn nv_rs_rm_api_lock();
    fn nv_rs_rm_api_unlock();
    fn nv_rs_rmapi_node_lock();
    fn nv_rs_rmapi_node_unlock();
}

const MAX_GPUS: usize = 8;
const DUP_OBJECT_PAYLOAD_BYTES: usize = 28;
const FREE: u32 = 0;
const BOOTING: u32 = 1;
const ACTIVE: u32 = 2;
const ENDING: u32 = 3;
/// GSP-RM could not be confirmed stopped on teardown (its DMA buffers were retained).
/// The slot stays reserved for `gpu_id` so no second GSP-RM instance can boot on top of it.
const QUARANTINED: u32 = 4;

struct Slot {
    state: AtomicU32,
    gpu_id: AtomicU32,
    gpu: AtomicPtr<Ga10xGpu>,
    pci_token: AtomicUsize,
    dsn: AtomicU64,
    dma_leaked: AtomicBool,
    pending_hbm_baseline: AtomicU32,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY: Slot = Slot {
    state: AtomicU32::new(FREE),
    gpu_id: AtomicU32::new(0),
    gpu: AtomicPtr::new(ptr::null_mut()),
    pci_token: AtomicUsize::new(0),
    dsn: AtomicU64::new(0),
    dma_leaked: AtomicBool::new(false),
    pending_hbm_baseline: AtomicU32::new(0),
};
static SLOTS: [Slot; MAX_GPUS] = [EMPTY; MAX_GPUS];

/// GR context buffers of a GA102 by `NV0080_CTRL_FIFO_GET_ENGINE_CONTEXT_PROPERTIES_ENGINE_ID` (GRAPHICS 0,
/// GRAPHICS_PM 9, PATCH 0x10, BUNDLE_CB 0x11, PAGEPOOL_GLOBAL 0x12, ATTRIBUTE_CB 0x13, RTV_CB_GLOBAL 0x14,
/// FECS_EVENT 0x17, PRIV_ACCESS_MAP 0x18), from GSP-RM.
pub(crate) const GR_ENGINE_IDS: usize = 0x1a;

/// One bound Display Context DMA hash-table entry in `disp_instmem_pa`.
#[derive(Clone, Copy, Default)]
pub(crate) struct DispInstBind {
    pub used: bool,
    pub client: u32,
    pub ctxdma: u32,
    pub chn_num: u32,
    pub hash_slot: u16,
    pub inst_32b_idx: u16,
}

/// One GA10x GPU. Valid all-zero.
pub(crate) struct Ga10xGpu {
    pub gpu_id: u32,
    pub pci: *mut c_void,
    gsp: *mut Ga10xGsp,
    pub mem: Ga10xMem,
    pub sys: SysPool,
    pub objs: Objects,
    pub ev: Events,
    /// One RPC's parameters and reply (`fw::MAX_RPC_PAYLOAD` + header room).
    scratch: *mut u8,
    pub gr_size: [u32; GR_ENGINE_IDS],
    pub gr_align: [u32; GR_ENGINE_IDS],
    /// `NV2080_CTRL_GR_INFO_INDEX_MAX_SUBCTX_COUNT` (`0x20800a2a` engine 0 offset `0x164`).
    pub gr_max_subctx: u32,
    /// `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_PER_SUBCTX_HEADER_SUPPORT` (`0x20800a48` engine 0).
    pub gr_per_subctx_header: bool,
    /// The GPU's global GR buffers by PROMOTE_CTX id: BUNDLE_CB 3, PAGEPOOL 4, ATTRIBUTE_CB 5, RTV_CB 6 (video
    /// memory), FECS_EVENT 9 (system memory), PRIV_ACCESS_MAP 10, UNRESTRICTED_PRIV_ACCESS_MAP 11 (video memory).
    pub gr_global_pa: [u64; 12],
    pub gr_global_size: [u64; 12],
    pub gr_global_init: bool,
    pub golden_done: bool,
    /// A golden attempt whose client free failed: its temporaries, kept until a later free of that client succeeds.
    pub golden_held: GoldenTemps,
    /// Runlist of each RM engine type (`NV2080_ENGINE_TYPE`: GR0 1, COPY0.. 9..), from GSP-RM's device info.
    pub runlist: [u8; 0x40],
    pub runlist_valid: [bool; 0x40],
    /// Display instance memory (64 KiB VRAM, registered via `0x2080_0a49`).
    pub disp_instmem_pa: u64,
    /// Bound display context DMAs in `disp_instmem_pa` (hash table `[0..0x2000)`, descriptors `[0x2000..0x10000)`).
    pub disp_binds: [DispInstBind; 1024],
    pub disp_binds_hi: u16,
    pub disp_next_inst_idx: u16,
    pub disp_inst_used: [u64; 32],
    pub disp_hash_used: [u64; 16],
    /// Cached static hwmon discovery metadata (valid all-zero; probed lazily with backoff).
    hwmon_disc: nv_rs_core::gpu::hwmon_telemetry::HwmonDiscovery,
    hwmon_therm_ch: u8,
    hwmon_pwr_mask: u32,
    hwmon_pwr_policy_hint: u8,
    hwmon_pwr_policy_idx: u8,
    hwmon_temp_max_mc: i32,
    hwmon_temp_crit_mc: i32,
    /// Power monitor channel mask (`0x2080_a612` `+0x008`) and TGP policy index (`0x2080_a618` `+0x028`).
    pub pwr_channel_mask: u32,
    pub pwr_tgp_policy_idx: u8,
    pub pwr_tgp_valid: bool,
    /// Boot-discovered thermal limits (`0x2080_8546`: slowdown `0x0d`, shutdown `0x16`).
    pub hwmon_temp_max_c: u32,
    pub hwmon_temp_crit_c: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubdevCtrlErr {
    Transport,
    RmTransient,
    RmPermanent,
}

const SCRATCH_BYTES: usize = fw::MAX_ELEMENT_BYTES;

impl Ga10xGpu {
    /// Drains unsolicited async events from GSP-RM's message queue into `posted_events`.
    pub(crate) fn drain_gsp_msgq(&mut self) -> usize {
        if self.gsp.is_null() {
            0
        } else {
            unsafe { (&mut *self.gsp).drain_events() }
        }
    }

    /// Pops the next decoded `EVENT_POST_EVENT` (`0x1003`) record from GSP-RM.
    pub(crate) fn take_gsp_posted_event(&mut self) -> Option<ga10x_gsp::PostedEvent> {
        if self.gsp.is_null() {
            None
        } else {
            unsafe { (&mut *self.gsp).take_posted_event() }
        }
    }

    /// True if any decoded GSP `EVENT_POST_EVENT` records are queued for delivery.
    pub(crate) fn has_posted_events(&self) -> bool {
        !self.gsp.is_null() && unsafe { (*self.gsp).has_posted_events() }
    }

    /// True if GSP-RM's message queue currently has unread pages.
    pub(crate) fn has_pending_gsp_msgq(&self) -> bool {
        !self.gsp.is_null() && unsafe { (*self.gsp).has_pending_msgq() }
    }

    pub fn boot_id(&self) -> nv_rs_core::gpu::chip_arch::BootId {
        if self.gsp.is_null() {
            return nv_rs_core::gpu::chip_arch::BootId::from_pmc_boot(0, 0);
        }
        unsafe { (*self.gsp).boot_id }
    }

    /// True if `NV_FUSE_STATUS_OPT_DISPLAY` reported display fused off during GSP boot.
    pub fn display_fused_off(&self) -> bool {
        !self.gsp.is_null() && unsafe { (*self.gsp).display_fused_off }
    }

    /// Exact per-GPU `(main, pm, patch)` GR context buffer sizes matching 580.178.04
    /// `kgraphicsGetMainCtxBufferSize_IMPL` + `kgrctxAlloc{MainCtx,Pm,Patch}Buffer_IMPL`:
    /// `0x20800a32` (`gr_size[0]`, `gr_size[9]`, `gr_size[0x10]`), plus the per-subcontext header
    /// pages (`align_up(main, 4K) + max_subctx * 4K`) when `0x20800a48` reports
    /// `bPerSubctxHeaderSupported` and `0x20800a2a` (`+0x164`) reports `max_subctx`.
    /// Falls back to architecture defaults only when a queried slot is 0.
    pub fn ctx_sizes(&self) -> [u64; 3] {
        let fallback = self
            .boot_id()
            .arch_family()
            .map(crate::ga10x_objects::ctx_sizes_for_family)
            .unwrap_or([0x19_6000, 0x1_1b00, 0x5000]);
        let main = if self.gr_size[0] != 0 {
            fw::main_ctx_buffer_size(
                self.gr_size[0],
                self.gr_max_subctx,
                self.gr_per_subctx_header,
            )
        } else {
            fallback[0]
        };
        let pick = |queried: u32, fb: u64| {
            if queried != 0 {
                u64::from(queried)
            } else {
                fb
            }
        };
        [
            main,
            pick(self.gr_size[9], fallback[1]),
            pick(self.gr_size[0x10], fallback[2]),
        ]
    }

    /// Returns `(gpfifo_channel_class, gr_3d_class)` for golden context capture across all GSP-RM
    /// generations (Turing through Blackwell/Rubin).
    pub fn golden_classes(&self) -> (u32, u32) {
        use nv_rs_core::gpu::chip_arch::ArchFamily;
        let Some(profile) = self.boot_id().profile() else {
            return (0xc56f, 0xc797);
        };
        match profile.family {
            ArchFamily::Turing => (0xc46f, 0xc597),
            ArchFamily::Ampere if profile.boot42_impl == 0x0 => (0xc56f, 0xc697),
            ArchFamily::Ampere => (0xc56f, 0xc797),
            ArchFamily::Ada => (0xc56f, 0xc997),
            ArchFamily::Hopper => (0xc86f, 0xcb97),
            ArchFamily::Blackwell1 => (0xc96f, 0xcd97),
            ArchFamily::Blackwell2 | ArchFamily::Rubin => (0xca6f, 0xce97),
            _ => (0xc56f, 0xc797),
        }
    }

    fn scratch(&mut self, len: usize) -> Result<&mut [u8], i32> {
        if len > SCRATCH_BYTES {
            return Err(EINVAL);
        }
        let s = unsafe { core::slice::from_raw_parts_mut(self.scratch, SCRATCH_BYTES) };
        fw::zero(&mut s[..len]);
        Ok(&mut s[..len])
    }

    /// The RPC with the payload in `scratch[..tx_len]`; the reply replaces it. `(rpc_result, reply bytes)`.
    fn rpc_scratch(&mut self, function: u32, tx_len: usize) -> Result<(u32, usize), i32> {
        self.rpc_scratch_staged(function, tx_len)
            .map_err(|(e, _)| e)
    }

    /// Staged variant of [`Self::rpc_scratch`] returning `Err((errno, published))`.
    fn rpc_scratch_staged(
        &mut self,
        function: u32,
        tx_len: usize,
    ) -> Result<(u32, usize), (i32, bool)> {
        let s = unsafe { core::slice::from_raw_parts_mut(self.scratch, SCRATCH_BYTES) };
        let gsp = unsafe { &mut *self.gsp };
        gsp.rpc_inplace_staged(function, s, tx_len)
    }

    /// `GSP_RM_ALLOC` (`rpc_gsp_rm_alloc_v03_00`): the RM status, with the parameters GSP-RM wrote back.
    #[inline(never)]
    pub fn rm_alloc(
        &mut self,
        client: u32,
        parent: u32,
        object: u32,
        class: u32,
        params: &mut [u8],
    ) -> Result<u32, i32> {
        let h = RM_ALLOC_HEADER_BYTES;
        let len = params.len();
        let b = self.scratch(h + len)?;
        let w = |b: &mut [u8], o, v| fw::wr32(b, o, v).map_err(|_| EINVAL);
        w(b, 0, client)?;
        w(b, 4, parent)?;
        w(b, 8, object)?;
        w(b, 12, class)?;
        w(b, 20, len as u32)?;
        fw::copy(&mut b[h..], params);
        let (res, n) = self.rpc_scratch(function::GSP_RM_ALLOC, h + len)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        let st = if res != 0 {
            res
        } else {
            fw::rd32(b, 16).unwrap_or(0x40)
        };
        if len > 0 && n >= h + len {
            fw::copy(params, &b[h..h + len]);
        }
        Ok(st)
    }

    /// `GSP_RM_CONTROL` (`rpc_gsp_rm_control_v03_00`): staged variant returning `Err((errno, published))`.
    #[inline(never)]
    pub fn rm_control_with_copyback_staged(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<(u32, bool), (i32, bool)> {
        let h = RM_CONTROL_HEADER_BYTES;
        let len = params.len();
        let b = self.scratch(h + len).map_err(|e| (e, false))?;
        let w = |b: &mut [u8], o, v| fw::wr32(b, o, v).map_err(|_| (EINVAL, false));
        w(b, 0, client)?;
        w(b, 4, object)?;
        w(b, 8, cmd)?;
        w(b, 16, len as u32)?;
        fw::copy(&mut b[h..], params);
        let (res, n) = self.rpc_scratch_staged(function::GSP_RM_CONTROL, h + len)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        let st = if res != 0 {
            res
        } else if n >= h {
            fw::rd32(b, 12).unwrap_or(0x40)
        } else {
            0x40
        };
        let copied_back = st == 0 && len > 0 && n >= h + len;
        if copied_back {
            fw::copy(params, &b[h..h + len]);
        }
        Ok((st, copied_back))
    }

    /// `GSP_RM_CONTROL` (`rpc_gsp_rm_control_v03_00`): returns `(rm_status, copied_back)` where
    /// `copied_back` is `true` only when `rm_status == 0`, `params` is non-empty, and the GSP reply
    /// carried at least `h + params.len()` bytes (so `params` contains firmware output rather than
    /// the unchanged request buffer).
    #[inline(never)]
    pub fn rm_control_with_copyback(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<(u32, bool), i32> {
        self.rm_control_with_copyback_staged(client, object, cmd, params)
            .map_err(|(e, _)| e)
    }

    /// `GSP_RM_CONTROL` (`rpc_gsp_rm_control_v03_00`): staged variant returning `Err((errno, published))`.
    #[inline(never)]
    pub fn rm_control_staged(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<u32, (i32, bool)> {
        self.rm_control_with_copyback_staged(client, object, cmd, params)
            .map(|(st, _)| st)
    }

    /// `GSP_RM_CONTROL` (`rpc_gsp_rm_control_v03_00`): the RM status; the parameters come back only on success (on
    /// an error the caller keeps its own answer).
    #[inline(never)]
    pub fn rm_control(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<u32, i32> {
        self.rm_control_with_copyback(client, object, cmd, params)
            .map(|(st, _)| st)
    }

    /// `GSP_RM_CONTROL` executed directly inside `self.scratch` (zero stack array, zero extra
    /// heap allocation). Calls `fill` with the zeroed `len`-byte parameter window, sends the
    /// RPC, and returns `(rm_status, Some(&[u8]))` when `rm_status == 0` and GSP-RM copied at
    /// least `len` reply bytes back.
    #[inline(never)]
    pub fn rm_control_in_scratch(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), u32>,
    ) -> Result<(u32, Option<&[u8]>), i32> {
        let h = RM_CONTROL_HEADER_BYTES;
        let b = self.scratch(h + len)?;
        fw::wr32(b, 0, client).map_err(|_| EINVAL)?;
        fw::wr32(b, 4, object).map_err(|_| EINVAL)?;
        fw::wr32(b, 8, cmd).map_err(|_| EINVAL)?;
        fw::wr32(b, 16, len as u32).map_err(|_| EINVAL)?;
        if let Err(st) = fill(&mut b[h..h + len]) {
            return Ok((st, None));
        }
        let (res, n) = self.rpc_scratch(function::GSP_RM_CONTROL, h + len)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        let st = if res != 0 {
            res
        } else if n >= h {
            fw::rd32(b, 12).unwrap_or(0x40)
        } else {
            0x40
        };
        if st == 0 && len > 0 && n >= h + len {
            Ok((0, Some(&b[h..h + len])))
        } else {
            Ok((st, None))
        }
    }

    /// `ALLOC_MEMORY` (`rpc_alloc_memory_v13_01`, `func::ALLOC_MEMORY = 0x04`): registers a
    /// contiguous physical/DMA memory descriptor with GSP-RM, returning the RM status.
    #[inline(never)]
    pub fn rm_alloc_memory_contiguous(
        &mut self,
        hdr: &nv_rs_core::gpu::gsp_rpc::AllocMemoryHeader,
        phys_addr: u64,
    ) -> Result<u32, i32> {
        let len = nv_rs_core::gpu::gsp_rpc::ALLOC_MEMORY_HEADER_BYTES + 8;
        let b = self.scratch(len)?;
        hdr.encode(&[phys_addr], b).map_err(|_| EINVAL)?;
        let (res, _) = self.rpc_scratch(nv_rs_core::gpu::gsp_rpc::func::ALLOC_MEMORY, len)?;
        Ok(res)
    }

    /// `FREE` (`rpc_free_v03_00`): the RM status.
    #[inline(never)]
    pub fn rm_free(&mut self, client: u32, parent: u32, object: u32) -> Result<u32, i32> {
        let b = self.scratch(FREE_PAYLOAD_BYTES)?;
        for (o, v) in [(0usize, client), (4, parent), (8, object)] {
            fw::wr32(b, o, v).map_err(|_| EINVAL)?;
        }
        let (res, _) = self.rpc_scratch(function::FREE, FREE_PAYLOAD_BYTES)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        Ok(if res != 0 {
            res
        } else {
            fw::rd32(b, 12).unwrap_or(0x40)
        })
    }

    /// `DUP_OBJECT` (`rpc_dup_object_v03_00` / `NVOS55_PARAMETERS_v03_00`, 28 bytes): the RM status.
    #[inline(never)]
    pub fn rm_dup_object(
        &mut self,
        dst_client: u32,
        dst_parent: u32,
        dst_object: u32,
        src_client: u32,
        src_object: u32,
        flags: u32,
    ) -> Result<u32, i32> {
        let b = self.scratch(DUP_OBJECT_PAYLOAD_BYTES)?;
        for (o, v) in [
            (0usize, dst_client),
            (4, dst_parent),
            (8, dst_object),
            (12, src_client),
            (16, src_object),
            (20, flags),
            (24, 0),
        ] {
            fw::wr32(b, o, v).map_err(|_| EINVAL)?;
        }
        let (res, _) = self.rpc_scratch(function::DUP_OBJECT, DUP_OBJECT_PAYLOAD_BYTES)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        Ok(if res != 0 {
            res
        } else {
            fw::rd32(b, 24).unwrap_or(0x40)
        })
    }

    /// A control on GSP-RM's internal subdevice (the kernel side's own queries); RM errors as `EREMOTEIO`.
    #[inline(never)]
    pub(crate) fn internal_control(&mut self, cmd: u32, params: &mut [u8]) -> Result<(), i32> {
        let (c, s) = (self.mem.info.client, self.mem.info.subdevice);
        match self.rm_control(c, s, cmd, params)? {
            0 => Ok(()),
            st => {
                ga10x_gsp::error(
                    self.pci,
                    b"internal control failed (command, status)\0",
                    u64::from(cmd),
                    u64::from(st),
                    0,
                    0,
                );
                Err(EREMOTEIO)
            }
        }
    }

    /// Executes an internal GSP-RM subdevice control directly in `self.scratch` (zero stack
    /// array, zero heap allocation). Distinguishes transport failures (e.g. GSP RPC timeout)
    /// from permanent RM unsupported statuses vs transient RM failures.
    #[inline(never)]
    fn scratch_subdev_control_status(
        &mut self,
        cmd: u32,
        len: usize,
        fill: impl FnOnce(&mut [u8]),
    ) -> Result<&[u8], SubdevCtrlErr> {
        let h = RM_CONTROL_HEADER_BYTES;
        let (client, subdev) = (self.mem.info.client, self.mem.info.subdevice);
        let b = self
            .scratch(h + len)
            .map_err(|_| SubdevCtrlErr::Transport)?;
        fw::wr32(b, 0, client).map_err(|_| SubdevCtrlErr::Transport)?;
        fw::wr32(b, 4, subdev).map_err(|_| SubdevCtrlErr::Transport)?;
        fw::wr32(b, 8, cmd).map_err(|_| SubdevCtrlErr::Transport)?;
        fw::wr32(b, 16, len as u32).map_err(|_| SubdevCtrlErr::Transport)?;
        fill(&mut b[h..h + len]);
        let (res, n) = self
            .rpc_scratch(function::GSP_RM_CONTROL, h + len)
            .map_err(|_| SubdevCtrlErr::Transport)?;
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        let st = if res != 0 {
            res
        } else if n >= h + len {
            fw::rd32(b, 12).unwrap_or(0x40)
        } else {
            0x40
        };
        if st == 0 && n >= h + len {
            Ok(&b[h..h + len])
        } else if nv_rs_core::gpu::hwmon_telemetry::is_permanent_unsupported_rm_status(st) {
            Err(SubdevCtrlErr::RmPermanent)
        } else {
            Err(SubdevCtrlErr::RmTransient)
        }
    }

    /// Probes any still-pending static thermal/power channel indices and thermal limits from
    /// GSP-RM, preserving previously discovered values, caching permanent unsupported results
    /// separately, backing off on transient failures, and stopping immediately on a GSP
    /// transport failure (`returns false`) so a hung RPC does not serialize further timeouts.
    #[inline(never)]
    fn probe_hwmon_static(&mut self) -> bool {
        use nv_rs_core::gpu::hwmon_telemetry as ht;
        let mut progress = false;

        if self.hwmon_disc.therm_ch_state == ht::PROBE_PENDING {
            match self.scratch_subdev_control_status(
                ht::CMD_THERMAL_CHANNEL_GET_INFO,
                ht::LEN_THERMAL_CHANNEL_GET_INFO,
                |_| {},
            ) {
                Ok(rsp) => {
                    if let Some(ch) = ht::parse_thermal_channel_info(rsp) {
                        self.hwmon_therm_ch = ch;
                        self.hwmon_disc.therm_ch_state = ht::PROBE_READY;
                    } else {
                        self.hwmon_disc.therm_ch_state = ht::PROBE_UNSUPPORTED;
                    }
                    progress = true;
                }
                Err(SubdevCtrlErr::RmPermanent) => {
                    self.hwmon_disc.therm_ch_state = ht::PROBE_UNSUPPORTED;
                    progress = true;
                }
                Err(SubdevCtrlErr::RmTransient) => {}
                Err(SubdevCtrlErr::Transport) => {
                    self.hwmon_disc.finish_probe(progress);
                    return false;
                }
            }
        }
        if self.hwmon_disc.temp_max_state == ht::PROBE_PENDING {
            match self.scratch_subdev_control_status(
                ht::CMD_THERMAL_EVENT_TEMP,
                ht::LEN_THERMAL_EVENT_TEMP,
                |buf| {
                    let _ = ht::encode_thermal_event_temp_req(buf, ht::THERMAL_EVENT_SLOWDOWN);
                },
            ) {
                Ok(rsp) => {
                    if let Some(mc) = ht::decode_thermal_event_temp(rsp) {
                        self.hwmon_temp_max_mc = mc;
                        self.hwmon_disc.temp_max_state = ht::PROBE_READY;
                    } else {
                        self.hwmon_disc.temp_max_state = ht::PROBE_UNSUPPORTED;
                    }
                    progress = true;
                }
                Err(SubdevCtrlErr::RmPermanent) => {
                    self.hwmon_disc.temp_max_state = ht::PROBE_UNSUPPORTED;
                    progress = true;
                }
                Err(SubdevCtrlErr::RmTransient) => {}
                Err(SubdevCtrlErr::Transport) => {
                    self.hwmon_disc.finish_probe(progress);
                    return false;
                }
            }
        }
        if self.hwmon_disc.temp_crit_state == ht::PROBE_PENDING {
            match self.scratch_subdev_control_status(
                ht::CMD_THERMAL_EVENT_TEMP,
                ht::LEN_THERMAL_EVENT_TEMP,
                |buf| {
                    let _ = ht::encode_thermal_event_temp_req(buf, ht::THERMAL_EVENT_SHUTDOWN);
                },
            ) {
                Ok(rsp) => {
                    if let Some(mc) = ht::decode_thermal_event_temp(rsp) {
                        self.hwmon_temp_crit_mc = mc;
                        self.hwmon_disc.temp_crit_state = ht::PROBE_READY;
                    } else {
                        self.hwmon_disc.temp_crit_state = ht::PROBE_UNSUPPORTED;
                    }
                    progress = true;
                }
                Err(SubdevCtrlErr::RmPermanent) => {
                    self.hwmon_disc.temp_crit_state = ht::PROBE_UNSUPPORTED;
                    progress = true;
                }
                Err(SubdevCtrlErr::RmTransient) => {}
                Err(SubdevCtrlErr::Transport) => {
                    self.hwmon_disc.finish_probe(progress);
                    return false;
                }
            }
        }
        if self.hwmon_disc.pwr_mon_state == ht::PROBE_PENDING {
            match self.scratch_subdev_control_status(
                ht::CMD_PMGR_PWR_MONITOR_GET_INFO,
                ht::LEN_PMGR_PWR_MONITOR_GET_INFO,
                |_| {},
            ) {
                Ok(rsp) => {
                    if let Some(mask) = ht::parse_pwr_monitor_info(rsp) {
                        self.hwmon_pwr_mask = mask;
                        self.hwmon_disc.pwr_mon_state = ht::PROBE_READY;
                    } else {
                        self.hwmon_disc.pwr_mon_state = ht::PROBE_UNSUPPORTED;
                    }
                    progress = true;
                }
                Err(SubdevCtrlErr::RmPermanent) => {
                    self.hwmon_disc.pwr_mon_state = ht::PROBE_UNSUPPORTED;
                    progress = true;
                }
                Err(SubdevCtrlErr::RmTransient) => {}
                Err(SubdevCtrlErr::Transport) => {
                    self.hwmon_disc.finish_probe(progress);
                    return false;
                }
            }
        }
        if self.hwmon_disc.pwr_pol_info_state == ht::PROBE_PENDING {
            match self.scratch_subdev_control_status(
                ht::CMD_PMGR_PWR_POLICY_GET_INFO,
                ht::LEN_PMGR_PWR_POLICY_GET_INFO,
                |_| {},
            ) {
                Ok(rsp) => {
                    if let Some(idx) = ht::parse_pwr_policy_info(rsp) {
                        self.hwmon_pwr_policy_hint = idx;
                        self.hwmon_disc.pwr_pol_info_state = ht::PROBE_READY;
                    } else {
                        self.hwmon_disc.pwr_pol_info_state = ht::PROBE_UNSUPPORTED;
                    }
                    progress = true;
                }
                Err(SubdevCtrlErr::RmPermanent) => {
                    self.hwmon_disc.pwr_pol_info_state = ht::PROBE_UNSUPPORTED;
                    progress = true;
                }
                Err(SubdevCtrlErr::RmTransient) => {}
                Err(SubdevCtrlErr::Transport) => {
                    self.hwmon_disc.finish_probe(progress);
                    return false;
                }
            }
        }
        if self.hwmon_disc.pwr_pol_info_state != ht::PROBE_PENDING
            && self.hwmon_disc.pwr_pol_limit_state == ht::PROBE_PENDING
        {
            // Verify which semantic policy index (table hint, boot-discovered TGP, RTP=1, TGP=0, MXP=2)
            // answers `0x2080_a61f`.
            let candidates = [
                if self.hwmon_disc.pwr_pol_info_state == ht::PROBE_READY {
                    self.hwmon_pwr_policy_hint
                } else {
                    0xff
                },
                if self.pwr_tgp_valid {
                    self.pwr_tgp_policy_idx
                } else {
                    0xff
                },
                0x01,
                0x00,
                0x02,
            ];
            let mut chosen = None;
            let mut saw_transient = false;
            for cand in candidates {
                if cand >= 32 {
                    continue;
                }
                match self.scratch_subdev_control_status(
                    ht::CMD_PMGR_PWR_POLICY_LIMIT_GET,
                    ht::LEN_PMGR_PWR_POLICY_LIMIT_GET,
                    |buf| {
                        let _ = ht::encode_pwr_policy_limit_req(buf, cand);
                    },
                ) {
                    Ok(rsp) => {
                        if ht::decode_pwr_policy_limit(rsp).is_some() {
                            chosen = Some(cand);
                            break;
                        }
                    }
                    Err(SubdevCtrlErr::RmTransient) => {
                        saw_transient = true;
                    }
                    Err(SubdevCtrlErr::RmPermanent) => {}
                    Err(SubdevCtrlErr::Transport) => {
                        self.hwmon_disc.finish_probe(progress);
                        return false;
                    }
                }
            }
            if let Some(idx) = chosen {
                self.hwmon_pwr_policy_idx = idx;
                self.hwmon_disc.pwr_pol_limit_state = ht::PROBE_READY;
                progress = true;
            } else if !saw_transient {
                self.hwmon_disc.pwr_pol_limit_state = ht::PROBE_UNSUPPORTED;
                progress = true;
            }
        }
        self.hwmon_disc.finish_probe(progress);
        true
    }

    /// Records the primary GPU thermal channel index discovered from `0x2080_853a`.
    pub(crate) fn record_hwmon_therm_ch(&mut self, ch: u8) {
        if ch < 32 {
            self.hwmon_therm_ch = ch;
            self.hwmon_disc.therm_ch_state = nv_rs_core::gpu::hwmon_telemetry::PROBE_READY;
        }
    }

    /// Returns the discovered primary GPU thermal channel index, if known.
    pub(crate) fn primary_hwmon_therm_ch(&self) -> Option<u8> {
        (self.hwmon_disc.therm_ch_state == nv_rs_core::gpu::hwmon_telemetry::PROBE_READY)
            .then_some(self.hwmon_therm_ch)
    }

    /// Queries live temperature, power, power cap, clocks, utilization, and P-state from GSP-RM.
    /// Stops the batch immediately if any RPC hits a GSP transport timeout so already-decoded
    /// fields are still published without serializing further 10-second timeouts under the RM lock.
    #[inline(never)]
    pub(crate) fn poll_hwmon(&mut self) -> nv_rs_core::gpu::hwmon_telemetry::HwmonSample {
        use nv_rs_core::gpu::hwmon_telemetry as ht;
        let transport_ok = if self.hwmon_disc.should_probe() {
            self.probe_hwmon_static()
        } else {
            true
        };
        let mut s = ht::HwmonSample::default();
        if self.hwmon_disc.temp_max_state == ht::PROBE_READY && self.hwmon_temp_max_mc > 0 {
            s.temp_max_mc = self.hwmon_temp_max_mc;
            s.valid_mask |= ht::VALID_TEMP_MAX;
        }
        if self.hwmon_disc.temp_crit_state == ht::PROBE_READY && self.hwmon_temp_crit_mc > 0 {
            s.temp_crit_mc = self.hwmon_temp_crit_mc;
            s.valid_mask |= ht::VALID_TEMP_CRIT;
        }
        if !transport_ok {
            return s;
        }
        if self.hwmon_disc.therm_ch_state == ht::PROBE_READY {
            let ch = self.hwmon_therm_ch;
            match self.scratch_subdev_control_status(
                ht::CMD_THERMAL_CHANNEL_GET_STATUS,
                ht::LEN_THERMAL_CHANNEL_GET_STATUS,
                |buf| {
                    let _ = ht::encode_thermal_channel_status_req(buf, ch);
                },
            ) {
                Ok(rsp) => {
                    if let Some(mc) = ht::decode_thermal_channel_status(rsp, Some(ch)) {
                        s.temp_mc = mc;
                        s.valid_mask |= ht::VALID_TEMP;
                    }
                }
                Err(SubdevCtrlErr::Transport) => return s,
                Err(_) => {}
            }
        }
        if self.hwmon_disc.pwr_mon_state == ht::PROBE_READY && self.hwmon_pwr_mask != 0 {
            let mask = self.hwmon_pwr_mask;
            match self.scratch_subdev_control_status(
                ht::CMD_PMGR_PWR_MONITOR_GET_STATUS,
                ht::LEN_PMGR_PWR_MONITOR_GET_STATUS,
                |buf| {
                    let _ = ht::encode_pwr_monitor_status_req(buf, mask);
                },
            ) {
                Ok(rsp) => {
                    if let Some(uw) = ht::decode_pwr_monitor_status(rsp) {
                        s.power_uw = uw;
                        s.valid_mask |= ht::VALID_POWER;
                    }
                }
                Err(SubdevCtrlErr::Transport) => return s,
                Err(_) => {}
            }
        }
        if self.hwmon_disc.pwr_pol_limit_state == ht::PROBE_READY {
            let idx = self.hwmon_pwr_policy_idx;
            match self.scratch_subdev_control_status(
                ht::CMD_PMGR_PWR_POLICY_LIMIT_GET,
                ht::LEN_PMGR_PWR_POLICY_LIMIT_GET,
                |buf| {
                    let _ = ht::encode_pwr_policy_limit_req(buf, idx);
                },
            ) {
                Ok(rsp) => {
                    if let Some(uw) = ht::decode_pwr_policy_limit(rsp) {
                        s.power_cap_uw = uw;
                        s.valid_mask |= ht::VALID_POWER_CAP;
                    }
                }
                Err(SubdevCtrlErr::Transport) => return s,
                Err(_) => {}
            }
        }
        match self.scratch_subdev_control_status(
            ht::CMD_CLK_GET_INFO_V2,
            ht::LEN_CLK_GET_INFO_V2,
            |buf| {
                let _ = ht::encode_clk_get_info_v2_req(buf);
            },
        ) {
            Ok(rsp) => {
                let (gpc, mem) = ht::decode_clk_get_info_v2(rsp);
                if let Some(m) = gpc {
                    s.gpc_mhz = m;
                    s.valid_mask |= ht::VALID_GPC_CLK;
                }
                if let Some(m) = mem {
                    s.mem_mhz = m;
                    s.valid_mask |= ht::VALID_MEM_CLK;
                }
            }
            Err(SubdevCtrlErr::Transport) => return s,
            Err(_) => {}
        }
        match self.scratch_subdev_control_status(
            ht::CMD_PERF_GET_UTILIZATION_V2,
            ht::LEN_PERF_GET_UTILIZATION_V2,
            |buf| {
                let _ = ht::encode_perf_util_v2_req(buf);
            },
        ) {
            Ok(rsp) => {
                let (gpu, mem) = ht::decode_perf_util_v2(rsp);
                if let Some(p) = gpu {
                    s.gpu_util_pct = p;
                    s.valid_mask |= ht::VALID_GPU_UTIL;
                }
                if let Some(p) = mem {
                    s.mem_util_pct = p;
                    s.valid_mask |= ht::VALID_MEM_UTIL;
                }
            }
            Err(SubdevCtrlErr::Transport) => return s,
            Err(_) => {}
        }
        match self.scratch_subdev_control_status(
            ht::CMD_PERF_GET_CURRENT_PSTATE,
            ht::LEN_PERF_GET_CURRENT_PSTATE,
            |_| {},
        ) {
            Ok(rsp) => {
                if let Some(ps) = ht::decode_current_pstate(rsp) {
                    s.pstate = ps;
                    s.valid_mask |= ht::VALID_PSTATE;
                }
            }
            Err(SubdevCtrlErr::Transport) => return s,
            Err(_) => {}
        }
        s
    }

    // ---- facts from GSP-RM at boot ----
    #[inline(never)]
    fn static_info(&mut self) -> Result<fw::StaticInfo, i32> {
        let b = self.scratch(fw::static_info::BYTES)?;
        let _ = b;
        let (res, n) = self.rpc_scratch(function::GET_GSP_STATIC_INFO, fw::static_info::BYTES)?;
        if res != 0 || n < fw::static_info::BYTES {
            ga10x_gsp::error(
                self.pci,
                b"GET_GSP_STATIC_INFO (result, length)\0",
                u64::from(res),
                n as u64,
                0,
                0,
            );
            return Err(EIO);
        }
        let b = unsafe { core::slice::from_raw_parts(self.scratch, SCRATCH_BYTES) };
        let s = fw::parse_static_info(&b[..fw::static_info::BYTES]).map_err(|_| EIO)?;
        ga10x_gsp::note(
            self.pci,
            b"static info: FB length, heap base, limit, BAR1 root\0",
            s.fb_length,
            s.heap_base,
            s.heap_limit,
            s.bar1_pde,
        );
        ga10x_gsp::note(
            self.pci,
            b"static info: internal client, device, subdevice, engineCaps[0]\0",
            u64::from(s.client),
            u64::from(s.device),
            u64::from(s.subdevice),
            u64::from(s.engine_caps[0]),
        );
        Ok(s)
    }

    /// `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO` (0x20800a32): `engineContextBuffersInfo[8][0x1a]`
    /// of { size, alignment }; GR0's kept. Also queries `0x20800a2a` (`max_subctx` at `+0x164`) and
    /// `0x20800a48` (`bPerSubctxHeaderSupported`) as in `kgraphicsLoadStaticInfo_KERNEL`. Then the global buffers.
    #[inline(never)]
    fn gr_buffer_info(&mut self) -> Result<(), i32> {
        let mut p = crate::ga10x_mem::params(0xe80)?;
        self.internal_control(0x2080_0a32, &mut p.get()[..0x680])?;
        {
            let b = p.get();
            for i in 0..GR_ENGINE_IDS {
                self.gr_size[i] = fw::rd32(b, 8 * i).unwrap_or(0);
                self.gr_align[i] = fw::rd32(b, 8 * i + 4).unwrap_or(0);
            }
        }
        {
            let b = &mut p.get()[..0xe80];
            fw::zero(b);
            let (c, s) = (self.mem.info.client, self.mem.info.subdevice);
            if self.rm_control(c, s, 0x2080_0a2a, b)? == 0 {
                self.gr_max_subctx = fw::rd32(b, 0x164).unwrap_or(0);
            }
        }
        {
            let b = &mut p.get()[..8];
            fw::zero(b);
            let (c, s) = (self.mem.info.client, self.mem.info.subdevice);
            if self.rm_control(c, s, 0x2080_0a48, b)? == 0 {
                self.gr_per_subctx_header = fw::rd8(b, 0).unwrap_or(0) != 0;
            }
        }
        let ctx = self.ctx_sizes();
        ga10x_gsp::note(
            self.pci,
            b"GR0 context buffers: main, PM, patch, FECS event\0",
            ctx[0],
            ctx[1],
            ctx[2],
            u64::from(self.gr_size[0x17]),
        );
        const IDS: [usize; 6] = [3, 4, 5, 6, 10, 11];
        const ENG: [usize; 6] = [0x11, 0x12, 0x13, 0x14, 0x18, 0x18];
        for i in 0..6 {
            let sz = fw::align_up(u64::from(self.gr_size[ENG[i]]), 0x1000);
            self.gr_global_size[IDS[i]] = sz;
            if sz != 0 {
                let align = u64::from(self.gr_align[ENG[i]]).max(0x1000);
                self.gr_global_pa[IDS[i]] = self.mem.alloc(sz, align).ok_or(ENOMEM)?;
            }
        }
        let fecs = fw::align_up(u64::from(self.gr_size[0x17]), 0x1000);
        self.gr_global_size[9] = fecs;
        ga10x_gsp::note(
            self.pci,
            b"GR0 global buffers: bundle CB, pagepool, attribute CB, RTV CB\0",
            self.gr_global_size[3],
            self.gr_global_size[4],
            self.gr_global_size[5],
            self.gr_global_size[6],
        );
        if fecs != 0 {
            self.gr_global_pa[9] = self.sys.alloc(fecs)?;
        }
        Ok(())
    }

    /// `NV2080_CTRL_CMD_FIFO_GET_DEVICE_INFO_TABLE` (0x20801112): baseIndex, numEntries, bMore, then 32 entries of
    /// { engineData[16] (RM_ENGINE_TYPE 2, RUNLIST 3), pbdmaIds[2], pbdmaFaultIds[2], numPbdmas, engineName[16] }.
    #[inline(never)]
    fn device_info(&mut self) -> Result<(), i32> {
        const LEN: usize = 0xc + 32 * 100;
        let mut p = crate::ga10x_mem::params(LEN)?;
        let mut base = 0u32;
        for _ in 0..4 {
            let b = p.get();
            fw::zero(b);
            fw::wr32(b, 0, base).map_err(|_| EINVAL)?;
            self.internal_control(0x2080_1112, &mut b[..LEN])?;
            let n = fw::rd32(b, 4).unwrap_or(0).min(32);
            for i in 0..n as usize {
                let e = 0xc + 100 * i;
                let t = fw::rd32(b, e + 8).unwrap_or(u32::MAX) as usize;
                let rl = fw::rd32(b, e + 12).unwrap_or(0);
                if t < self.runlist.len() {
                    self.runlist[t] = rl as u8;
                    self.runlist_valid[t] = true;
                }
            }
            if fw::rd8(b, 8).unwrap_or(0) == 0 {
                break;
            }
            base += n;
        }
        ga10x_gsp::note(
            self.pci,
            b"runlists: GR0, CE2, NVDEC0, NVENC0\0",
            u64::from(self.runlist[1]),
            u64::from(self.runlist[0xb]),
            if self.runlist_valid[0x1d] {
                u64::from(self.runlist[0x1d])
            } else {
                u64::MAX
            },
            if self.runlist_valid[0x25] {
                u64::from(self.runlist[0x25])
            } else {
                u64::MAX
            },
        );
        Ok(())
    }
    /// Turing and GB20x: `NV2080_CTRL_CMD_CE_UPDATE_CLASS_DB` (0x20802a06, `stubbedCeMask` u32) on GSP-RM's internal
    /// subdevice, as NVIDIA's kernel side does when it loads its copy engines (`kceStateLoad_GP100` ->
    /// `kceTopLevelPceLceMappingsUpdate_IMPL` -> `kceUpdateClassDB_KERNEL`, `kernel_ce.c:618`): the copy engines
    /// without a physical engine are not exposed. A refusal leaves every copy engine of `engineCaps` exposed.
    #[inline(never)]
    fn ce_class_db(&mut self) {
        let mut p = [0u8; 4];
        let (c, s) = (self.mem.info.client, self.mem.info.subdevice);
        let r = self.rm_control(c, s, 0x2080_2a06, &mut p);
        if r == Ok(0) {
            self.mem.ce_stubbed = u32::from_le_bytes(p);
        }
        ga10x_gsp::note(
            self.pci,
            b"CE class DB (stubbed CE mask, status, error), engineCaps[0]\0",
            u64::from(self.mem.ce_stubbed),
            u64::from(r.unwrap_or(u32::MAX)),
            r.err().unwrap_or(0) as u64,
            u64::from(self.mem.info.engine_caps[0]),
        );
    }
    #[inline(never)]
    fn boot_rm(&mut self) -> Result<(), i32> {
        let info = self.static_info()?;
        let mut pci = PciInfo::default();
        if unsafe { nv_rs_ga10x_pci_info(self.pci, &mut pci) } != 0 {
            return Err(ENODEV);
        }
        self.mem.init(self.pci, info, pci.bar[1], pci.bar_len[1])?;
        self.mem.v3 = self.boot_id().arch_family().map(|f| f.mmu_format())
            == Some(nv_rs_core::gpu::chip_arch::MmuFormat::Ver3);
        self.mem.ce_class_db = matches!(
            self.boot_id().arch_family(),
            Some(
                nv_rs_core::gpu::chip_arch::ArchFamily::Turing
                    | nv_rs_core::gpu::chip_arch::ArchFamily::Ada
                    | nv_rs_core::gpu::chip_arch::ArchFamily::Blackwell2
            )
        );
        ga10x_gsp::note(
            self.pci,
            b"heap split: user video memory to, kernel-side from, to\0",
            self.mem.client_last,
            self.mem.int_floor,
            self.mem.int_top,
            0,
        );
        self.mem.bar1_identity()?;
        self.sys.open(self.pci)?;
        self.gr_buffer_info()?;
        self.device_info()?;
        // Allocate 64 KiB Display Instance Memory in VRAM (`instmemGetSize_v03_00`) and register
        // with GSP-RM via `NV2080_CTRL_CMD_INTERNAL_DISPLAY_WRITE_INST_MEM` (`0x2080_0a49`, 24 B).
        if let Some(pa) = self.mem.alloc(0x1_0000, 0x1_0000) {
            let _ = self.mem.fill(pa, 0, 0x1_0000);
            let _ = self.mem.fb_flush();
            let mut p = [0u8; 24];
            let _ = fw::wr64(&mut p, 0x00, pa);
            let _ = fw::wr64(&mut p, 0x08, 0x1_0000);
            let _ = fw::wr32(&mut p, 0x10, 2); // ADDR_FBMEM
            let _ = fw::wr32(&mut p, 0x14, 1); // NV_MEMORY_UNCACHED
            let (c, s) = (self.mem.info.client, self.mem.info.subdevice);
            let rc = self.rm_control_staged(c, s, 0x2080_0a49, &mut p);
            let note_rc = match rc {
                Ok(0) => 0u64,
                Ok(st) => u64::from(st),
                Err((e, _)) => e as u64,
            };
            ga10x_gsp::note(
                self.pci,
                b"display instmem: pa, size, rc\0",
                pa,
                0x1_0000,
                note_rc,
                0,
            );
            match rc {
                Ok(0) => {
                    self.disp_instmem_pa = pa;
                }
                Ok(_) | Err((_, false)) => {
                    // Confirmed rejection by GSP-RM or transport error before publication.
                    self.mem.free(pa, 0x1_0000);
                }
                Err((_, true)) => {
                    // Published to GSP-RM with unconfirmed outcome: keep backing allocated
                    // (without exposing `disp_instmem_pa`) until teardown when firmware can no
                    // longer access the region.
                }
            }
        }
        self.init_telemetry();
        if self.mem.ce_class_db {
            self.ce_class_db();
            let valid = self
                .runlist_valid
                .iter()
                .enumerate()
                .fold(0u64, |m, (i, &v)| m | u64::from(v) << i);
            // a copy engine without a runlist has no work-submit token: not offered to clients
            self.mem.ce_stubbed = nv_rs_core::gpu::gsp_split_turing::stubbed_without_runlist(
                self.mem.ce_stubbed,
                &self.mem.info.engine_caps,
                valid,
            );
            ga10x_gsp::note(
                self.pci,
                b"runlists COPY0, COPY1, COPY4; copy engines not exposed (mask)\0",
                u64::from(self.runlist[9]),
                u64::from(self.runlist[0xa]),
                u64::from(self.runlist[0xd]),
                u64::from(self.mem.ce_stubbed),
            );
        }
        // events are an optimization (libcuda falls back to its own timeouts): a failure only turns them off
        if let Err(e) = crate::ga10x_events::setup(self) {
            ga10x_gsp::error(self.pci, b"events off (error)\0", e as u64, 0, 0, 0);
        }
        Ok(())
    }

    /// Best-effort discovery of PMGR channel mask, TGP policy index, and thermal slowdown/shutdown
    /// limits on GSP-RM's internal subdevice so hwmon has accurate hardware limits right at boot.
    #[inline(never)]
    fn init_telemetry(&mut self) {
        use nv_rs_core::rmapi::nvml_ctrl;
        let Ok(mut p) = crate::ga10x_mem::params(11680) else {
            return;
        };
        let (c, s) = (self.mem.info.client, self.mem.info.subdevice);

        // Probe 0x2080_a61f (NV2080_CTRL_CMD_PMGR_PWR_POLICY_IDX_LIMIT_ARB_OUTPUT_GET, 8 bytes)
        // using semantic policy indices (0x08 = TGP limit on Ampere+, 0x01/0x00 = TGP/RTP fallback).
        for idx in [0x08u8, 0x01u8, 0x00u8] {
            let b = &mut p.get()[..8];
            fw::zero(b);
            b[0] = idx;
            match self.rm_control(c, s, 0x2080_a61f, b) {
                Ok(0) if nvml_ctrl::parse_pmgr_pwr_limit_mw(b).is_some() => {
                    self.pwr_tgp_policy_idx = idx;
                    self.pwr_tgp_valid = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
        // 0x2080_a612 NV2080_CTRL_CMD_PMGR_PWR_MONITOR_GET_INFO (11680 bytes): channelMask at +0x008.
        {
            let b = &mut p.get()[..11680];
            fw::zero(b);
            match self.rm_control(c, s, 0x2080_a612, b) {
                Ok(0) => self.pwr_channel_mask = fw::rd32(b, 0x008).unwrap_or(0),
                Ok(_) => {}
                Err(_) => return,
            }
        }
        // 0x2080_8546 thermal slowdown (0x0d) and shutdown (0x16) limits (24 bytes).
        for ev in [0x0du8, 0x16u8] {
            let b = &mut p.get()[..24];
            fw::zero(b);
            b[0] = ev;
            match self.rm_control(c, s, 0x2080_8546, b) {
                Ok(0) => {
                    if let Some((id, temp_c)) = nvml_ctrl::parse_thermal_event_temp_c(b) {
                        if id == 0x0d {
                            self.hwmon_temp_max_c = temp_c;
                        } else if id == 0x16 {
                            self.hwmon_temp_crit_c = temp_c;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }

    /// Queries live temperature, power draw, power cap, clocks, and utilization from GSP-RM's
    /// internal subdevice and publishes them to `GpuFacts` and `/sys/class/hwmon`.
    /// Stops the batch immediately on a GSP transport error while still publishing collected
    /// readings; explicit RM control-status errors continue to remaining sensors.
    /// Caller must hold the RM API node's lock.
    #[inline(never)]
    fn poll_telemetry_locked(&mut self, include_thermal_limits: bool) {
        use nv_rs_core::rmapi::nvml_ctrl;
        let Ok(mut p) = crate::ga10x_mem::params(16916) else {
            return;
        };
        let (c, s) = (self.mem.info.client, self.mem.info.subdevice);

        let mut temp_c = None;
        let mut gpc_khz = None;
        let mut mclk_khz = None;
        let mut gpu_util = None;
        let mut mem_util = None;
        let mut power_mw = None;
        let mut power_cap_mw = 0u32;
        let mut transport_ok = true;

        // 0x2080_0513 NV2080_CTRL_CMD_THERMAL_SYSTEM_EXECUTE_V2 (1432 bytes): opcode 0x1500 arg 0.
        if transport_ok {
            let b = &mut p.get()[..1432];
            fw::zero(b);
            let _ = fw::wr32(b, 0, 1);
            let _ = fw::wr32(b, 8, 0x2c);
            let _ = fw::wr32(b, 20, 1);
            let _ = fw::wr32(b, 24 + 8, 0x1500);
            match self.rm_control(c, s, 0x2080_0513, b) {
                Ok(0) => temp_c = nvml_ctrl::parse_thermal_system_execute_v2_temp_c(b),
                Ok(_) => {}
                Err(_) => transport_ok = false,
            }
        }

        // 0x2080_9004 NV2080_CTRL_CMD_CLK_GET_INFO_V2 (1544 bytes): GPCCLK (0x1) + MCLK (0x10).
        if transport_ok {
            let b = &mut p.get()[..1544];
            fw::zero(b);
            let _ = fw::wr32(b, 4, 2);
            let _ = fw::wr32(b, 8 + 4, 0x0000_0001);
            let _ = fw::wr32(b, 8 + 48 + 4, 0x0000_0010);
            match self.rm_control(c, s, 0x2080_9004, b) {
                Ok(0) => {
                    let (gpc, mclk) = nvml_ctrl::parse_clk_info_v2_khz(b);
                    gpc_khz = gpc;
                    mclk_khz = mclk;
                }
                Ok(_) => {}
                Err(_) => transport_ok = false,
            }
        }

        // 0x2080_a097 NV2080_CTRL_CMD_PERF_GET_UTILIZATION_V2 (1168 bytes): GR (0x1) + FB (0x10).
        if transport_ok {
            let b = &mut p.get()[..1168];
            fw::zero(b);
            let _ = fw::wr32(b, 0, 2);
            let _ = fw::wr32(b, 4, 0x1);
            let _ = fw::wr32(b, 20, 0x10);
            match self.rm_control(c, s, 0x2080_a097, b) {
                Ok(0) => {
                    let (gu, mu) = nvml_ctrl::parse_perf_util_v2_pct(b);
                    gpu_util = gu;
                    mem_util = mu;
                }
                Ok(_) => {}
                Err(_) => transport_ok = false,
            }
        }

        // 0x2080_a613 NV2080_CTRL_CMD_PMGR_PWR_MONITOR_GET_STATUS (16916 bytes): totalGpuPowermW.
        if transport_ok {
            let b = &mut p.get()[..16916];
            fw::zero(b);
            let _ = fw::wr32(b, 0x004, self.pwr_channel_mask);
            match self.rm_control(c, s, 0x2080_a613, b) {
                Ok(0) => power_mw = nvml_ctrl::parse_pmgr_pwr_monitor_mw(b),
                Ok(_) => {}
                Err(_) => transport_ok = false,
            }
        }

        // 0x2080_a61f NV2080_CTRL_CMD_PMGR_PWR_POLICY_IDX_LIMIT_ARB_OUTPUT_GET (8 bytes).
        if transport_ok && self.pwr_tgp_valid {
            let b = &mut p.get()[..8];
            fw::zero(b);
            b[0] = self.pwr_tgp_policy_idx;
            match self.rm_control(c, s, 0x2080_a61f, b) {
                Ok(0) => power_cap_mw = nvml_ctrl::parse_pmgr_pwr_limit_mw(b).unwrap_or(0),
                Ok(_) | Err(_) => {}
            }
        }

        let (temp_max_c, temp_crit_c) = if include_thermal_limits {
            (self.hwmon_temp_max_c, self.hwmon_temp_crit_c)
        } else {
            (0, 0)
        };

        unsafe {
            crate::rmapi_node::ga10x_publish_telemetry(
                self.gpu_id,
                temp_c,
                power_mw,
                gpc_khz,
                mclk_khz,
                gpu_util,
                mem_util,
                power_cap_mw,
                temp_max_c,
                temp_crit_c,
            );
        }
    }

    /// Everything goes: the kernel-side objects, the events, the memory, then GSP-RM itself.
    /// Returns `(clean_teardown, pending_hbm_baseline)`: `clean_teardown` is `true` only when
    /// Returns `(dma_leaked, pending_hbm_baseline)` so callers distinguish unstopped DMA from
    /// recoverable HBM baseline restore failures.
    #[inline(never)]
    fn teardown(&mut self) -> (bool, u32) {
        crate::ga10x_events::stop(self);
        crate::ga10x_objects::release_all(self);
        for i in [3usize, 4, 5, 6, 10, 11] {
            let (pa, sz) = (self.gr_global_pa[i], self.gr_global_size[i]);
            self.mem.free(pa, sz);
        }
        if self.disp_instmem_pa != 0 {
            self.mem.free(self.disp_instmem_pa, 0x1_0000);
            self.disp_instmem_pa = 0;
        }
        self.mem.fini();
        let mut dma_leaked = false;
        let mut pending_hbm_baseline = 0u32;
        if !self.gsp.is_null() {
            let gsp = unsafe { &mut *self.gsp };
            let fini = gsp.fini();
            if fini.dma_closed {
                // GSP-RM and the falcons are stopped: the system memory of the GPU's objects can go too
                self.sys.close();
                drop(unsafe { Heap::from_raw(self.gsp) });
            } else {
                dma_leaked = true;
                ga10x_gsp::error(
                    self.pci,
                    b"GSP-RM not confirmed stopped: its system memory is kept and slot quarantined\0",
                    0,
                    0,
                    0,
                    0,
                );
            }
            if fini.pending_hbm_baseline != 0 {
                pending_hbm_baseline = fini.pending_hbm_baseline;
                ga10x_gsp::error(
                    self.pci,
                    b"GA100 HBM baseline restore failed: retaining baseline and quarantining slot\0",
                    u64::from(fini.pending_hbm_baseline),
                    0,
                    0,
                    0,
                );
            }
            self.gsp = ptr::null_mut();
        }
        ga10x_gsp::free(self.scratch);
        self.scratch = ptr::null_mut();
        (dma_leaked, pending_hbm_baseline)
    }
}

// ---- the slot table ----

/// The GA10x GPU `gpu_id`, once published.
pub(crate) fn get(gpu_id: u32) -> Option<&'static mut Ga10xGpu> {
    for s in SLOTS.iter() {
        if s.state.load(Ordering::Acquire) == ACTIVE && s.gpu_id.load(Ordering::Relaxed) == gpu_id {
            let p = s.gpu.load(Ordering::Relaxed);
            if !p.is_null() {
                return Some(unsafe { &mut *p });
            }
        }
    }
    None
}

/// `f` on every published GA10x GPU. The caller holds the RM API node's lock (a GPU is freed only under it).
pub(crate) fn each_active(mut f: impl FnMut(&mut Ga10xGpu)) {
    for s in SLOTS.iter() {
        if s.state.load(Ordering::Acquire) == ACTIVE {
            let p = s.gpu.load(Ordering::Relaxed);
            if !p.is_null() {
                f(unsafe { &mut *p });
            }
        }
    }
}

/// Polls live hwmon telemetry for an active GA10x+ GSP-RM GPU. Caller must hold `nv_rs_rmapi_node_lock`.
#[inline(never)]
pub(crate) fn hwmon_poll(
    gpu_id: u32,
    out: *mut nv_rs_core::gpu::hwmon_telemetry::HwmonSample,
) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    let Some(g) = get(gpu_id) else {
        return -19; // -ENODEV
    };
    let sample = g.poll_hwmon();
    unsafe { core::ptr::write(out, sample) };
    0
}

/// Module parameter `ga10x_gsp` (default on): off sends a GA10x GPU down gsp_bringup's own path.
pub(crate) fn gsp_enabled() -> bool {
    unsafe { nv_rs_ga10x_gsp_enabled() }
}

/// Whether any GA10x GPU is published.
pub(crate) fn any_active() -> bool {
    SLOTS
        .iter()
        .any(|s| s.state.load(Ordering::Acquire) == ACTIVE)
}

pub(crate) fn is_ga10x(gpu_id: u32) -> bool {
    get(gpu_id).is_some()
}
#[inline(never)]
fn boot(pci: *mut c_void, gpu_id: u32) -> Result<(), i32> {
    let cur_dsn = unsafe { nv_rs_pci_dsn(pci) };
    // Check any quarantined slot for this `gpu_id`:
    // - If DMA/falcons were not confirmed stopped (`dma_leaked`), refuse new boots until hardware reset.
    // - If quarantined solely for an unrestored GA100 HBM baseline, retry the baseline restore when
    //   bound to the same device (`pci_token` or matching non-zero PCIe DSN) and clear quarantine
    //   only after verified readback.
    for o in SLOTS.iter() {
        if o.state.load(Ordering::Acquire) != QUARANTINED
            || o.gpu_id.load(Ordering::Acquire) != gpu_id
        {
            continue;
        }
        if o.dma_leaked.load(Ordering::Acquire) {
            ga10x_gsp::error(
                pci,
                b"GSP-RM slot quarantined after unconfirmed stop: hardware reset required (gpu_id)\0",
                u64::from(gpu_id),
                0,
                0,
                0,
            );
            return Err(EBUSY);
        }
        let pending = o.pending_hbm_baseline.load(Ordering::Acquire);
        if pending == 0 {
            continue;
        }
        let slot_pci = o.pci_token.load(Ordering::Acquire);
        let slot_dsn = o.dsn.load(Ordering::Acquire);
        let same_device =
            (slot_pci != 0 && slot_pci == pci as usize) || (cur_dsn != 0 && slot_dsn == cur_dsn);
        if o.state
            .compare_exchange(QUARANTINED, ENDING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(EBUSY);
        }
        if same_device {
            if ga10x_gsp::retry_ga100_hbm_baseline_restore(pci, pending) {
                o.pending_hbm_baseline.store(0, Ordering::Relaxed);
                o.pci_token.store(0, Ordering::Relaxed);
                o.dsn.store(0, Ordering::Relaxed);
                o.dma_leaked.store(false, Ordering::Relaxed);
                o.state.store(FREE, Ordering::Release);
            } else {
                o.state.store(QUARANTINED, Ordering::Release);
                ga10x_gsp::error(
                    pci,
                    b"GA100 HBM baseline restore retry failed: hardware reset required (gpu_id, coeff)\0",
                    u64::from(gpu_id),
                    u64::from(pending),
                    0,
                    0,
                );
                return Err(EBUSY);
            }
        } else {
            // Different physical card (or unverifiable identity after removal): never write the
            // removed card's HBM coefficient to a replacement GPU.
            o.pending_hbm_baseline.store(0, Ordering::Relaxed);
            o.pci_token.store(0, Ordering::Relaxed);
            o.dsn.store(0, Ordering::Relaxed);
            o.dma_leaked.store(false, Ordering::Relaxed);
            o.state.store(FREE, Ordering::Release);
        }
    }
    // reserve a slot first: a second boot cannot take it, and readers do not see it until it is complete
    let slot = SLOTS
        .iter()
        .find(|s| {
            s.state
                .compare_exchange(FREE, BOOTING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        })
        .ok_or(-28)?;
    // first opens are serialized per GPU; if two ever race anyway, at least one sees the other here and backs off
    // instead of booting GSP-RM twice (SeqCst: each store is ordered before the other side's loads).
    // Also catches a concurrent transition to QUARANTINED (state != FREE).
    slot.gpu_id.store(gpu_id, Ordering::SeqCst);
    let twin = SLOTS.iter().any(|o| {
        !ptr::eq(o, slot)
            && o.state.load(Ordering::SeqCst) != FREE
            && o.gpu_id.load(Ordering::SeqCst) == gpu_id
    });
    if twin {
        slot.state.store(FREE, Ordering::Release);
        return Err(EBUSY);
    }
    let r = (|| -> Result<*mut Ga10xGpu, (i32, bool, u32)> {
        // Safety: Ga10xGpu is valid all-zero (integers, bools, raw pointers, and the all-zero parts below).
        let mut h = unsafe { Heap::<Ga10xGpu>::zeroed() }.ok_or((ENOMEM, false, 0))?;
        let g = h.get();
        g.gpu_id = gpu_id;
        g.pci = pci;
        g.scratch = ga10x_gsp::alloc_zeroed(SCRATCH_BYTES);
        if g.scratch.is_null() {
            return Err((ENOMEM, false, 0));
        }
        g.gsp = ga10x_gsp::boot(pci)
            .inspect_err(|_| ga10x_gsp::free(g.scratch))?
            .into_raw();
        if let Err(e) = g.boot_rm() {
            ga10x_gsp::error(
                pci,
                b"kernel-side RM setup failed: GSP-RM unloaded (error)\0",
                e as u64,
                0,
                0,
                0,
            );
            let (dma_leaked, pending_hbm) = g.teardown();
            return Err((e, dma_leaked, pending_hbm));
        }
        Ok(h.into_raw())
    })();
    match r {
        Ok(p) => {
            slot.pci_token.store(pci as usize, Ordering::Relaxed);
            slot.dsn.store(cur_dsn, Ordering::Relaxed);
            slot.dma_leaked.store(false, Ordering::Relaxed);
            slot.pending_hbm_baseline.store(0, Ordering::Relaxed);
            slot.gpu.store(p, Ordering::Relaxed);
            slot.state.store(ACTIVE, Ordering::Release);
            Ok(())
        }
        Err((e, dma_leaked, pending_hbm)) => {
            let quarantine = dma_leaked || pending_hbm != 0;
            slot.pci_token
                .store(if quarantine { pci as usize } else { 0 }, Ordering::Relaxed);
            slot.dsn
                .store(if quarantine { cur_dsn } else { 0 }, Ordering::Relaxed);
            slot.dma_leaked.store(dma_leaked, Ordering::Relaxed);
            slot.pending_hbm_baseline
                .store(pending_hbm, Ordering::Relaxed);
            slot.state.store(
                if quarantine { QUARANTINED } else { FREE },
                Ordering::Release,
            );
            Err(e)
        }
    }
}

/// The facts nvdriver's RM API node needs about the GPU: the user video-memory range and the UUID.
#[inline(never)]
fn publish_facts(gpu_id: u32) {
    // the GPU is looked up and read under the lock: its removal (`end`) frees it under the same lock
    unsafe { nv_rs_rmapi_node_lock() };
    if let Some(g) = get(gpu_id) {
        let (base, last, uuid) = (g.mem.info.heap_base, g.mem.client_last, g.mem.info.uuid);
        unsafe { crate::rmapi_node::ga10x_facts(gpu_id, base, last, uuid) };
        g.poll_telemetry_locked(true);
    }
    unsafe { nv_rs_rmapi_node_unlock() };
}

/// The first runtime open of a GA10x GPU (`boot_gsp_rm`): GSP-RM up (or already up), the facts published, then the
/// runtime thread parks like nvdriver's GV100 one. When `nv_rs_gpu_owner_runtime_stop` wakes it (S3/s2idle/hibernate
/// suspend, RTD3 runtime suspend, PCI shutdown, PCIe AER, or device removal), GSP-RM is cleanly unloaded and slot +
/// route state cleared before returning so D3hot / PM resume cold-boots a clean GSP-RM instance.
#[inline(never)]
pub(crate) fn open(pci: *mut c_void, level: u32) -> Result<(), i32> {
    let gpu_id = unsafe { nv_rs_pci_gpu_id(pci) };
    if get(gpu_id).is_none() {
        boot(pci, gpu_id)?;
    }
    publish_facts(gpu_id);
    if level >= 9 {
        unsafe {
            nv_rs_rm_api_lock();
            nv_rs_runtime_park(pci);
            nv_rs_rm_api_unlock();
        }
        // Idempotent if `nv_rs_rmapi_node_gpu_remove` already ended `gpu_id`.
        // Must run outside `nv_rs_rm_api_lock` and under `nv_rs_rmapi_node_lock`
        // to match `nv_rs_rmapi_gpu_remove` and serialize against concurrent RM ioctls.
        unsafe { nv_rs_rmapi_node_lock() };
        end(gpu_id);
        crate::gsp_route::forget_gpu(gpu_id, None);
        unsafe { nv_rs_rmapi_node_unlock() };
    }
    Ok(())
}

/// The GPU goes away (`nv_rs_rmapi_gpu_remove`, under the RM API node's lock): GSP-RM unloads, all state goes.
#[inline(never)]
pub(crate) fn end(gpu_id: u32) {
    for s in SLOTS.iter() {
        if s.gpu_id.load(Ordering::Relaxed) != gpu_id {
            continue;
        }
        if s.state
            .compare_exchange(ACTIVE, ENDING, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let p = s.gpu.swap(ptr::null_mut(), Ordering::AcqRel);
            let mut dma_leaked = false;
            let mut pending_hbm = 0u32;
            let mut pci_raw = ptr::null_mut();
            let mut dsn = 0u64;
            if let Some(mut h) = unsafe { Heap::from_raw(p) } {
                pci_raw = h.get().pci;
                dsn = unsafe { nv_rs_pci_dsn(pci_raw) };
                (dma_leaked, pending_hbm) = h.get().teardown();
                drop(h);
            }
            if !dma_leaked && pending_hbm != 0 && !pci_raw.is_null() {
                // One final direct BAR0 retry before releasing the device; clear quarantine if verified.
                if ga10x_gsp::retry_ga100_hbm_baseline_restore(pci_raw, pending_hbm) {
                    pending_hbm = 0;
                } else {
                    ga10x_gsp::error(
                        pci_raw,
                        b"GA100 HBM baseline restore failed on teardown: hardware reset required (coeff)\0",
                        u64::from(pending_hbm),
                        0,
                        0,
                        0,
                    );
                }
            }
            let quarantine = dma_leaked || pending_hbm != 0;
            // Clear `pci_token` since this `pci` may be freed on removal; retain `dsn` for same-card recovery.
            s.pci_token.store(0, Ordering::Relaxed);
            s.dsn
                .store(if quarantine { dsn } else { 0 }, Ordering::Relaxed);
            s.dma_leaked.store(dma_leaked, Ordering::Relaxed);
            s.pending_hbm_baseline.store(pending_hbm, Ordering::Relaxed);
            s.state.store(
                if quarantine { QUARANTINED } else { FREE },
                Ordering::Release,
            );
            continue;
        }
        // Also retry any previously quarantined HBM-only slot while `pci_token` is still live.
        if !s.dma_leaked.load(Ordering::Acquire)
            && s.pending_hbm_baseline.load(Ordering::Acquire) != 0
            && s.state
                .compare_exchange(QUARANTINED, ENDING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            let pci_raw = s.pci_token.load(Ordering::Acquire) as *mut c_void;
            let pending = s.pending_hbm_baseline.load(Ordering::Acquire);
            if !pci_raw.is_null() && ga10x_gsp::retry_ga100_hbm_baseline_restore(pci_raw, pending) {
                s.pending_hbm_baseline.store(0, Ordering::Relaxed);
                s.pci_token.store(0, Ordering::Relaxed);
                s.dsn.store(0, Ordering::Relaxed);
                s.dma_leaked.store(false, Ordering::Relaxed);
                s.state.store(FREE, Ordering::Release);
            } else {
                if !pci_raw.is_null() {
                    ga10x_gsp::error(
                        pci_raw,
                        b"GA100 HBM baseline restore still failing on removal: hardware reset required (coeff)\0",
                        u64::from(pending),
                        0,
                        0,
                        0,
                    );
                }
                s.pci_token.store(0, Ordering::Relaxed);
                s.state.store(QUARANTINED, Ordering::Release);
            }
        }
    }
}

/// Every GA10x GPU ends (module unload).
pub(crate) fn end_all() {
    for s in SLOTS.iter() {
        if s.state.load(Ordering::Acquire) == ACTIVE {
            end(s.gpu_id.load(Ordering::Relaxed));
        }
    }
}

pub(crate) fn status_to_errno(st: u32) -> i32 {
    if st == 0 {
        0
    } else {
        EREMOTEIO
    }
}
