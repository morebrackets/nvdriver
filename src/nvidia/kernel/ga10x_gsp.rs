//! GA10x (GA102) GSP-RM 580.178.04 on real hardware: the boot and the RPC transport.
//!
//! Boot order (nouveau `ga102_gsp` / `r535_gsp_oneinit`, checked call by call against NVIDIA's open 580.178.04 kernel
//! modules on an RTX 3090): the VBIOS is read through the PROM window and FWSEC located in it; the bootloader, the
//! GSP-RM image (`.fwimage` of `gsp_ga10x.bin` in 2 MiB runs under a radix3 table), the LibOS arguments and the two
//! message queues go to system memory; `GSP_SET_SYSTEM_INFO` and `SET_REGISTRY` are queued; FWSEC-FRTS runs on the
//! GSP falcon and carves WPR2; the GSP core is reset into RISC-V and Booter Load runs on SEC2 with the WPR metadata;
//! GSP-RM then runs the CPU sequencer through us and sends `GSP_INIT_DONE`. Unload: `UNLOADING_GUEST_DRIVER`,
//! FWSEC-SB, Booter Unload, then both falcons are reset before any system memory GSP-RM or the falcons used is freed.
//!
//! Turing (TU102..TU117) takes the same path with the TU102 HALs of 580.178.04 (`kgspBootstrap_TU102` is shared):
//! the falcons reset through their ENGINE register (`kflcnReset_TU102`), FWSEC (`FALCON_UCODE_DESC_V2`) runs on the
//! GSP falcon through the generic bootloader and Booter on SEC2 is written into IMEM / DMEM by the CPU
//! (`kgspExecuteHsFalcon_TU102`), and GSP-RM gets the LibOS2 heap and logs.
//!
//! The parsing and layouts are in `nv_rs_core::gpu::ga10x_gsp`; this file holds the register sequences and the
//! memory. Every caller after boot holds the RM API node's lock (rmapi_node.c), which serializes the RPCs.
use core::ffi::c_void;
use core::ptr::{self, NonNull};

use crate::dma::LinuxDma;
use nv_rs_core::dma::{Backend, Backing, DeviceMapping};
use nv_rs_core::gpu::fsp;
use nv_rs_core::gpu::ga10x_gsp::{self as fw, function, GSP_PAGE};
use nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily;
use nv_rs_core::gpu::gsp_image::GspFirmware;
use nv_rs_core::gpu::gsp_sequencer::Command;

unsafe extern "C" {
    fn nv_rs_pci_read32_irq(pci: *mut c_void, offset: u64, value: *mut u32) -> i32;
    fn nv_rs_pci_write32_irq(pci: *mut c_void, offset: u64, value: u32) -> i32;
    fn nv_rs_pci_bus_master(pci: *mut c_void, enable: bool) -> i32;
    fn nv_rs_pci_widen_dma(pci: *mut c_void, bits: u32) -> i32;
    fn nv_rs_os_busy_us(microseconds: u32);
    fn nv_rs_os_sleep_us(microseconds: u32);
    fn nv_rs_clock_monotonic_ns() -> u64;
    fn nv_rs_clock_store_alloc(bytes: usize) -> *mut c_void;
    fn nv_rs_clock_store_free(pointer: *mut c_void) -> i32;
    fn nv_rs_firmware_request(
        pci: *mut c_void,
        name: *const u8,
        data: *mut *const u8,
        size: *mut usize,
        handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_firmware_release(handle: *mut c_void);
    fn nv_rs_ga10x_note(pci: *mut c_void, what: *const u8, a: u64, b: u64, c: u64, d: u64);
    fn nv_rs_ga10x_error(pci: *mut c_void, what: *const u8, a: u64, b: u64, c: u64, d: u64);
    fn nv_rs_ga10x_text(
        pci: *mut c_void,
        what: *const u8,
        a: u32,
        b: u32,
        c: u32,
        text: *const u8,
        len: u32,
    );
    fn nv_rs_ga10x_cfg_read32(pci: *mut c_void, offset: u32, value: *mut u32) -> i32;
    fn nv_rs_ga10x_cfg_write32(pci: *mut c_void, offset: u32, value: u32) -> i32;
    fn nv_rs_ga10x_pci_info(pci: *mut c_void, info: *mut PciInfo) -> i32;
    fn nv_rs_ga10x_fill_acpi_sysinfo(pci: *mut c_void, sysinfo: *mut u8, len: u32);
    fn nv_rs_unlock_ada_tensor() -> bool;
    fn nv_rs_ada_tensor_unlock_log(gpu_id: u32, status: u8, plm: u32, ss0: u32, ss1: u32);
    fn nv_rs_pci_gpu_id(pci: *mut c_void) -> u32;
    fn nv_rs_rmapi_set_tensor_fp32_rate(gpu_id: u32, rate: u8);
    fn nv_rs_dyn_bar1_p2p() -> bool;
    fn nv_rs_unpriv_profiling() -> bool;
    fn nv_rs_disable_ecc() -> bool;
    fn nv_rs_force_pcie_gen() -> u32;
    fn nv_rs_vram_limit_mb() -> u32;
    fn nv_rs_ga100_hbm_ndiv() -> u32;
    fn nv_rs_ga100_hbm_ndiv_map_copy(out: *mut u8, cap: usize) -> usize;
    fn nv_rs_hbm_clock_arch_log(
        arch_id: u32,
        from_khz: u32,
        to_khz: u32,
        from_ndiv: u32,
        to_ndiv: u32,
        lock_us: u32,
    );
    fn nv_rs_pci_bdf(
        pci: *mut c_void,
        domain: *mut u16,
        bus: *mut u8,
        dev: *mut u8,
        func: *mut u8,
    ) -> bool;
    fn nv_rs_rmapi_engine_events_later();
}

/// Thin `RegisterIo` adapter over the PCI IRQ-safe MMIO helpers for core `gsp_boot` routines.
struct PciRegIo(*mut c_void);

impl nv_rs_core::gpu::registers::RegisterIo for PciRegIo {
    fn read32(&mut self, offset: u32) -> Result<u32, nv_rs_abi::NvStatus> {
        let mut v = 0u32;
        if unsafe { nv_rs_pci_read32_irq(self.0, u64::from(offset), &mut v) } != 0 {
            return Err(nv_rs_abi::NvStatus(0x40));
        }
        Ok(v)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), nv_rs_abi::NvStatus> {
        if unsafe { nv_rs_pci_write32_irq(self.0, u64::from(offset), value) } != 0 {
            return Err(nv_rs_abi::NvStatus(0x40));
        }
        Ok(())
    }
}

pub(crate) const EIO: i32 = -5;
pub(crate) const E2BIG: i32 = -7;
pub(crate) const ENOMEM: i32 = -12;
pub(crate) const EBUSY: i32 = -16;
pub(crate) const ENODEV: i32 = -19;
pub(crate) const EINVAL: i32 = -22;
pub(crate) const ENOSPC: i32 = -28;
pub(crate) const EOPNOTSUPP: i32 = -95;
pub(crate) const ETIMEDOUT: i32 = -110;
pub(crate) const EREMOTEIO: i32 = -121;

const GSP: u32 = 0x11_0000;
const SEC2: u32 = 0x84_0000;
/// falcon2 / RISC-V registers: falcon base + 0x1000.
const RV: u32 = 0x1000;
const GSP_RM_VERSION: &str = "580.178.04";
/// Element framing of this path's RPC transport. `gsprm_load` boots GSP-RM 580.178.04 and checks it, so the
/// transport speaks the 580 legacy element header whatever `gsp_abi` says: that parameter selects the firmware
/// and framing of `gsp_bringup`'s path, not this one.
const RPC_ABI: nv_rs_core::gpu::gsp_rpc::GspAbiVersion =
    nv_rs_core::gpu::gsp_rpc::GspAbiVersion::R580;
const QUEUE_BYTES: u64 = 0x4_0000;
const IMAGE_RUN: u64 = 0x20_0000;
const MAX_IMAGE_RUNS: usize = 48;
const VBIOS_BYTES: usize = 0x10_0000;
const RPC_TIMEOUT_MS: u64 = 10_000;
const INIT_DONE_TIMEOUT_MS: u64 = 15_000;

fn fw_errno(e: fw::Error) -> i32 {
    match e {
        fw::Error::Unsupported => EOPNOTSUPP,
        fw::Error::NotFound => -2,
        _ => EINVAL,
    }
}

/// The facts `GSP_SET_SYSTEM_INFO` and the kernel side need from Linux's PCI device.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct PciInfo {
    pub bar: [u64; 6],
    pub bar_len: [u64; 6],
    pub io_bars: u32,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u8,
    pub flr_supported: u8,
    pub bar0_64b: u8,
    pub behind_bridge: u8,
    pub dev_id: u32,
    pub max_user_va: u64,
    pub page_size: u64,
    pub domain: u32,
    pub link_cap: u32,
    pub is_passthru: u8,
    pub pad2: [u8; 7],
}

// ---- logging: a static message and up to four values ----

pub(crate) fn note(pci: *mut c_void, what: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
    unsafe { nv_rs_ga10x_note(pci, what.as_ptr(), a, b, c, d) };
}

pub(crate) fn error(pci: *mut c_void, what: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
    unsafe { nv_rs_ga10x_error(pci, what.as_ptr(), a, b, c, d) };
}

pub(crate) fn now_ns() -> u64 {
    unsafe { nv_rs_clock_monotonic_ns() }
}

pub(crate) fn sleep_us(us: u32) {
    unsafe { nv_rs_os_sleep_us(us) };
}

pub(crate) fn busy_us(us: u32) {
    unsafe { nv_rs_os_busy_us(us) };
}

/// Busy-polls `cond` for up to `us` microseconds (short waits).
pub(crate) fn poll_busy(us: u64, mut cond: impl FnMut() -> bool) -> bool {
    let end = now_ns() + us * 1000;
    loop {
        if cond() {
            return true;
        }
        if now_ns() > end {
            return cond();
        }
        busy_us(1);
    }
}

/// Sleeping poll for up to `us` microseconds (process context): brief spin for the first 250 us
/// so fast GSP-RM RPCs complete without scheduler sleep latency, then `sleep_us(20)`.
pub(crate) fn poll_sleep(us: u64, mut cond: impl FnMut() -> bool) -> bool {
    let start = now_ns();
    let spin_end = start + 250_000;
    let end = start + us * 1000;
    loop {
        if cond() {
            return true;
        }
        let now = now_ns();
        if now > end {
            return cond();
        }
        if now < spin_end {
            for _ in 0..16 {
                core::hint::spin_loop();
                if cond() {
                    return true;
                }
            }
        } else {
            sleep_us(20);
        }
    }
}

// ---- BAR0 ----

/// BAR0 of a GA10x GPU. The lock-free accessors: every user is serialized by the boot (before the GPU is published)
/// or by the RM API node's lock; the interrupt handler touches only its own interrupt registers.
#[derive(Clone, Copy)]
pub(crate) struct Regs(pub *mut c_void);

impl Regs {
    pub fn rd(&self, a: u32) -> u32 {
        let mut v = u32::MAX;
        unsafe { nv_rs_pci_read32_irq(self.0, u64::from(a), &mut v) };
        v
    }

    pub fn wr(&self, a: u32, v: u32) {
        unsafe { nv_rs_pci_write32_irq(self.0, u64::from(a), v) };
    }

    pub fn mask(&self, a: u32, m: u32, v: u32) -> u32 {
        let o = self.rd(a);
        self.wr(a, (o & !m) | v);
        o
    }
}

// ---- heap ----

/// `bytes` of zeroed kernel memory (kvzalloc), or null.
pub(crate) fn alloc_zeroed(bytes: usize) -> *mut u8 {
    unsafe { nv_rs_clock_store_alloc(bytes) }.cast()
}

pub(crate) fn free(p: *mut u8) {
    if !p.is_null() {
        let _ = unsafe { nv_rs_clock_store_free(p.cast()) };
    }
}

/// Zeroed heap memory for `T` (kvzalloc): kept off the 1 KiB kernel stack frames. `T` must be valid all-zero.
pub(crate) struct Heap<T>(NonNull<T>);

impl<T> Heap<T> {
    /// # Safety
    /// The all-zero bit pattern must be a valid `T`.
    pub unsafe fn zeroed() -> Option<Self> {
        unsafe {
            NonNull::new(nv_rs_clock_store_alloc(core::mem::size_of::<T>()).cast::<T>()).map(Self)
        }
    }

    pub fn get(&mut self) -> &mut T {
        unsafe { self.0.as_mut() }
    }

    pub fn into_raw(self) -> *mut T {
        let p = self.0.as_ptr();
        core::mem::forget(self);
        p
    }

    /// # Safety
    /// `p` came from [`Heap::into_raw`] and is not used again.
    pub unsafe fn from_raw(p: *mut T) -> Option<Self> {
        NonNull::new(p).map(Self)
    }
}

impl<T> Drop for Heap<T> {
    fn drop(&mut self) {
        unsafe {
            ptr::drop_in_place(self.0.as_ptr());
            let _ = nv_rs_clock_store_free(self.0.as_ptr().cast());
        }
    }
}

/// A heap byte buffer.
pub(crate) struct Bytes {
    p: NonNull<u8>,
    len: usize,
}

impl Bytes {
    pub fn zeroed(len: usize) -> Result<Self, i32> {
        let p = unsafe { nv_rs_clock_store_alloc(len) }.cast::<u8>();
        Ok(Self {
            p: NonNull::new(p).ok_or(ENOMEM)?,
            len,
        })
    }

    pub fn get(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.p.as_ptr(), self.len) }
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        let _ = unsafe { nv_rs_clock_store_free(self.p.as_ptr().cast()) };
    }
}

// ---- DMA buffers ----

/// One coherent system-memory buffer of a [`LinuxDma`] context; `live` false = none (valid all-zero).
#[derive(Clone, Copy)]
pub(crate) struct DmaBuf {
    pub backing: Backing,
    pub mapping: DeviceMapping,
    pub live: bool,
}

impl DmaBuf {
    /// Allocates into `self` (no move of the descriptor: large moves lower to `memcpy`).
    #[inline(never)]
    pub fn alloc_into(&mut self, dma: &mut LinuxDma, bytes: u64) -> Result<(), i32> {
        let backing = dma
            .allocate(fw::align_up(bytes, GSP_PAGE), GSP_PAGE)
            .map_err(|e| e.0)?;
        match dma.map(&backing) {
            Ok(mapping) => {
                self.backing = backing;
                self.mapping = mapping;
                self.live = true;
                Ok(())
            }
            Err(e) => {
                let _ = dma.release(&backing);
                Err(e.0)
            }
        }
    }

    pub fn addr(&self) -> u64 {
        self.mapping.address
    }

    pub fn free(&mut self, dma: &mut LinuxDma) {
        if self.live {
            let _ = dma.unmap(&self.backing, &self.mapping);
            let _ = dma.release(&self.backing);
            self.live = false;
        }
    }

    pub fn write(&self, dma: &mut LinuxDma, off: u64, src: &[u8]) -> Result<(), i32> {
        unsafe { dma.write_backing(&self.backing, off, src) }.map_err(|e| e.0)
    }

    pub fn read(&self, dma: &mut LinuxDma, off: u64, dst: &mut [u8]) -> Result<(), i32> {
        unsafe { dma.read_backing(&self.backing, off, dst) }.map_err(|e| e.0)
    }

    pub fn rd32(&self, dma: &LinuxDma, off: u64) -> u32 {
        unsafe { dma.read_shared_word(&self.backing, &self.mapping, off) }.unwrap_or(0)
    }

    pub fn wr32(&self, dma: &LinuxDma, off: u64, v: u32) -> Result<(), i32> {
        unsafe { dma.write_shared_word(&self.backing, &self.mapping, off, v) }.map_err(|e| e.0)
    }
}

/// A heavy-secure ucode ready to run: its image in system memory and where its signatures are.
#[derive(Clone, Copy)]
struct Hs {
    buf: DmaBuf,
    ucode: fw::HsUcode,
    /// Where the signatures are: 1 = the VBIOS copy, 2 = Booter Load, 3 = Booter Unload; 0 = none.
    sig_src: u8,
    sigs_off: u32,
    patched: bool,
}

use nv_rs_core::gpu::gsp_ucode::{
    booters_for, FALCON_BL_CODE_SIZE, FALCON_BL_START_TAG, FALCON_BL_TU102,
};

const HS_NAMES: [&[u8]; 4] = [
    b"booter-load (halted, mbox0, mbox1, falcon)\0",
    b"booter-unload (halted, mbox0, mbox1, falcon)\0",
    b"fwsec-sb (halted, mbox0, mbox1, falcon)\0",
    b"fwsec-frts (halted, mbox0, mbox1, falcon)\0",
];

/// The VBIOS copy as a slice (not tied to a borrow of the state, so DMA writes can follow while it is in use).
fn rom_slice(p: *mut u8) -> &'static [u8] {
    if p.is_null() {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(p, VBIOS_BYTES) }
}

/// Decoded `NV_VGPU_MSG_EVENT_POST_EVENT` (`0x1003`, `rpc_post_event_v17_00`) payload
/// verified against `_kgspRpcDrainEvents` (`0x21c760`) in 580.178.04 `nv-kernel.o_binary`.
///
/// Valid all-zero so it embeds directly inside zero-initialized `Ga10xGsp`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PostedEvent {
    pub client: u32,
    pub event: u32,
    pub notify_index: u32,
    pub data: u32,
    pub info16: u16,
    pub status: u32,
    pub notify_list: bool,
    pub plug_mask: u32,
    pub unplug_mask: u32,
}

const POSTED_EVENT_RING: usize = 256;

/// One GA10x GPU's GSP-RM: boot state, system memory, queues.
pub(crate) struct Ga10xGsp {
    pub pci: *mut c_void,
    pub regs: Regs,
    /// The GSP-RM release booted: the firmware file, its `.fwversion` and the Booters (all-zero = 580.178.04).
    release: nv_rs_core::gpu::gsp_image::GspFwRelease,
    fwsec2: fw::FwsecV2,
    /// `true` when the VBIOS FWSEC descriptor is V2 (Turing, or V2-only GA100 PROMs `#584`).
    fwsec_is_v2: bool,
    /// A Turing boot has started FWSEC-FRTS, or the FSP was sent the boot message: from here on the falcons may hold our
    /// addresses and WPR2 may be ours.
    frts_started: bool,
    dma: LinuxDma,
    dma_open: bool,
    bus_master: bool,
    pub layout: fw::FbLayout,
    wpr: nv_rs_core::gpu::gsp_boot::GspFwWprMeta,
    queues: fw::Queues,
    vb: fw::VbiosFwsec,
    fwsec: fw::Fwsec,
    vbios: *mut u8,
    booter_load: Hs,
    booter_unload: Hs,
    fwsec_sb: Hs,
    frts: Hs,
    boot: DmaBuf,
    boot_code: u32,
    boot_data: u32,
    boot_manifest: u32,
    sig: DmaBuf,
    sig_len: u64,
    radix3: DmaBuf,
    image: [DmaBuf; MAX_IMAGE_RUNS],
    image_len: u64,
    wpr_meta: DmaBuf,
    libos: DmaBuf,
    logs: [DmaBuf; 3],
    rmargs: DmaBuf,
    shm: DmaBuf,
    /// Direct coherent CPU mapping of `shm` for lockless CMDQ/MSGQ polling and element copies.
    /// Cleared in `free_all()` before `self.shm.free(...)`.
    shm_cpu: *mut u8,
    shm_bytes: usize,
    /// Persistent 4 KiB coherent DMA page programmed into `NV_PFB_NISO_FLUSH_SYSMEM_ADDR(_HI)`
    /// (`0x100c10`/`0x100c40`) before GSP launch to prevent strict-IOMMU `IO_PAGE_FAULT`.
    sysmem_flush: DmaBuf,
    /// GB20x: the GSP-FMC image and its `GSP_FMC_BOOT_PARAMS`, both read by the FSP and the GSP at boot.
    fmc: DmaBuf,
    fmc_args: DmaBuf,
    /// One element's worth of scratch, for building and for receiving.
    elem: *mut u8,
    cmdq_seq: u32,
    rpc_seq: u32,
    seq_save: [u32; 8],
    /// (function, sequence) of requests whose replies were not waited for or timed out: dropped when they come.
    stale: [(u32, u32); 8],
    stale_next: usize,
    pub running: bool,
    pub in_lockdown: bool,
    pub last_os_error: u32,
    /// Saved GA100 factory HBM2e `HbmCoeff` when `ga100_hbm_ndiv` tuned the PLL (`0` = untouched).
    ga100_hbm_baseline: u32,
    seq_mismatch: u32,
    pub boot_id: nv_rs_core::gpu::chip_arch::BootId,
    pub fw_family: nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily,
    /// True when `NV_FUSE_STATUS_OPT_DISPLAY` (`0x21c04` Turing / `0x820c04` Ampere+) reports
    /// display fused off (e.g. headless Ada L4, A100, H100, B200).
    pub display_fused_off: bool,
    /// Decoded `EVENT_POST_EVENT` (`0x1003`) FIFO drained by `ga10x_events` / `gsp_route`.
    posted_events: [PostedEvent; POSTED_EVENT_RING],
    posted_head: u16,
    posted_count: u16,
}

impl Ga10xGsp {
    fn new_into(g: &mut Self, pci: *mut c_void) {
        g.pci = pci;
        g.regs = Regs(pci);
    }

    fn note(&self, what: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
        note(self.pci, what, a, b, c, d);
    }

    fn error(&self, what: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
        error(self.pci, what, a, b, c, d);
    }

    fn rd(&self, a: u32) -> u32 {
        self.regs.rd(a)
    }

    fn wr(&self, a: u32, v: u32) {
        self.regs.wr(a, v)
    }

    fn fwr(&self, b: u32, o: u32, v: u32) {
        self.regs.wr(b + o, v)
    }

    fn frd(&self, b: u32, o: u32) -> u32 {
        self.regs.rd(b + o)
    }

    fn fmask(&self, b: u32, o: u32, m: u32, v: u32) {
        self.regs.mask(b + o, m, v);
    }

    // ---- falcon (nouveau nvkm/falcon/{ga102,gm200}.c) ----

    fn flcn_select(&self, b: u32) -> Result<(), i32> {
        if self.frd(b, RV + 0x668) & 0x10 != 0 {
            self.fwr(b, RV + 0x668, 0);
            if !poll_busy(10_000, || self.frd(b, RV + 0x668) & 1 != 0) {
                return Err(ETIMEDOUT);
            }
        }
        Ok(())
    }

    fn flcn_wait_scrub(&self, b: u32) -> Result<(), i32> {
        let _ = self.frd(b, 0x040);
        if !poll_busy(20_000, || self.frd(b, 0x0f4) & 0x1000 == 0) {
            return Err(ETIMEDOUT);
        }
        Ok(())
    }

    fn flcn_reset_eng(&self, b: u32) -> Result<(), i32> {
        let _ = self.frd(b, 0x0f4);
        let _ = poll_busy(150, || self.frd(b, 0x0f4) & 0x8000_0000 != 0);
        self.fmask(b, 0x3c0, 1, 1);
        busy_us(10);
        self.fmask(b, 0x3c0, 1, 0);
        self.flcn_wait_scrub(b)
    }
    #[inline(never)]
    fn flcn_reset(&self, b: u32) -> Result<(), i32> {
        self.flcn_select(b)?;
        self.fmask(b, 0x048, 3, 0);
        self.fwr(b, 0x014, 0xffff_ffff);
        self.flcn_reset_eng(b)?;
        self.flcn_reset_eng(b)?;
        self.flcn_select(b)?;
        self.flcn_wait_scrub(b)?;
        self.fwr(b, 0x084, self.rd(0));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn flcn_dma_wr(
        &self,
        b: u32,
        dma_addr: u64,
        dma_base: u32,
        imem: bool,
        mem_base: u32,
        len: u32,
        sec: bool,
    ) -> Result<(), i32> {
        if len == 0 || len & 255 != 0 {
            return Err(EINVAL);
        }
        let mut cmd = (8u32 - 2) << 8; // 256-byte blocks
        let (mut dst, mut src) = (mem_base, dma_base);
        let mut addr = dma_addr;
        let mut start = 0u32;
        if !imem {
            start = dma_base;
            addr += u64::from(dma_base);
        }
        if imem {
            cmd |= 0x10;
        }
        if sec {
            cmd |= 0x04;
        }
        self.fwr(b, 0x110, (addr >> 8) as u32);
        self.fwr(b, 0x128, ((addr >> 40) as u32) & 0x1ff);
        let mut left = len;
        while left >= 256 {
            self.fwr(b, 0x114, dst);
            self.fwr(b, 0x11c, src - start);
            self.fwr(b, 0x118, cmd);
            if !poll_busy(10_000, || self.frd(b, 0x118) & 2 != 0) {
                return Err(ETIMEDOUT);
            }
            src += 256;
            dst += 256;
            left -= 256;
        }
        Ok(())
    }

    fn turing(&self) -> bool {
        fw::is_turing(self.fw_family)
    }

    // ---- Turing falcons (580.178.04 kernel_falcon_tu102.c, kernel_gsp_falcon_tu102.c, kernel_gsp_booter_tu102.c) ----

    /// `kflcnReset_TU102`: `k{gsp,sec2}ResetHw_TU102` sets and clears `NV_P{GSP,SEC}_FALCON_ENGINE_RESET` with 10 reads
    /// after each write, `kflcnWaitForResetToFinish_TU102` waits for DMACTL's DMEM / IMEM scrubbing, and
    /// `FALCON_RM` gets `PMC_BOOT_0`. Turing has no core select: this is also `kflcnResetIntoRiscv_TU102`.
    #[inline(never)]
    fn tu_reset(&self, b: u32) -> Result<(), i32> {
        for v in [1, 0] {
            self.fmask(b, 0x3c0, 1, v);
            for _ in 0..10 {
                let _ = self.frd(b, 0x3c0);
            }
        }
        if !poll_busy(20_000, || self.frd(b, 0x10c) & 6 == 0) {
            return Err(ETIMEDOUT);
        }
        self.fwr(b, 0x084, self.rd(0));
        Ok(())
    }

    /// `kflcnReset_HAL` of this GPU.
    fn reset(&self, b: u32) -> Result<(), i32> {
        if self.turing() {
            self.tu_reset(b)
        } else {
            self.flcn_reset(b)
        }
    }

    /// `kflcnDisableCtxReq_TU102`: `FBIF_CTL.ALLOW_PHYS_NO_CTX`, `DMACTL` 0.
    fn disable_ctx_req(&self, b: u32) {
        self.fmask(b, 0x624, 0x80, 0x80);
        self.fwr(b, 0x10c, 0);
    }

    /// `s_imemCopyTo_TU102`: `src` into IMEM at `dst` through port 0 (auto-increment), each 256-byte block tagged from
    /// `tag >> 8` on.
    fn pio_imem(&self, b: u32, dst: u32, src: &[u8], secure: bool, tag: u32) -> Result<(), i32> {
        if dst & 0xff != 0 || src.len() & 3 != 0 {
            return Err(EINVAL);
        }
        self.fwr(b, 0x180, (dst & 0xfffc) | 1 << 24 | u32::from(secure) << 28);
        let mut tag = tag >> 8;
        for (i, w) in src.chunks_exact(4).enumerate() {
            if i & 63 == 0 {
                self.fwr(b, 0x188, tag & 0xffff);
                tag += 1;
            }
            self.fwr(b, 0x184, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        }
        Ok(())
    }

    /// `s_dmemCopyTo_TU102`: `src` into DMEM at `dst` through port 0 (auto-increment).
    fn pio_dmem(&self, b: u32, dst: u32, src: &[u8]) -> Result<(), i32> {
        if dst & 3 != 0 || src.len() & 3 != 0 {
            return Err(EINVAL);
        }
        self.fwr(b, 0x1c0, (dst & 0xfffc) | 1 << 24);
        for w in src.chunks_exact(4) {
            self.fwr(b, 0x1c4, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        }
        Ok(())
    }

    /// The end of `kgspExecuteHsFalcon_TU102`: the mailboxes if given, `kflcnStartCpu_TU102`, then wait for HALTED.
    #[inline(never)]
    fn tu_start(&self, b: u32, which: u8, mbox: Option<(u32, u32)>) -> Result<(u32, u32), i32> {
        if let Some((m0, m1)) = mbox {
            self.fwr(b, 0x040, m0);
            self.fwr(b, 0x044, m1);
        }
        if self.frd(b, 0x100) & 0x40 != 0 {
            self.fwr(b, 0x130, 2);
        } else {
            self.fwr(b, 0x100, 2);
        }
        let halted = poll_sleep(2_000_000, || self.frd(b, 0x100) & 0x10 != 0);
        let (m0, m1) = (self.frd(b, 0x040), self.frd(b, 0x044));
        self.note(
            HS_NAMES[usize::from(which.min(3))],
            u64::from(halted),
            u64::from(m0),
            u64::from(m1),
            u64::from(b),
        );
        if !halted {
            return Err(ETIMEDOUT);
        }
        Ok((m0, m1))
    }

    /// Booter Load (`which` 0) or Unload (1) on SEC2 (`kgspExecuteBooterLoad_TU102`,
    /// `kgspExecuteBooterUnloadIfNeeded_TU102`): SEC2 reset, the image with its signature in place
    /// (`s_patchBooterUcodeSignature`; the SEC2 fuse version reads 0 on Turing), then `s_prepareHsFalconDirect`:
    /// non-secure code at IMEM 0, secure code after it, data at DMEM 0, BOOTVEC 0.
    #[inline(never)]
    fn tu_booter(&mut self, which: u8, mbox0: u32, mbox1: u32) -> Result<(u32, u32), i32> {
        let (load, unload) = booters_for(self.fw_family, self.release).ok_or(EOPNOTSUPP)?;
        let blob = if which == 1 { unload } else { load };
        let bt = fw::parse_booter(blob).map_err(fw_errno)?;
        let u = bt.ucode;
        let len = u.image_len as usize;
        if len > fw::MAX_ELEMENT_BYTES {
            return Err(E2BIG);
        }
        let img = unsafe { core::slice::from_raw_parts_mut(self.elem, len) };
        fw::copy(
            img,
            fw::span(blob, bt.data_off as usize, len).map_err(fw_errno)?,
        );
        let idx = u.signature_index(0).map_err(fw_errno)?;
        let sig = fw::span(
            blob,
            (bt.sigs_off + idx * u.sig_size) as usize,
            u.sig_size as usize,
        )
        .map_err(fw_errno)?;
        fw::copy(
            fw::span_mut(img, u.sig_base_img as usize, sig.len()).map_err(fw_errno)?,
            sig,
        );
        let part = |o: u32, n: u32| fw::span(img, o as usize, n as usize).map_err(fw_errno);
        self.tu_reset(SEC2)?;
        self.disable_ctx_req(SEC2);
        self.pio_imem(SEC2, 0, part(bt.ns_off, bt.ns_size)?, false, bt.ns_off)?;
        let sec_at = fw::align_up(u64::from(bt.ns_size), 256) as u32;
        let sec = part(u.imem_base_img, u.imem_size)?;
        self.pio_imem(SEC2, sec_at, sec, true, u.imem_base_img)?;
        self.pio_dmem(SEC2, 0, part(u.dmem_base_img, u.dmem_size)?)?;
        self.fwr(SEC2, 0x104, 0);
        self.tu_start(SEC2, which, Some((mbox0, mbox1)))
    }

    /// FWSEC (`which` 2 SB, 3 FRTS) on the GSP falcon through the generic bootloader (`kgspExecuteFwsec_TU102`,
    /// `s_prepareHsFalconWithLoader`): GSP reset, its DMEM descriptor at DMEM 0, FBIF aperture `ctxDma` on coherent
    /// system memory, the bootloader's code at the top of IMEM, BOOTVEC at its start tag; no mailboxes.
    #[inline(never)]
    fn tu_fwsec(&mut self, which: u8) -> Result<(u32, u32), i32> {
        let f = self.fwsec2;
        let code = self.hs(which).buf.addr();
        let mut desc = [0u8; fw::BL_DMEM_DESC_BYTES];
        fw::write_bl_dmem_desc(&mut desc, code, code + u64::from(f.code_bytes()), &f)
            .map_err(fw_errno)?;
        self.tu_reset(GSP)?;
        self.disable_ctx_req(GSP);
        // FBIF_TRANSCFG(ctxDma): TARGET COHERENT_SYSMEM, MEM_TYPE PHYSICAL
        self.fmask(GSP, 0x600 + 4 * fw::BL_CTX_DMA, 0x7, 0x5);
        self.pio_dmem(GSP, 0, &desc)?;
        let blocks = self.frd(GSP, 0x108) & 0x1ff;
        let dst = blocks
            .checked_sub(FALCON_BL_CODE_SIZE / 256)
            .ok_or(EINVAL)?
            << 8;
        let tag = FALCON_BL_START_TAG << 8;
        let bl = &FALCON_BL_TU102[..FALCON_BL_CODE_SIZE as usize];
        self.pio_imem(GSP, dst, bl, false, tag)?;
        self.fwr(GSP, 0x104, tag);
        self.tu_start(GSP, which, None)
    }

    /// Picks the signature for this card's fuses and writes it into the image (once).
    #[inline(never)]
    fn hs_patch(&mut self, which: u8) -> Result<(), i32> {
        let (patched, sig_src, sigs_off) = {
            let h = self.hs(which);
            (h.patched, h.sig_src, h.sigs_off)
        };
        if patched {
            return Ok(());
        }
        let u = self.hs(which).ucode;
        let reg = u.fuse_register().map_err(fw_errno)?;
        let fuse = self.rd(reg);
        let idx = u.signature_index(fuse).map_err(|e| {
            self.error(
                b"ucode signature: no match for the fuses (fuse register, value, versions)\0",
                u64::from(reg),
                u64::from(fuse),
                u64::from(u.fuse_ver),
                0,
            );
            fw_errno(e)
        })?;
        let size = u.sig_size as usize;
        let at = sigs_off as usize + idx as usize * size;
        let booters = booters_for(self.fw_family, self.release);
        let src: &[u8] = match (sig_src, booters) {
            (1, _) => rom_slice(self.vbios),
            (2, Some((load, _))) => load,
            (3, Some((_, unload))) => unload,
            _ => return Err(EINVAL),
        };
        let sig = fw::span(src, at, size).map_err(fw_errno)?;
        let (backing, mapping) = {
            let h = self.hs(which);
            (h.buf.backing, h.buf.mapping)
        };
        let buf = DmaBuf {
            backing,
            mapping,
            live: true,
        };
        buf.write(&mut self.dma, u64::from(u.sig_base_img), sig)?;
        self.note(
            b"ucode signature patched (engine, ucode, index of count)\0",
            u64::from(u.engine_id),
            u64::from(u.ucode_id),
            u64::from(idx),
            u64::from(u.sig_count),
        );
        self.hs(which).patched = true;
        Ok(())
    }

    fn hs(&mut self, which: u8) -> &mut Hs {
        match which {
            0 => &mut self.booter_load,
            1 => &mut self.booter_unload,
            2 => &mut self.fwsec_sb,
            _ => &mut self.frts,
        }
    }

    /// Loads and runs a heavy-secure ucode on falcon `b` (nouveau `nvkm_falcon_fw_boot`, `ga102_flcn_fw_{load,boot}`).
    /// Returns the mailboxes after it halted.
    #[inline(never)]
    fn hs_run(
        &mut self,
        b: u32,
        which: u8,
        mbox0: u32,
        mbox1: Option<u32>,
    ) -> Result<(u32, u32), i32> {
        let u = self.hs(which).ucode;
        let addr = self.hs(which).buf.addr();
        let name = usize::from(which.min(3));
        self.flcn_reset(b)?;
        self.fmask(b, 0x624, 0x80, 0x80);
        self.fwr(b, 0x10c, 0);
        self.fmask(b, 0x600, 0x10007, (1 << 2) | 1);
        self.flcn_dma_wr(
            b,
            addr,
            u.imem_base_img,
            true,
            u.imem_base,
            u.imem_size,
            true,
        )?;
        self.flcn_dma_wr(
            b,
            addr,
            u.dmem_base_img,
            false,
            u.dmem_base,
            u.dmem_size,
            false,
        )?;
        self.fwr(b, RV + 0x210, u.dmem_sign);
        self.fwr(b, RV + 0x19c, u.engine_id);
        self.fwr(b, RV + 0x198, u.ucode_id);
        self.fwr(b, RV + 0x180, 1);
        self.fwr(b, 0x040, mbox0);
        if let Some(m1) = mbox1 {
            self.fwr(b, 0x044, m1);
        }
        self.fwr(b, 0x104, u.boot_addr);
        self.fwr(b, 0x100, 2);
        let halted = poll_sleep(2_000_000, || self.frd(b, 0x100) & 0x10 != 0);
        let (m0, m1) = (self.frd(b, 0x040), self.frd(b, 0x044));
        self.note(
            HS_NAMES[name],
            u64::from(halted),
            u64::from(m0),
            u64::from(m1),
            u64::from(b),
        );
        if !halted {
            return Err(ETIMEDOUT);
        }
        Ok((m0, m1))
    }
    #[inline(never)]
    fn run(
        &mut self,
        which: u8,
        b: u32,
        mbox0: u32,
        mbox1: Option<u32>,
    ) -> Result<(u32, u32), i32> {
        if self.turing() {
            return if which < 2 {
                self.tu_booter(which, mbox0, mbox1.unwrap_or(0))
            } else {
                self.tu_fwsec(which)
            };
        }
        if which >= 2 && self.fwsec_is_v2 {
            return self.tu_fwsec(which);
        }
        self.hs_patch(which)?;
        self.hs_run(b, which, mbox0, mbox1)
    }

    // ---- VBIOS and FWSEC ----
    #[inline(never)]
    fn vbios_load(&mut self) -> Result<(), i32> {
        let p = unsafe { nv_rs_clock_store_alloc(VBIOS_BYTES) }.cast::<u8>();
        if p.is_null() {
            return Err(ENOMEM);
        }
        self.vbios = p;
        let mut c50 = 0u32;
        unsafe { nv_rs_ga10x_cfg_read32(self.pci, 0x50, &mut c50) };
        if c50 & 1 != 0 {
            unsafe { nv_rs_ga10x_cfg_write32(self.pci, 0x50, c50 & !1) }; // PROM readable (ROM shadow off)
        }
        let rom = unsafe { core::slice::from_raw_parts_mut(p, VBIOS_BYTES) };
        // An "NVGI"-wrapped PROM (A100 PCIe) has its PCI ROM image later: copy from there, zero the tail, and never
        // read past the PROM window.
        let base = fw::pci_rom_offset(|o| self.rd(0x30_0000 + o as u32), VBIOS_BYTES);
        for b in &mut rom[VBIOS_BYTES - base..] {
            unsafe { ptr::write_volatile(b, 0) }; // volatile: no memset call in the module
        }
        let mut i = 0usize;
        while i < VBIOS_BYTES - base {
            let v = self.rd(0x30_0000 + (base + i) as u32).to_le_bytes();
            rom[i] = v[0];
            rom[i + 1] = v[1];
            rom[i + 2] = v[2];
            rom[i + 3] = v[3];
            i += 4;
        }
        if c50 & 1 != 0 {
            unsafe { nv_rs_ga10x_cfg_write32(self.pci, 0x50, c50) };
        }
        let rom: &[u8] = rom;
        let (vb, is_v2) = fw::find_fwsec_for_family(rom, self.fw_family).map_err(|e| {
            self.error(
                b"VBIOS: no FWSEC (error)\0",
                e as u64,
                u64::from(fw::rd16(rom, 0).unwrap_or(0)),
                0,
                0,
            );
            fw_errno(e)
        })?;
        self.vb = vb;
        self.fwsec_is_v2 = is_v2;
        if self.fwsec_is_v2 {
            self.fwsec2 = fw::parse_fwsec_v2(rom, &self.vb).map_err(|e| {
                self.error(
                    b"VBIOS: FWSEC V2 descriptor refused (error, desc)\0",
                    e as u64,
                    u64::from(self.vb.desc),
                    0,
                    0,
                );
                fw_errno(e)
            })?;
            self.note(
                b"VBIOS: image0, image 0xe0 at, FWSEC V2 desc, IMEM bytes\0",
                u64::from(self.vb.image0_size),
                u64::from(self.vb.imaged_addr),
                u64::from(self.vb.desc),
                u64::from(self.fwsec2.imem_size),
            );
            return Ok(());
        }
        self.fwsec = fw::parse_fwsec(rom, &self.vb).map_err(|e| {
            self.error(
                b"VBIOS: FWSEC descriptor refused (error, desc)\0",
                e as u64,
                u64::from(self.vb.desc),
                0,
                0,
            );
            fw_errno(e)
        })?;
        self.note(
            b"VBIOS: image0, image 0xe0 at, FWSEC desc, ucode id\0",
            u64::from(self.vb.image0_size),
            u64::from(self.vb.imaged_addr),
            u64::from(self.vb.desc),
            u64::from(self.fwsec.ucode.ucode_id),
        );
        Ok(())
    }

    /// FWSEC from the VBIOS with its DMEM patched for `cmd`, in a new system-memory image, into slot `which`
    /// (2 = FWSEC-SB, 3 = FWSEC-FRTS).
    #[inline(never)]
    fn fwsec_build(&mut self, cmd: u32, which: u8) -> Result<(), i32> {
        let (rom_image, rom_image_len, interface, rom_sigs) = (
            self.fwsec.rom_image,
            self.fwsec.rom_image_len,
            self.fwsec.interface,
            self.fwsec.rom_sigs,
        );
        let u = self.fwsec.ucode;
        {
            let (h, dma) = self.hs_and_dma(which);
            h.patched = false;
            h.sig_src = 1;
            h.sigs_off = rom_sigs;
            h.ucode = u;
            h.buf.alloc_into(dma, u64::from(u.image_len))?;
        }
        let r = (|| -> Result<(), i32> {
            let rom = rom_slice(self.vbios);
            let image =
                fw::span(rom, rom_image as usize, rom_image_len as usize).map_err(fw_errno)?;
            let dmem_len = (rom_image_len - u.imem_size) as usize;
            if dmem_len > fw::MAX_ELEMENT_BYTES {
                return Err(E2BIG);
            }
            let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
            let dmem = &mut elem[..dmem_len];
            fw::copy(dmem, &image[u.imem_size as usize..]);
            let cmd_off = fw::patch_fwsec_dmem(dmem, interface, cmd, self.layout.frts_addr)
                .map_err(|e| {
                    self.error(
                        b"FWSEC: DMEM mapper refused (error, command)\0",
                        e as u64,
                        u64::from(cmd),
                        0,
                        0,
                    );
                    fw_errno(e)
                })?;
            let (h, dma) = self.hs_and_dma(which);
            h.buf.write(dma, 0, &image[..u.imem_size as usize])?;
            h.buf.write(dma, u64::from(u.dmem_base_img), dmem)?;
            self.note(
                b"FWSEC built (command, cmd buffer at DMEM, IMEM, DMEM)\0",
                u64::from(cmd),
                u64::from(cmd_off),
                u64::from(u.imem_size),
                dmem_len as u64,
            );
            Ok(())
        })();
        if r.is_err() {
            let (h, dma) = self.hs_and_dma(which);
            h.buf.free(dma);
        }
        r
    }

    /// Turing FWSEC from the VBIOS in a new system-memory buffer for slot `which` (2 SB, 3 FRTS): the code
    /// (`codeSizeAligned` bytes, image at `imemNsPa`), then the data (`dataSizeAligned`, image at `dmemPa`) with its DMEM
    /// mapper patched for `cmd` (`s_vbiosFillFlcnUcodeFromDescV2`, `s_prepareForFwsec_TU102`).
    #[inline(never)]
    fn fwsec2_build(&mut self, cmd: u32, which: u8) -> Result<(), i32> {
        let f = self.fwsec2;
        let (code_len, data_len) = (f.code_bytes() as usize, f.data_bytes() as usize);
        if data_len > fw::MAX_ELEMENT_BYTES {
            return Err(E2BIG);
        }
        {
            let (h, dma) = self.hs_and_dma(which);
            h.patched = true;
            h.sig_src = 0;
            h.buf.alloc_into(dma, (code_len + data_len) as u64)?;
        }
        let r = (|| -> Result<(), i32> {
            let rom = rom_slice(self.vbios);
            let code =
                fw::span(rom, f.rom_code as usize, f.imem_size as usize).map_err(fw_errno)?;
            let data =
                fw::span(rom, f.rom_data as usize, f.dmem_size as usize).map_err(fw_errno)?;
            let dbuf = unsafe { core::slice::from_raw_parts_mut(self.elem, data_len) };
            fw::zero(dbuf);
            fw::copy(&mut dbuf[f.dmem_pa as usize..], data);
            let frts_addr = self.layout.frts_addr;
            let dmem_start = f.dmem_pa as usize;
            let dmem = &mut dbuf[dmem_start..dmem_start + f.dmem_size as usize];
            let cmd_off = fw::patch_fwsec_dmem(dmem, f.interface, cmd, frts_addr).map_err(|e| {
                self.error(
                    b"FWSEC: DMEM mapper refused (error, command)\0",
                    e as u64,
                    u64::from(cmd),
                    0,
                    0,
                );
                fw_errno(e)
            })?;
            let (h, dma) = self.hs_and_dma(which);
            h.buf.write(dma, u64::from(f.imem_ns_pa), code)?;
            h.buf.write(dma, code_len as u64, dbuf)?;
            self.note(
                b"FWSEC built (command, cmd buffer at DMEM, IMEM, DMEM)\0",
                u64::from(cmd),
                u64::from(cmd_off),
                u64::from(f.imem_size),
                u64::from(f.dmem_size),
            );
            Ok(())
        })();
        if r.is_err() {
            let (h, dma) = self.hs_and_dma(which);
            h.buf.free(dma);
        }
        r
    }

    /// Booter Load (slot 0) or Unload (slot 1) in a new system-memory image.
    /// Uses bundled GA102 images for `Ga10x`, and loads per-family firmware via
    /// `request_firmware` (patching its fuse signature immediately) for Turing, GA100, and Ada.
    #[inline(never)]
    fn booter_build(&mut self, which: u8) -> Result<(), i32> {
        use nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily;
        if self.fw_family == GspFirmwareChipFamily::Ga10x {
            let (load, unload) = booters_for(self.fw_family, self.release).ok_or(EOPNOTSUPP)?;
            let blob = if which == 1 { unload } else { load };
            return self.booter_build_from_blob(which, blob, false);
        }
        let (load_name, unload_name) =
            nv_rs_core::gpu::gsp_ucode::booter_firmware_names(self.fw_family).ok_or(EOPNOTSUPP)?;
        let path = if which == 1 { unload_name } else { load_name };
        let (data, size, handle) = self.request_fw_path(path)?;
        let blob = unsafe { core::slice::from_raw_parts(data, size) };
        let res = self.booter_build_from_blob(which, blob, true);
        unsafe { nv_rs_firmware_release(handle) };
        res
    }

    #[inline(never)]
    fn request_fw_path(&mut self, path: &str) -> Result<(*const u8, usize, *mut c_void), i32> {
        let raw = path.as_bytes();
        if raw.is_empty() || raw.len() >= 96 {
            return Err(EINVAL);
        }
        let mut buf = core::mem::MaybeUninit::<[u8; 96]>::uninit();
        let dst = buf.as_mut_ptr().cast::<u8>();
        for (i, &b) in raw.iter().enumerate() {
            unsafe { ptr::write_volatile(dst.add(i), b) };
        }
        unsafe { ptr::write_volatile(dst.add(raw.len()), 0) };
        let (mut data, mut size, mut handle) = (ptr::null(), 0usize, ptr::null_mut());
        let rc = unsafe {
            nv_rs_firmware_request(
                self.pci,
                dst.cast_const(),
                &mut data,
                &mut size,
                &mut handle,
            )
        };
        if rc != 0 || data.is_null() {
            if !handle.is_null() {
                unsafe { nv_rs_firmware_release(handle) };
            }
            return Err(if rc != 0 { rc } else { EIO });
        }
        Ok((data, size, handle))
    }

    #[inline(never)]
    fn booter_build_from_blob(
        &mut self,
        which: u8,
        blob: &[u8],
        patch_now: bool,
    ) -> Result<(), i32> {
        let b = fw::parse_booter(blob).map_err(fw_errno)?;
        let data =
            fw::span(blob, b.data_off as usize, b.ucode.image_len as usize).map_err(fw_errno)?;
        let (h, dma) = self.hs_and_dma(which);
        h.patched = false;
        h.sig_src = if which == 1 { 3 } else { 2 };
        h.sigs_off = b.sigs_off;
        h.ucode = b.ucode;
        h.buf.alloc_into(dma, u64::from(b.ucode.image_len))?;
        if let Err(e) = h.buf.write(dma, 0, data) {
            h.buf.free(dma);
            return Err(e);
        }
        if patch_now {
            let u = b.ucode;
            let reg = u.fuse_register().map_err(fw_errno)?;
            let fuse = self.rd(reg);
            let idx = u.signature_index(fuse).map_err(fw_errno)?;
            let size = u.sig_size as usize;
            let at = b.sigs_off as usize + idx as usize * size;
            let sig = fw::span(blob, at, size).map_err(fw_errno)?;
            let (h, dma) = self.hs_and_dma(which);
            h.buf.write(dma, u64::from(u.sig_base_img), sig)?;
            h.patched = true;
        }
        Ok(())
    }

    /// A ucode slot and the DMA context, borrowed together.
    fn hs_and_dma(&mut self, which: u8) -> (&mut Hs, &mut LinuxDma) {
        let h = match which {
            0 => &mut self.booter_load,
            1 => &mut self.booter_unload,
            2 => &mut self.fwsec_sb,
            _ => &mut self.frts,
        };
        (h, &mut self.dma)
    }

    // ---- GSP-RM image, bootloader, LibOS, queues ----
    #[inline(never)]
    fn bootloader_load(&mut self) -> Result<(), i32> {
        if let Some(u) = nv_rs_core::gpu::gsp_ucode::bootloader_for(self.fw_family) {
            self.boot.alloc_into(&mut self.dma, u.image.len() as u64)?;
            self.boot.write(&mut self.dma, 0, u.image)?;
            self.boot_code = u.code_offset;
            self.boot_data = u.data_offset;
            self.boot_manifest = u.manifest_offset;
            return Ok(());
        }
        let path = nv_rs_core::gpu::gsp_ucode::bootloader_firmware_name(self.fw_family);
        let (data, size, handle) = self.request_fw_path(path)?;
        let bytes = unsafe { core::slice::from_raw_parts(data, size) };
        let res = (|| {
            let (img, code_off, data_off, manifest_off) =
                fw::parse_riscv_bootloader(bytes).map_err(fw_errno)?;
            self.boot.alloc_into(&mut self.dma, img.len() as u64)?;
            self.boot.write(&mut self.dma, 0, img)?;
            self.boot_code = code_off;
            self.boot_data = data_off;
            self.boot_manifest = manifest_off;
            Ok(())
        })();
        unsafe { nv_rs_firmware_release(handle) };
        res
    }
    #[inline(never)]
    fn gsprm_load(&mut self) -> Result<(), i32> {
        use nv_rs_core::gpu::gsp_image;
        // `ga10x_gsp.rs` speaks the 580 XOR-framed RPC protocol (`GspSystemInfo` 0x3a8, `GspStaticConfigInfo`
        // 0x700), shared by 580.178.04 and 580.196.07, so request that release's firmware for `self.fw_family`
        // directly (never cross-loading `gsp_ga10x.bin` on Turing/GA100/Hopper/Blackwell or R620).
        let mut active_release = self.release;
        let Some(name) =
            gsp_image::firmware_filename_cstr_for_release(self.fw_family, active_release)
        else {
            self.error(
                b"gsp firmware: no image of this release for the family\0",
                0,
                0,
                0,
                0,
            );
            return Err(EOPNOTSUPP);
        };
        let (mut data, mut size, mut handle) = (ptr::null(), 0usize, ptr::null_mut());
        let mut rc = unsafe {
            nv_rs_firmware_request(self.pci, name.as_ptr(), &mut data, &mut size, &mut handle)
        };
        if (rc != 0 || data.is_null())
            && active_release != gsp_image::GspFwRelease::V580_178_04
        {
            if !handle.is_null() {
                unsafe { nv_rs_firmware_release(handle) };
                handle = ptr::null_mut();
            }
            data = ptr::null();
            size = 0;
            if let Some(fb_name) = gsp_image::firmware_filename_cstr_for_release(
                self.fw_family,
                gsp_image::GspFwRelease::V580_178_04,
            ) {
                let fb_rc = unsafe {
                    nv_rs_firmware_request(
                        self.pci,
                        fb_name.as_ptr(),
                        &mut data,
                        &mut size,
                        &mut handle,
                    )
                };
                if fb_rc == 0 && !data.is_null() {
                    active_release = gsp_image::GspFwRelease::V580_178_04;
                    self.release = active_release;
                    rc = 0;
                    // On GA10x, `prepare_vbios()` already built bundled booter load/unload
                    // images for the initial release; rebuild both so booter binaries and
                    // signatures stay paired with the fallback 580.178.04 release.
                    if self.fw_family
                        == nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily::Ga10x
                    {
                        self.booter_load.buf.free(&mut self.dma);
                        self.booter_load.patched = false;
                        self.booter_unload.buf.free(&mut self.dma);
                        self.booter_unload.patched = false;
                        if let Err(e) = self.booter_build(0).and_then(|_| self.booter_build(1)) {
                            unsafe { nv_rs_firmware_release(handle) };
                            return Err(e);
                        }
                    }
                }
            }
        }
        if rc != 0 || data.is_null() {
            let err = if rc != 0 { rc } else { EIO };
            self.error(b"gsp firmware: request_firmware\0", err as u64, 0, 0, 0);
            if !handle.is_null() {
                unsafe { nv_rs_firmware_release(handle) };
            }
            return Err(err);
        }
        let r = self.gsprm_copy(unsafe { core::slice::from_raw_parts(data, size) });
        unsafe { nv_rs_firmware_release(handle) };
        r
    }
    #[inline(never)]
    fn gsprm_copy(&mut self, file: &[u8]) -> Result<(), i32> {
        let elf = GspFirmware::parse(file).map_err(|_| EINVAL)?;
        if !elf.validate_version(self.release.fw_version()) {
            self.error(
                b"gsp firmware: .fwversion is not the release booted\0",
                0,
                0,
                0,
                0,
            );
            return Err(EINVAL);
        }
        let image = elf.fwimage().ok_or(EINVAL)?;
        let profile = self.boot_id.profile().ok_or(EOPNOTSUPP)?;
        let sig = elf.signature_for(&profile, false).ok_or(EINVAL)?;
        let r3 = fw::Radix3::new(image.len() as u64).map_err(fw_errno)?;
        let runs = (image.len() as u64).div_ceil(IMAGE_RUN) as usize;
        if runs > MAX_IMAGE_RUNS {
            return Err(E2BIG);
        }
        self.radix3.alloc_into(&mut self.dma, r3.table_bytes())?;
        let table_dma = self.radix3.addr();
        {
            let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
            let upper = &mut elem[..2 * GSP_PAGE as usize];
            fw::zero(upper);
            r3.write_upper(upper, table_dma).map_err(fw_errno)?;
            self.radix3.write(&mut self.dma, 0, upper)?;
        }
        // the image in 2 MiB runs; each run's pages into level 2 (one table page at a time)
        let mut page = 0u64;
        for run in 0..runs {
            let off = run as u64 * IMAGE_RUN;
            let len = (image.len() as u64 - off).min(IMAGE_RUN);
            self.image[run].alloc_into(&mut self.dma, len)?;
            let chunk = &image[off as usize..(off + len) as usize];
            self.image[run].write(&mut self.dma, 0, chunk)?;
            let base = self.image[run].addr();
            let pages = len.div_ceil(GSP_PAGE);
            let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
            let ptes = &mut elem[..(pages * 8) as usize];
            for i in 0..pages {
                fw::wr64(ptes, (i * 8) as usize, base + i * GSP_PAGE).map_err(fw_errno)?;
            }
            self.radix3.write(&mut self.dma, r3.l2_entry(page), ptes)?;
            page += pages;
        }
        self.image_len = image.len() as u64;
        self.sig_len = fw::align_up(sig.len() as u64, 256);
        self.sig.alloc_into(&mut self.dma, self.sig_len)?;
        self.sig.write(&mut self.dma, 0, sig)?;
        self.note(
            b"gsp_ga10x.bin: .fwimage bytes, pages, runs, signature bytes\0",
            self.image_len,
            page,
            runs as u64,
            sig.len() as u64,
        );
        Ok(())
    }
    #[inline(never)]
    fn libos_init(&mut self) -> Result<(), i32> {
        self.libos.alloc_into(&mut self.dma, GSP_PAGE)?;
        // kgspSetupLibosInitArgs: the logs of the LibOS version (`nv_firmware_get_task_log_infos`: LOGINTR is
        // LibOS3 only), then RMARGS
        let names: &[&[u8]] = if self.turing() {
            &[b"LOGINIT", b"LOGRM"]
        } else {
            &[b"LOGINIT", b"LOGINTR", b"LOGRM"]
        };
        let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
        let args = &mut elem[..GSP_PAGE as usize];
        fw::zero(args);
        for (i, name) in names.iter().enumerate() {
            self.logs[i].alloc_into(&mut self.dma, fw::LIBOS_LOG_BYTES)?;
            let log_dma = self.logs[i].addr();
            fw::write_libos_arg(args, i, fw::libos_id8(name), log_dma, fw::LIBOS_LOG_BYTES)
                .map_err(fw_errno)?;
            let ptes = unsafe {
                core::slice::from_raw_parts_mut(
                    self.elem.add(GSP_PAGE as usize),
                    (fw::LIBOS_LOG_BYTES / GSP_PAGE * 8 + 8) as usize,
                )
            };
            fw::zero(ptes);
            fw::write_log_ptes(ptes, log_dma, fw::LIBOS_LOG_BYTES).map_err(fw_errno)?;
            self.logs[i].write(&mut self.dma, 0, ptes)?;
        }
        self.queues = fw::Queues::new(QUEUE_BYTES);
        self.shm
            .alloc_into(&mut self.dma, self.queues.total_bytes())?;
        if let Ok((cpu, bytes)) = unsafe {
            self.dma
                .shared_cpu_ptr(&self.shm.backing, &self.shm.mapping)
        } {
            self.shm_cpu = cpu;
            self.shm_bytes = bytes;
        }
        self.rmargs.alloc_into(&mut self.dma, GSP_PAGE)?;
        fw::write_libos_arg(
            args,
            names.len(),
            fw::libos_id8(b"RMARGS"),
            self.rmargs.addr(),
            GSP_PAGE,
        )
        .map_err(fw_errno)?;
        self.libos.write(&mut self.dma, 0, args)?;
        // the PTE array and the command queue header (the first 2 pages of the shared memory)
        let q = self.queues;
        let head = &mut elem[..(q.cmdq + GSP_PAGE) as usize];
        fw::zero(head);
        let shm_dma = self.shm.addr();
        q.write_headers(head, shm_dma).map_err(fw_errno)?;
        self.shm.write(&mut self.dma, 0, head)?;
        let rm = &mut elem[..GSP_PAGE as usize];
        fw::zero(rm);
        q.write_rm_args(rm, shm_dma).map_err(fw_errno)?;
        self.rmargs.write(&mut self.dma, 0, rm)?;
        self.note(
            b"LibOS args, queues (dma, PTEs, entries)\0",
            self.libos.addr(),
            shm_dma,
            q.ptes,
            u64::from(q.count),
        );
        Ok(())
    }

    // ---- RPC transport (nouveau r535/rpc.c) ----

    #[inline]
    fn shm_rd32(&self, off: u64) -> u32 {
        if !self.shm_cpu.is_null() && (off & 3) == 0 && (off as usize) + 4 <= self.shm_bytes {
            let v = unsafe { ptr::read_volatile(self.shm_cpu.add(off as usize).cast::<u32>()) };
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            return v;
        }
        self.shm.rd32(&self.dma, off)
    }

    #[inline]
    fn shm_wr32(&self, off: u64, val: u32) -> Result<(), i32> {
        if !self.shm_cpu.is_null() && (off & 3) == 0 && (off as usize) + 4 <= self.shm_bytes {
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            unsafe {
                ptr::write_volatile(self.shm_cpu.add(off as usize).cast::<u32>(), val);
            }
            return Ok(());
        }
        self.shm.wr32(&self.dma, off, val)
    }

    #[inline(never)]
    fn shm_copy_fast(dst: *mut u8, src: *const u8, len: usize) {
        let mut i = 0usize;
        while i + 8 <= len {
            unsafe {
                let v = core::hint::black_box(ptr::read_unaligned(src.add(i).cast::<u64>()));
                ptr::write_unaligned(dst.add(i).cast::<u64>(), v);
            }
            i += 8;
        }
        while i < len {
            unsafe {
                let v = core::hint::black_box(ptr::read(src.add(i)));
                ptr::write(dst.add(i), v);
            }
            i += 1;
        }
    }

    fn shm_write(&mut self, off: u64, src: &[u8]) -> Result<(), i32> {
        if !self.shm_cpu.is_null()
            && (off as usize)
                .checked_add(src.len())
                .is_some_and(|end| end <= self.shm_bytes)
        {
            if !src.is_empty() {
                Self::shm_copy_fast(
                    unsafe { self.shm_cpu.add(off as usize) },
                    src.as_ptr(),
                    src.len(),
                );
                core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            }
            return Ok(());
        }
        self.shm.write(&mut self.dma, off, src)
    }

    fn shm_read(&mut self, off: u64, dst: &mut [u8]) -> Result<(), i32> {
        if !self.shm_cpu.is_null()
            && (off as usize)
                .checked_add(dst.len())
                .is_some_and(|end| end <= self.shm_bytes)
        {
            if !dst.is_empty() {
                core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
                Self::shm_copy_fast(
                    dst.as_mut_ptr(),
                    unsafe { self.shm_cpu.add(off as usize) },
                    dst.len(),
                );
            }
            return Ok(());
        }
        self.shm.read(&mut self.dma, off, dst)
    }

    #[inline(never)]
    fn push(&mut self, function: u32, payload: &[u8], rpc_seq: u32) -> Result<(), i32> {
        // This path boots 580 firmware, which only accepts the legacy element header.
        let abi = RPC_ABI;
        if payload.len() > fw::max_rpc_payload(abi) {
            return Err(E2BIG);
        }
        let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
        let len = fw::frame_element_abi(elem, function, payload, rpc_seq, self.cmdq_seq, abi)
            .map_err(fw_errno)?;
        self.cmdq_seq = self.cmdq_seq.wrapping_add(1);
        let q = self.queues;
        let cnt = q.count;
        let mut wptr = self.shm_rd32(q.cmdq_write_ptr());
        if wptr >= cnt {
            return Err(EIO);
        }
        let (mut off, mut left) = (0usize, len);
        while left > 0 {
            let end = now_ns() + 1_000_000_000;
            let free = loop {
                let rptr = self.shm_rd32(q.cmdq_read_ptr()) % cnt;
                let mut free = rptr + cnt - wptr - 1;
                if free >= cnt {
                    free -= cnt;
                }
                if free >= 1 {
                    break free;
                }
                if now_ns() > end {
                    return Err(ETIMEDOUT);
                }
                sleep_us(10);
            };
            let step = free.min(cnt - wptr);
            let size = left.min(step as usize * GSP_PAGE as usize);
            let elem = unsafe { core::slice::from_raw_parts(self.elem, fw::MAX_ELEMENT_BYTES) };
            self.shm_write(q.cmdq_entry(wptr), &elem[off..off + size])?;
            wptr += (size as u64).div_ceil(GSP_PAGE) as u32;
            if wptr == cnt {
                wptr = 0;
            }
            off += size;
            left -= size;
        }
        self.shm_wr32(q.cmdq_write_ptr(), wptr)?;
        self.wr(GSP + 0xc00, 0); // NV_PGSP_QUEUE_HEAD(0): the doorbell
        Ok(())
    }

    fn msgq_used(&self) -> u32 {
        let q = self.queues;
        let w = self.shm_rd32(q.msgq_write_ptr()) % q.count;
        let r = self.shm_rd32(q.msgq_read_ptr()) % q.count;
        (w + q.count - r) % q.count
    }

    /// One message into the element scratch (its RPC header and payload from offset 0). `Ok(None)`: none within
    /// `timeout_us`, or a malformed one was dropped. A message that cannot be dropped either (its element header's
    /// page count is no good) stops the transport: every later RPC fails with ENODEV until the GPU is torn down.
    #[inline(never)]
    fn recv(&mut self, timeout_us: u64) -> Result<Option<fw::RpcReply>, i32> {
        if timeout_us == 0 {
            if self.msgq_used() < 1 {
                return Ok(None);
            }
        } else if !poll_sleep(timeout_us, || self.msgq_used() >= 1) {
            return Ok(None);
        }
        let abi = RPC_ABI;
        let hdr = fw::element_header_bytes(abi);
        let q = self.queues;
        let rptr = self.shm_rd32(q.msgq_read_ptr()) % q.count;
        let mut head = [0u8; fw::ELEMENT_HEADER_BYTES + fw::RPC_HEADER_BYTES];
        self.shm_read(q.msgq_entry(rptr), &mut head)?;
        let rpc = match fw::parse_reply_abi(&head, abi) {
            Ok(r) if (r.length as usize) <= fw::MAX_ELEMENT_BYTES - hdr => r,
            _ => return self.drop_message(rptr, &head),
        };
        // GSP-RM moves its write pointer once the whole element is in place; a message longer than that is no good
        let pages = match fw::element_pages(&head, abi) {
            Ok(p) if (p as usize) * GSP_PAGE as usize >= hdr + rpc.length as usize => p,
            _ => (hdr + rpc.length as usize).div_ceil(GSP_PAGE as usize) as u32,
        };
        if timeout_us == 0 {
            let max_pages = (fw::MAX_ELEMENT_BYTES / GSP_PAGE as usize) as u32;
            if self.msgq_used() < pages {
                if pages == 0 || pages > max_pages || pages >= q.count {
                    return self.drop_message(rptr, &head);
                }
                return Ok(None);
            }
        } else if !poll_sleep(1_000_000, || self.msgq_used() >= pages) {
            return self.drop_message(rptr, &head);
        }
        let len = rpc.length as usize;
        let total = (q.count - rptr) as usize * GSP_PAGE as usize - hdr;
        let first = len.min(total);
        let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
        self.shm_read(q.msgq_entry(rptr) + hdr as u64, &mut elem[..first])?;
        if first < len {
            self.shm_read(q.msgq_entry(0), &mut elem[first..len])?;
        }
        self.shm_wr32(q.msgq_read_ptr(), (rptr + pages) % q.count)?;
        Ok(Some(rpc))
    }

    /// A message whose RPC header is no good (length out of range, or longer than what GSP-RM wrote): skipped by the
    /// page count of its element header when that fits what is in the queue, so the queue keeps moving; otherwise the
    /// transport stops (`running` off), since the read pointer cannot be placed again.
    #[inline(never)]
    fn drop_message(&mut self, rptr: u32, head: &[u8]) -> Result<Option<fw::RpcReply>, i32> {
        let abi = RPC_ABI;
        let q = self.queues;
        let elem_pages = fw::element_pages(head, abi).unwrap_or(0);
        let (length, function) = match fw::parse_reply_abi(head, abi) {
            Ok(r) => (r.length, r.function),
            Err(_) => (0, 0),
        };
        let max_pages = (fw::MAX_ELEMENT_BYTES / GSP_PAGE as usize) as u32;
        if elem_pages == 0 || elem_pages > max_pages || elem_pages > self.msgq_used() {
            self.error(
                b"msgq: bad message, cannot skip it: GSP-RM transport stopped (length, function, pages, rptr)\0",
                u64::from(length),
                u64::from(function),
                u64::from(elem_pages),
                u64::from(rptr),
            );
            self.running = false;
            return Err(ENODEV);
        }
        self.error(
            b"msgq: bad message dropped (length, function, pages, rptr)\0",
            u64::from(length),
            u64::from(function),
            u64::from(elem_pages),
            u64::from(rptr),
        );
        self.shm_wr32(q.msgq_read_ptr(), (rptr + elem_pages) % q.count)?;
        Ok(None)
    }

    fn mark_stale(&mut self, function: u32, seq: u32) {
        self.stale[self.stale_next % self.stale.len()] = (function, seq);
        self.stale_next = self.stale_next.wrapping_add(1);
    }

    fn take_stale(&mut self, function: u32, seq: u32) -> bool {
        for s in self.stale.iter_mut() {
            if s.0 == function && s.0 != 0 && s.1 == seq {
                *s = (0, 0);
                return true;
            }
        }
        false
    }

    /// Waits for the reply to `function` (sequence `seq`), handling the events GSP-RM sends meanwhile. Replies left
    /// by requests that timed out or were sent without waiting are recognized by their sequence and dropped.
    #[inline(never)]
    fn wait(
        &mut self,
        function: u32,
        seq: u32,
        rx: &mut [u8],
        timeout_ms: u64,
    ) -> Result<(u32, usize), i32> {
        let end = now_ns() + timeout_ms * 1_000_000;
        loop {
            let left = end.saturating_sub(now_ns()) / 1000;
            if left == 0 {
                // which side stalled: GSP-RM not consuming commands, or replies not arriving
                let q = self.queues;
                let cmd_r = u64::from(self.shm_rd32(q.cmdq_read_ptr()));
                let cmd_w = u64::from(self.shm_rd32(q.cmdq_write_ptr()));
                let msg_r = u64::from(self.shm_rd32(q.msgq_read_ptr()));
                let msg_w = u64::from(self.shm_rd32(q.msgq_write_ptr()));
                self.error(
                    b"rpc timeout (fn, seq, cmdq r|w, msgq r|w)\0",
                    u64::from(function),
                    u64::from(seq),
                    (cmd_r << 32) | cmd_w,
                    (msg_r << 32) | msg_w,
                );
                self.dump(b"rpc timeout regs\0");
                self.mark_stale(function, seq);
                return Err(ETIMEDOUT);
            }
            // whatever ends the wait early, the request stays known: its reply, if it still comes, is dropped
            let m = match self.recv(left) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(e) => {
                    self.mark_stale(function, seq);
                    return Err(e);
                }
            };
            let n = m.payload_len();
            if m.function == function {
                let event = function >= 0x1000;
                // a reply with another sequence answers another request (one given up on, or sent without
                // waiting): never this one's
                if !event && m.sequence != seq {
                    let known = self.take_stale(m.function, m.sequence);
                    if !known && self.seq_mismatch < 4 {
                        self.seq_mismatch += 1;
                        self.note(
                            b"rpc: reply to another request dropped (function, got, sent)\0",
                            u64::from(function),
                            u64::from(m.sequence),
                            u64::from(seq),
                            0,
                        );
                    }
                    continue;
                }
                let elem = unsafe { core::slice::from_raw_parts(self.elem, fw::MAX_ELEMENT_BYTES) };
                let c = n.min(rx.len());
                fw::copy(
                    &mut rx[..c],
                    &elem[fw::RPC_HEADER_BYTES..fw::RPC_HEADER_BYTES + c],
                );
                return Ok((m.result, n));
            }
            if self.take_stale(m.function, m.sequence) {
                // a reply to a request sent without waiting (GSP_SET_SYSTEM_INFO, SET_REGISTRY) or given up on:
                // dropped, but an error in it is worth seeing
                if m.result != 0 {
                    self.error(
                        b"rpc: dropped reply carried an error (function, result, private, seq)\0",
                        u64::from(m.function),
                        u64::from(m.result),
                        u64::from(m.result_private),
                        u64::from(m.sequence),
                    );
                }
                continue;
            }
            if let Err(e) = self.event(&m) {
                self.mark_stale(function, seq);
                return Err(e);
            }
        }
    }
    #[inline(never)]
    fn event(&mut self, m: &fw::RpcReply) -> Result<(), i32> {
        let n = m.payload_len();
        let elem = unsafe { core::slice::from_raw_parts(self.elem, fw::MAX_ELEMENT_BYTES) };
        let p = &elem[fw::RPC_HEADER_BYTES..fw::RPC_HEADER_BYTES + n];
        match m.function {
            function::EVENT_RUN_CPU_SEQUENCER => {
                if let Err(e) = self.run_sequencer(n) {
                    self.error(b"sequencer failed\0", e as u64, 0, 0, 0);
                }
            }
            function::EVENT_OS_ERROR_LOG => {
                // rpc_os_error_log_v17_00: exceptType, prevXid, runlistId, chid, errString
                if n >= 16 {
                    self.last_os_error = fw::rd32(p, 0).unwrap_or(0);
                    let text = &p[16..];
                    let len = text
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(text.len())
                        .min(256);
                    unsafe {
                        nv_rs_ga10x_text(
                            self.pci,
                            b"GSP-RM error log: Xid, runlist, chid\0".as_ptr(),
                            self.last_os_error,
                            fw::rd32(p, 8).unwrap_or(0),
                            fw::rd32(p, 12).unwrap_or(0),
                            text.as_ptr(),
                            len as u32,
                        )
                    };
                }
            }
            function::EVENT_RC_TRIGGERED => {
                // rpc_rc_triggered_v17_02: engine, chid, gfid, exceptLevel, exceptType, scope, ..., mmuFaultAddrLo / Hi
                if n >= 0x2c {
                    let r = |o| u64::from(fw::rd32(p, o).unwrap_or(0));
                    self.error(
                        b"GSP-RM: RC triggered (engine, chid, type, fault address)\0",
                        r(0),
                        r(4),
                        r(16),
                        r(32) << 32 | r(28),
                    );
                }
            }
            function::EVENT_MMU_FAULT_QUEUED => {
                self.error(b"GSP-RM: MMU fault queued\0", 0, 0, 0, 0)
            }
            function::EVENT_POST_EVENT => {
                // Exact `rpc_post_event_v17_00` (`_kgspRpcDrainEvents` 0x21c760, 580.178.04):
                // +0x00 hClient, +0x04 hEvent, +0x08 notifyIndex, +0x0c data,
                // +0x10 info16 (u16), +0x14 status, +0x18 eventDataSize,
                // +0x1c bNotifyList (u8), +0x1d eventData[].
                if n >= 0x1d {
                    let notify_index = fw::rd32(p, 0x08).unwrap_or(0);
                    let mut plug_mask = 0u32;
                    let mut unplug_mask = 0u32;
                    if n >= 0x1d + 8 {
                        plug_mask = fw::rd32(p, 0x1d).unwrap_or(0);
                        unplug_mask = fw::rd32(p, 0x21).unwrap_or(0);
                    }
                    let ev = PostedEvent {
                        client: fw::rd32(p, 0x00).unwrap_or(0),
                        event: fw::rd32(p, 0x04).unwrap_or(0),
                        notify_index,
                        data: fw::rd32(p, 0x0c).unwrap_or(0),
                        info16: fw::rd16(p, 0x10).unwrap_or(0),
                        status: fw::rd32(p, 0x14).unwrap_or(0),
                        notify_list: p[0x1c] != 0,
                        plug_mask,
                        unplug_mask,
                    };
                    if !self.push_posted_event(ev) {
                        self.error(
                            b"msgq: posted_events FIFO full (client, event, notify_index, count)\0",
                            u64::from(ev.client),
                            u64::from(ev.event),
                            u64::from(ev.notify_index),
                            u64::from(self.posted_count),
                        );
                    }
                    unsafe { nv_rs_rmapi_engine_events_later() };
                }
            }
            function::EVENT_GSP_LOCKDOWN_NOTICE => {
                if n >= 4 {
                    self.in_lockdown = fw::rd32(p, 0).unwrap_or(0) != 0;
                    self.note(
                        b"GSP-RM: lockdown notice (lockdown)\0",
                        u64::from(self.in_lockdown),
                        0,
                        0,
                        0,
                    );
                }
            }
            function::EVENT_GSP_POST_NOCAT_RECORD
            | function::EVENT_UCODE_LIBOS_PRINT
            | function::EVENT_PERF_BRIDGELESS_INFO_UPDATE
            | function::GSP_SET_SYSTEM_INFO
            | function::SET_REGISTRY => {}
            f => self.note(
                b"msg ignored (function, length, result)\0",
                u64::from(f),
                n as u64,
                u64::from(m.result),
                0,
            ),
        }
        Ok(())
    }

    fn push_posted_event(&mut self, ev: PostedEvent) -> bool {
        let cap = POSTED_EVENT_RING;
        if (self.posted_count as usize) < cap {
            let tail = (usize::from(self.posted_head) + usize::from(self.posted_count)) % cap;
            self.posted_events[tail] = ev;
            self.posted_count += 1;
            return true;
        }
        // Full (can only happen while an RPC `wait()` must keep reading MSGQ to reach its reply):
        // never overwrite a distinct completion; coalesce only with an identical pending entry.
        for off in 0..usize::from(self.posted_count) {
            let idx = (usize::from(self.posted_head) + off) % cap;
            let cur = &mut self.posted_events[idx];
            if cur.client == ev.client
                && cur.event == ev.event
                && cur.notify_index == ev.notify_index
                && cur.data == ev.data
                && cur.info16 == ev.info16
                && cur.status == ev.status
                && cur.notify_list == ev.notify_list
            {
                cur.plug_mask |= ev.plug_mask;
                cur.unplug_mask |= ev.unplug_mask;
                return true;
            }
        }
        false
    }

    /// True if any decoded `EVENT_POST_EVENT` records are queued in `posted_events`.
    pub(crate) fn has_posted_events(&self) -> bool {
        self.posted_count > 0
    }

    /// True if the GSP-RM message queue currently has unread pages.
    pub(crate) fn has_pending_msgq(&self) -> bool {
        self.running && self.msgq_used() >= 1
    }

    /// Pops the next queued `EVENT_POST_EVENT` (`0x1003`) record, if any.
    pub(crate) fn take_posted_event(&mut self) -> Option<PostedEvent> {
        if self.posted_count == 0 {
            return None;
        }
        let cap = POSTED_EVENT_RING;
        let ev = self.posted_events[usize::from(self.posted_head)];
        self.posted_head = ((usize::from(self.posted_head) + 1) % cap) as u16;
        self.posted_count -= 1;
        if self.running && self.msgq_used() >= 1 && (self.posted_count as usize) < cap {
            unsafe { nv_rs_rmapi_engine_events_later() };
        }
        Some(ev)
    }

    /// Non-blocking drain of unsolicited async events in GSP-RM's message queue
    /// (called under `nv_rs_rmapi_lock` when the GSP stall interrupt fires).
    /// Stops before `posted_events` fills so distinct completions are never dropped.
    /// Returns the number of events processed.
    #[inline(never)]
    pub(crate) fn drain_events(&mut self) -> usize {
        if !self.running {
            return 0;
        }
        let mut drained = 0usize;
        while drained < 64
            && (self.posted_count as usize) < POSTED_EVENT_RING
            && self.msgq_used() >= 1
        {
            let m = match self.recv(0) {
                Ok(Some(m)) => m,
                Ok(None) | Err(_) => break,
            };
            if self.take_stale(m.function, m.sequence) {
                continue;
            }
            if m.function >= 0x1000 {
                let _ = self.event(&m);
                drained += 1;
            }
        }
        if self.running && self.msgq_used() >= 1 {
            unsafe { nv_rs_rmapi_engine_events_later() };
        }
        drained
    }

    /// One RPC: the request, then its reply (`(rpc_result, reply payload bytes)`; up to `rx.len()` copied).
    #[inline(never)]
    pub fn rpc(&mut self, function: u32, tx: &[u8], rx: &mut [u8]) -> Result<(u32, usize), i32> {
        if !self.running {
            return Err(ENODEV);
        }
        let seq = self.rpc_seq;
        self.rpc_seq = self.rpc_seq.wrapping_add(1);
        self.push(function, tx, seq)?;
        self.wait(function, seq, rx, RPC_TIMEOUT_MS)
    }

    /// One RPC with the request in `buf[..tx_len]`; the reply payload replaces it (`(rpc_result, reply bytes)`).
    #[allow(dead_code)]
    #[inline(never)]
    pub fn rpc_inplace(
        &mut self,
        function: u32,
        buf: &mut [u8],
        tx_len: usize,
    ) -> Result<(u32, usize), i32> {
        self.rpc_inplace_staged(function, buf, tx_len)
            .map_err(|(e, _)| e)
    }

    /// One RPC with the request in `buf[..tx_len]`, carrying `Err((errno, published))` so callers
    /// distinguish pre-publication rejections (e.g. transport already stopped) from post-publication
    /// receive/reply failures (including `ENODEV` if a malformed reply stops the transport).
    #[inline(never)]
    pub fn rpc_inplace_staged(
        &mut self,
        function: u32,
        buf: &mut [u8],
        tx_len: usize,
    ) -> Result<(u32, usize), (i32, bool)> {
        if !self.running {
            return Err((ENODEV, false));
        }
        let tx_len = tx_len.min(buf.len());
        let seq = self.rpc_seq;
        self.rpc_seq = self.rpc_seq.wrapping_add(1);
        self.push(function, &buf[..tx_len], seq)
            .map_err(|e| (e, false))?;
        self.wait(function, seq, buf, RPC_TIMEOUT_MS)
            .map_err(|e| (e, true))
    }

    /// Whether the DMA context is closed: GSP-RM and the falcons are stopped and their system memory freed.
    #[allow(dead_code)]
    pub fn dma_closed(&self) -> bool {
        !self.dma_open
    }

    /// A request whose reply is not waited for (it is dropped when it comes).
    #[inline(never)]
    fn send(&mut self, function: u32, tx: &[u8]) -> Result<(), i32> {
        let seq = self.rpc_seq;
        self.rpc_seq = self.rpc_seq.wrapping_add(1);
        self.push(function, tx, seq)?;
        self.mark_stale(function, seq);
        Ok(())
    }

    // ---- the CPU sequencer (nouveau r535_gsp_msg_run_cpu_sequencer) ----

    /// `kflcnResetIntoRiscv_HAL`.
    fn reset_riscv(&self) -> Result<(), i32> {
        if self.turing() {
            return self.tu_reset(GSP);
        }
        self.flcn_reset_eng(GSP)?;
        self.fmask(GSP, 0x1668, 0x111, 0x111);
        Ok(())
    }
    #[inline(never)]
    fn run_sequencer(&mut self, n: usize) -> Result<(), i32> {
        let elem = unsafe { core::slice::from_raw_parts(self.elem, fw::MAX_ELEMENT_BYTES) };
        let p = &elem[fw::RPC_HEADER_BYTES..fw::RPC_HEADER_BYTES + n];
        let used = fw::rd32(p, 4).map_err(|_| EINVAL)? as usize;
        let stream = fw::span(p, 0x28, used * 4).map_err(|_| {
            self.error(
                b"sequencer: stream longer than the message (dwords, bytes)\0",
                used as u64,
                n as u64,
                0,
                0,
            );
            EINVAL
        })?;
        let (mut off, mut counts) = (0usize, [0u64; 4]);
        while off < stream.len() {
            let (cmd, len) = Command::decode(&stream[off..]).map_err(|_| {
                self.error(b"sequencer: bad command (offset)\0", off as u64, 0, 0, 0);
                EINVAL
            })?;
            off += len;
            match cmd {
                Command::RegWrite { addr, val } => {
                    self.wr(addr, val);
                    counts[0] += 1;
                }
                Command::RegModify { addr, mask, val } => {
                    self.regs.mask(addr, mask, val);
                    counts[1] += 1;
                }
                Command::RegPoll {
                    addr,
                    mask,
                    val,
                    timeout_us,
                    ..
                } => {
                    let us = if timeout_us != 0 {
                        u64::from(timeout_us)
                    } else {
                        4_000_000
                    };
                    let _ = self.rd(addr);
                    if !poll_sleep(us, || self.rd(addr) & mask == val) {
                        self.error(
                            b"sequencer: poll timed out (register, mask, value, now)\0",
                            u64::from(addr),
                            u64::from(mask),
                            u64::from(val),
                            u64::from(self.rd(addr)),
                        );
                    }
                    counts[2] += 1;
                }
                Command::DelayUs { val } => {
                    busy_us(val.min(10_000));
                    counts[3] += 1;
                }
                Command::RegStore { addr, index } => {
                    if let Some(s) = self.seq_save.get_mut(index as usize) {
                        *s = self.regs.rd(addr);
                    }
                    counts[3] += 1;
                }
                Command::CoreReset => {
                    self.reset(GSP)?;
                    self.fmask(GSP, 0x624, 0x80, 0x80);
                    self.fwr(GSP, 0x10c, 0);
                    counts[3] += 1;
                }
                Command::CoreStart => {
                    if self.frd(GSP, 0x100) & 0x40 != 0 {
                        self.fwr(GSP, 0x130, 2);
                    } else {
                        self.fwr(GSP, 0x100, 2);
                    }
                    counts[3] += 1;
                }
                Command::CoreWaitForHalt => {
                    if !poll_sleep(2_000_000, || self.frd(GSP, 0x100) & 0x10 != 0) {
                        return Err(ETIMEDOUT);
                    }
                    counts[3] += 1;
                }
                Command::CoreResume => {
                    self.reset_riscv()?;
                    self.fwr(GSP, 0x040, self.libos.addr() as u32);
                    self.fwr(GSP, 0x044, (self.libos.addr() >> 32) as u32);
                    if self.frd(SEC2, 0x100) & 0x40 != 0 {
                        self.fwr(SEC2, 0x130, 2);
                    } else {
                        self.fwr(SEC2, 0x100, 2);
                    }
                    if !poll_sleep(2_000_000, || self.rd(0x11_80f8) & 0x0400_0000 != 0) {
                        return Err(ETIMEDOUT);
                    }
                    if self.frd(SEC2, 0x040) != 0 {
                        self.error(
                            b"sequencer: core resume: SEC2 mailbox0\0",
                            u64::from(self.frd(SEC2, 0x040)),
                            0,
                            0,
                            0,
                        );
                        return Err(EIO);
                    }
                    // FALCON_OS: kgspExecuteSequencerCommand_GA102 only
                    if !self.turing() {
                        self.fwr(GSP, 0x080, 0);
                    }
                    if !self.riscv_active() {
                        return Err(EIO);
                    }
                    counts[3] += 1;
                }
            }
        }
        self.note(
            b"sequencer: writes, modifies, polls, other\0",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
        );
        Ok(())
    }

    /// `kflcnIsRiscvActive_HAL`: `NV_PRISCV_RISCV_CORE_SWITCH_RISCV_STATUS.ACTIVE_STAT` on Turing, `RISCV_CPUCTL` bit 7
    /// on GA10x.
    fn riscv_active(&self) -> bool {
        if self.turing() {
            self.frd(GSP, RV + 0x240) & 1 != 0
        } else {
            self.frd(GSP, RV + 0x388) & 0x80 != 0
        }
    }

    // ---- boot ----
    #[inline(never)]
    fn fwsec_frts(&mut self) -> Result<(), i32> {
        if self.fw_family == nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily::Ga100 {
            // `_nv041327rm`: GA100 has no VBIOS FRTS carveout (`frts_size == 0`).
            return Ok(());
        }
        if (self.rd(0x1f_a828) >> 4) != 0 {
            self.error(
                b"WPR2 already up: not running FWSEC-FRTS (lo, hi)\0",
                u64::from(self.rd(0x1f_a824)),
                u64::from(self.rd(0x1f_a828)),
                0,
                0,
            );
            return Err(EBUSY);
        }
        if self.turing() {
            self.fwsec2_build(fw::FWSEC_CMD_FRTS, 3)?;
        } else {
            self.fwsec_build(fw::FWSEC_CMD_FRTS, 3)?;
        }
        if !self.bus_master {
            unsafe { nv_rs_pci_bus_master(self.pci, true) };
            self.bus_master = true;
        }
        self.frts_started = true;
        let r = (|| -> Result<(), i32> {
            let (m0, m1) = self.run(3, GSP, 0, None)?;
            // the Turing FWSEC gets and returns no mailbox (kgspExecuteFwsec_TU102)
            if !self.turing() && m0 != 0 {
                self.error(
                    b"fwsec-frts: mailbox (mbox0, mbox1)\0",
                    u64::from(m0),
                    u64::from(m1),
                    0,
                    0,
                );
                return Err(EIO);
            }
            Ok(())
        })();
        // a falcon that did not halt may still read the image: on failure it goes in free_all, after the reset
        if r.is_ok() {
            let (h, dma) = self.hs_and_dma(3);
            h.buf.free(dma);
        }
        let err = self.rd(0x1438) >> 16;
        let wpr2_lo = self.rd(0x1f_a824);
        let wpr2_hi = self.rd(0x1f_a828);
        self.note(
            b"fwsec-frts: result, error, WPR2 lo, hi\0",
            r.err().unwrap_or(0) as u64,
            u64::from(err),
            u64::from(wpr2_lo),
            u64::from(wpr2_hi),
        );
        r?;
        // kgspExecuteFwsec_TU102 (Turing to Ada): FRTS error code 0, WPR2 up, and WPR2 starting at the FRTS region
        if err != 0 || (wpr2_hi >> 4) == 0 || u64::from(wpr2_lo >> 4) != self.layout.frts_addr >> 12
        {
            return Err(EIO);
        }
        Ok(())
    }

    /// Everything up to the boot that needs no change on the card: the VBIOS, FWSEC, the FB layout, the Booters.
    #[inline(never)]
    fn init(&mut self) -> Result<(), i32> {
        use nv_rs_core::gpu::chip_arch::BootId;
        use nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily;
        let boot0 = self.rd(0);
        let boot42 = self.rd(0xa00);
        self.boot_id = BootId::from_pmc_boot(boot0, boot42);
        self.fw_family = GspFirmwareChipFamily::from_boot_id(&self.boot_id);
        let mut ver = [0u8; 64];
        let n = {
            let _ver_guard = crate::rmapi_node::VersionLockGuard::acquire();
            nv_rs_core::rmapi::client::copy_configured_driver_version(&mut ver)
        };
        self.release = nv_rs_core::gpu::gsp_image::GspFwRelease::for_driver_version(&ver[..n]);
        // Only downgrade to 580.178.04 when a bundled-booter family lacks 580.196.07 bundled
        // booters; external-booter families like Ada (AD10x, loading `ad102/gsp/*-580.bin`)
        // must keep the requested 580.x release so `580.196.07/gsp_ga10x.bin` is tried first.
        if booters_for(self.fw_family, nv_rs_core::gpu::gsp_image::GspFwRelease::V580_178_04)
            .is_some()
            && booters_for(self.fw_family, self.release).is_none()
        {
            self.release = nv_rs_core::gpu::gsp_image::GspFwRelease::V580_178_04;
        }
        self.note(
            b"GSP-RM release (580.196.07 = 1, else 580.178.04)\0",
            u64::from(self.release == nv_rs_core::gpu::gsp_image::GspFwRelease::V580_196_07),
            0,
            0,
            0,
        );
        // Accept all FWSEC-FRTS + SEC2 Booter GSP-RM generations:
        // Turing (TU10x/TU11x), Ampere (GA100/GA10x), and Ada (AD10x).
        if self.fw_family.boot_mode().is_none() {
            self.error(
                b"PMC_BOOT_0: unsupported GSP booter family\0",
                u64::from(boot0),
                u64::from(boot42),
                0,
                0,
            );
            return Err(EOPNOTSUPP);
        }
        // kgspIsDebugModeEnabled_TU102: NV_FUSE_OPT_SECURE_GSP_DEBUG_DIS 0 needs the debug-signed Booter and FWSEC,
        // and only the production ones are bundled
        if self.turing() && self.rd(0x2_174c) & 1 == 0 {
            self.error(
                b"GSP debug mode fused on: no debug Booter here\0",
                0,
                0,
                0,
                0,
            );
            return Err(EOPNOTSUPP);
        }
        self.note(
            b"PMC_BOOT_0, GFW boot, WPR2 hi\0",
            u64::from(boot0),
            u64::from(self.rd(0x11_8234)),
            u64::from(self.rd(0x1f_a828)),
            0,
        );
        let e = unsafe { nv_rs_clock_store_alloc(fw::MAX_ELEMENT_BYTES) }.cast::<u8>();
        if e.is_null() {
            return Err(ENOMEM);
        }
        self.elem = e;
        if !self.is_fmc_boot() {
            self.vbios_load()?;
        }
        // Match `kmemsysReadUsableFbSize_GA102`: `NV_USABLE_FB_SIZE_IN_MB` (`0x1183a4`) reports
        // the exact usable FB size (e.g. 8188 MiB on RTX 4060 AD107 vs 8192 MiB in `0x100ce0`),
        // preventing `FWSEC-FRTS` error `0xbf`. Fall back to `read_vram_bytes_for_family` when
        // `0x1183a4` is unpopulated (e.g. Turing).
        let usable_fb_mb = self.rd(0x11_83a4);
        // Turing takes kmemsysReadUsableFbSize_GP102: NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE (0x100ce0)
        let raw_fb_mb = if self.turing() {
            fw::local_memory_range_mb(self.rd(0x10_0ce0))
        } else if usable_fb_mb != 0 && usable_fb_mb != u32::MAX {
            usable_fb_mb
        } else {
            self.boot_id
                .arch_family()
                .and_then(|fam| {
                    nv_rs_core::mmu::vram::read_vram_bytes_for_family(fam, |reg| Some(self.rd(reg)))
                })
                .map(|bytes| (bytes >> 20) as u32)
                .unwrap_or(0)
        };
        // Keep WPR2 / FRTS / VGA workspace anchored at the real physical top-of-VRAM (`raw_fb_mb`);
        // any opt-in `vram_limit_mb` / `vram_limit_mb_map` ceiling is applied strictly to the
        // client heap (`Ga10xMem::init::client_last`, #174) so GSP-RM's top-of-VRAM layout stays intact.
        let has_frts = !self.is_fmc_boot() && self.fw_family != GspFirmwareChipFamily::Ga100;
        // Check `NV_FUSE_STATUS_OPT_DISPLAY`: `0x21c04` on Turing (`_nv030374rm`) and `0x820c04`
        // on Ampere/Ada/Hopper/Blackwell (`_nv030373rm`). When bit 0 is set (and not a PRI error
        // word `0xbadf****`), display is fused off (e.g. headless Ada L4, A100, H100) so skip
        // reading `0x625f04` (which would return a PRI error word and trigger `BadLayout`).
        let opt_display_reg = if self.turing() {
            nv_rs_core::gpu::display::REG_FUSE_STATUS_OPT_DISPLAY
        } else {
            nv_rs_core::gpu::display::REG_FUSE_STATUS_OPT_DISPLAY_GA100
        };
        let opt_display = self.rd(opt_display_reg);
        let disp_fused_off = (opt_display >> 20) != 0xbad && (opt_display & 1) != 0;
        self.display_fused_off = disp_fused_off;
        let vga = if disp_fused_off {
            0
        } else {
            self.rd(0x62_5f04)
        };
        self.layout = fw::fb_layout_for_family(raw_fb_mb, vga, has_frts).map_err(|e| {
            self.error(
                b"FB layout (FB MiB, VGA workspace)\0",
                u64::from(raw_fb_mb),
                u64::from(vga),
                0,
                0,
            );
            fw_errno(e)
        })?;
        if self.turing() {
            // the Booters go into SEC2 from the bundled images at each run: only their layout is checked now
            let (load, unload) = booters_for(self.fw_family, self.release).ok_or(EOPNOTSUPP)?;
            fw::parse_booter(load)
                .and(fw::parse_booter(unload))
                .map_err(fw_errno)?;
            return self.fwsec2_build(fw::FWSEC_CMD_SB, 2);
        }
        if !self.is_fmc_boot() {
            self.booter_build(0)?;
            self.booter_build(1)?;
            if self.fwsec_is_v2 {
                self.fwsec2_build(fw::FWSEC_CMD_SB, 2)?;
            } else {
                self.fwsec_build(fw::FWSEC_CMD_SB, 2)?;
                // FWSEC-SB runs at unload, when the VBIOS copy is gone: its signature goes in now
                self.hs_patch(2)?;
            }
        }
        Ok(())
    }
    #[inline(never)]
    fn system_info(&mut self) -> Result<(), i32> {
        let mut info = PciInfo::default();
        if unsafe { nv_rs_ga10x_pci_info(self.pci, &mut info) } != 0 {
            return Err(ENODEV);
        }
        let (mirror_base, mirror_size) = fw::pci_config_mirror_for_family(self.fw_family);
        let bdf = (u64::from(info.domain) << 32)
            | u64::from(info.dev_id & 0xff00)
            | u64::from((info.dev_id >> 3) & 0x1f);
        let s = fw::SystemInfo {
            bar0: info.bar[0],
            bar1: info.bar[1],
            bar3: info.bar[3],
            io: if info.io_bars & (1 << 5) != 0 {
                info.bar[5]
            } else {
                0
            },
            bdf,
            max_user_va: info.max_user_va,
            pci_config_mirror_base: mirror_base,
            pci_config_mirror_size: mirror_size,
            vendor: info.vendor,
            device: info.device,
            subsystem_vendor: info.subsystem_vendor,
            subsystem_device: info.subsystem_device,
            revision: info.revision,
            behind_bridge: info.behind_bridge != 0,
            flr_supported: info.flr_supported != 0,
            bar0_64b: info.bar0_64b != 0,
            is_passthru: info.is_passthru != 0,
            link_cap: info.link_cap,
            host_page_size: info.page_size,
        };
        let mut b = Bytes::zeroed(fw::SYSTEM_INFO_BYTES)?;
        fw::write_system_info(b.get(), &s).map_err(fw_errno)?;
        // acpiMethodData (_DOD, JT and Optimus _DSM) and bIsPrimary, as nouveau and OpenRM fill them on Optimus
        unsafe {
            nv_rs_ga10x_fill_acpi_sysinfo(
                self.pci,
                b.get().as_mut_ptr(),
                fw::SYSTEM_INFO_BYTES as u32,
            );
        }
        self.send(function::GSP_SET_SYSTEM_INFO, b.get())?;
        let reg_opts = fw::BootRegistryOptions {
            enable_resizable_bar: true,
            enable_dyn_bar1_p2p: unsafe { nv_rs_dyn_bar1_p2p() },
            unpriv_profiling: unsafe { nv_rs_unpriv_profiling() },
            disable_ecc: unsafe { nv_rs_disable_ecc() },
        };
        if reg_opts.disable_ecc {
            self.note(
                b"SET_REGISTRY: RMEnableEcc=0 requested (disable_ecc=1)\0",
                1,
                0,
                0,
                0,
            );
        }
        let mut r = Bytes::zeroed(512)?;
        let n = fw::write_registry_with_options(r.get(), &reg_opts).map_err(fw_errno)?;
        self.send(function::SET_REGISTRY, &r.get()[..n])
    }
    #[inline]
    fn is_fmc_boot(&self) -> bool {
        self.fw_family.boot_mode() == Some(nv_rs_core::gpu::gsp_boot::GspBootMode::Fmc)
    }

    /// Programs a persistent 4 KiB coherent DMA page into `NV_PFB_NISO_FLUSH_SYSMEM_ADDR(_HI)`
    /// (`0x100c40`/`0x100c10`, matching `kmemsysProgramSysmemFlushBuffer_GA100`; on Turing
    /// `kmemsysProgramSysmemFlushBuffer_GM107` uses `0x100c10` only and requires a 40-bit DMA
    /// address) so `SYS_MEMBAR` and GSP boot flushes never trigger strict-IOMMU `IO_PAGE_FAULT`.
    #[inline(never)]
    fn program_sysmem_flush(&mut self) -> Result<(), i32> {
        self.sysmem_flush.alloc_into(&mut self.dma, GSP_PAGE)?;
        let addr = self.sysmem_flush.addr();
        if self.turing() {
            if (addr >> 40) != 0 {
                self.error(
                    b"Turing sysmem flush DMA address exceeds 40 bits (dma)\0",
                    addr,
                    0,
                    0,
                    0,
                );
                return Err(EINVAL);
            }
            self.wr(0x10_0c10, (addr >> 8) as u32);
        } else if fsp::boots_through_fsp(self.fw_family) {
            fsp::program_sysmem_flush(&mut PciRegIo(self.pci), addr).map_err(|_| EIO)?;
        } else {
            self.wr(0x10_0c40, (addr >> 40) as u32);
            self.wr(0x10_0c10, (addr >> 8) as u32);
        }
        self.note(
            b"sysmem flush buffer programmed (dma, hi, lo)\0",
            addr,
            (addr >> 40) & 0xffff_ffff,
            (addr >> 8) & 0xffff_ffff,
            0,
        );
        Ok(())
    }

    /// Runs `SecurescrubUcode_AD10X` on SEC2 before `FWSEC-FRTS` on cold-boot Ada Lovelace
    /// (`kgspExecuteScrubberIfNeeded_AD102`: `NV_PGC6_BSI_SECURE_SCRATCH_15 <= 0x5fff_ffff`).
    #[inline(never)]
    fn run_ad10x_scrubber_if_needed(&mut self) -> Result<(), i32> {
        use nv_rs_core::gpu::gsp_boot::{ad102_scrubber_needed, GspFirmwareChipFamily};
        if self.fw_family != GspFirmwareChipFamily::Ad10x {
            return Ok(());
        }
        let mut io = PciRegIo(self.pci);
        if !ad102_scrubber_needed(&mut io).unwrap_or(false) {
            return Ok(());
        }
        let primary = nv_rs_core::gpu::gsp_ucode::scrubber_firmware_name(self.fw_family)
            .unwrap_or("nvidia/ad102/gsp/scrubber-580.bin");
        let (data, size, handle) = match self
            .request_fw_path(primary)
            .or_else(|_| self.request_fw_path("nvidia/ad102/sec2/scrubber-580.bin"))
        {
            Ok(fw) => fw,
            Err(e) => {
                self.error(
                    b"ad10x cold-boot scrubber missing (run tools/extract_gsp_boot_ucode.py --chip ad102)\0",
                    e as u64,
                    u64::from(self.rd(0x11_80fc)),
                    0,
                    0,
                );
                return Err(e);
            }
        };
        let blob = unsafe { core::slice::from_raw_parts(data, size) };
        // Reuse slot 3 (`frts`) before `fwsec_frts()` builds into it.
        let build_res = self.booter_build_from_blob(3, blob, true);
        unsafe { nv_rs_firmware_release(handle) };
        build_res?;
        let run_res = self.run(3, SEC2, 0, Some(0));
        self.frts.buf.free(&mut self.dma);
        let (m0, m1) = run_res?;
        let scratch15 = self.rd(0x11_80fc);
        self.note(
            b"ad10x scrubber done (mbox0, mbox1, scratch15)\0",
            u64::from(m0),
            u64::from(m1),
            u64::from(scratch15),
            0,
        );
        // Match `_nv041258rm` (`kgspExecuteScrubberIfNeeded_AD102`): verify post-scrub `scratch15 > 0x5fff_ffff`.
        if m0 != 0 || scratch15 <= 0x5fff_ffff {
            return Err(EIO);
        }
        Ok(())
    }

    /// `kgspBootstrap_GH100` on GB20x: the FSP authenticates the GSP-FMC and starts it, and the FMC starts GSP-RM.
    #[inline(never)]
    fn fsp_boot(&mut self, wpr_meta_dma: u64) -> Result<(), i32> {
        let mut io = PciRegIo(self.pci);
        // kfspWaitForSecureBoot_GB202
        if !poll_sleep(5_000_000, || fsp::boot_complete(&mut io) == Ok(true)) {
            self.error(b"FSP: its own boot did not complete\0", 0, 0, 0, 0);
            return Err(ETIMEDOUT);
        }
        let profile = self.boot_id.profile().ok_or(EOPNOTSUPP)?;
        let pmu =
            nv_rs_core::gpu::gsp_boot::wpr_params_for_profile(&profile, false).pmu_reserved_size;
        let mut packet = Bytes::zeroed(fsp::COT_PACKET_BYTES)?;
        let path = nv_rs_core::gpu::gsp_ucode::FMC_GB202_FIRMWARE;
        let (data, size, handle) = self.request_fw_path(path)?;
        let file = unsafe { core::slice::from_raw_parts(data, size) };
        let r = self.fsp_message(file, wpr_meta_dma, pmu, packet.get());
        unsafe { nv_rs_firmware_release(handle) };
        r?;

        if !poll_sleep(1_000_000, || fsp::can_send(&mut io) == Ok(true)) {
            self.fsp_dump(b"FSP: message queue busy\0", 0, 0);
            return Err(ETIMEDOUT);
        }
        self.frts_started = true;
        fsp::send(&mut io, packet.get()).map_err(|_| EINVAL)?;
        let mut reply = Ok(None);
        poll_sleep(5_000_000, || {
            reply = fsp::take_reply(&mut io);
            reply != Ok(None)
        });
        match reply {
            Ok(Some(r)) if r.error == 0 => {}
            Ok(Some(r)) => {
                self.fsp_dump(
                    b"FSP refused the GSP-FMC (error, command, FSP scratch)\0",
                    u64::from(r.error),
                    u64::from(r.command),
                );
                return Err(EIO);
            }
            _ => {
                self.fsp_dump(b"FSP: no valid reply to the GSP-FMC boot message\0", 0, 0);
                return Err(ETIMEDOUT);
            }
        }
        // kfspWaitForGspTargetMaskReleased_GH100: until then the GSP's registers answer only the FSP
        if !poll_sleep(5_000_000, || fsp::gsp_released(&mut io) == Ok(true)) {
            self.fsp_dump(b"FSP: GSP registers were not released\0", 0, 0);
            return Err(ETIMEDOUT);
        }
        // _kgspLockdownReleasedOrFmcError
        let args = self.fmc_args.addr();
        let mut done = Ok(false);
        poll_sleep(5_000_000, || {
            done = nv_rs_core::gpu::gsp_boot::poll_gh100_bcr_boot_done(&mut io, args);
            done != Ok(false)
        });
        if done != Ok(true) {
            self.fsp_dump(
                b"GSP-FMC failed (mbox0, mbox1, FSP scratch)\0",
                u64::from(self.frd(GSP, 0x040)),
                u64::from(self.frd(GSP, 0x044)),
            );
            return Err(EIO);
        }
        self.fwr(GSP, 0x080, 0); // the bootloader's appVersion
        if !self.riscv_active() {
            self.dump(b"RISC-V not active after the GSP-FMC\0");
            return Err(EIO);
        }
        Ok(())
    }

    /// Puts the GSP-FMC and its arguments into system memory and builds the FSP message for them.
    #[inline(never)]
    fn fsp_message(
        &mut self,
        file: &[u8],
        wpr_meta_dma: u64,
        pmu_reserved: u64,
        packet: &mut [u8],
    ) -> Result<(), i32> {
        let fmc = fsp::parse_fmc(file).map_err(fw_errno)?;
        self.fmc.alloc_into(&mut self.dma, fmc.image.len() as u64)?;
        self.fmc.write(&mut self.dma, 0, fmc.image)?;
        self.fmc_args.alloc_into(&mut self.dma, GSP_PAGE)?;
        fsp::write_fmc_args(packet, wpr_meta_dma, self.libos.addr()).map_err(fw_errno)?;
        self.fmc_args
            .write(&mut self.dma, 0, &packet[..fsp::FMC_ARGS_BYTES])?;
        fsp::write_cot_packet(
            packet,
            &fmc,
            self.fmc.addr(),
            self.fmc_args.addr(),
            fsp::frts_offset_from_fb_end(pmu_reserved),
        )
        .map_err(fw_errno)
    }

    /// `kfspDumpDebugState_GH100`.
    #[inline(never)]
    fn fsp_dump(&self, what: &'static [u8], a: u64, b: u64) {
        let s = |i: u32| u64::from(self.rd(fsp::SCRATCH_GROUP_2 + i * 4));
        self.error(what, a, b, s(0), s(1));
        self.error(
            b"  FSP scratch 2, 3; GSP HWCFG2\0",
            s(2),
            s(3),
            u64::from(self.frd(GSP, 0x0f4)),
            0,
        );
    }

    #[inline(never)]
    fn boot(&mut self) -> Result<(), i32> {
        self.program_sysmem_flush()?;
        self.bootloader_load()?;
        self.gsprm_load()?;
        self.libos_init()?;
        self.system_info()?;
        let boot_len = self.boot.backing.bytes;
        self.layout
            .place_wpr2(boot_len, self.image_len, self.turing())
            .map_err(fw_errno)?;
        self.note(
            b"WPR2: start, heap, ELF, FRTS\0",
            self.layout.wpr2_addr,
            self.layout.heap_addr,
            self.layout.elf_addr,
            self.layout.frts_addr,
        );
        let (radix3, boot, sig) = (self.radix3.addr(), self.boot.addr(), self.sig.addr());
        let (image_len, sig_len) = (self.image_len, self.sig_len);
        let (code, data, manifest) = (
            u64::from(self.boot_code),
            u64::from(self.boot_data),
            u64::from(self.boot_manifest),
        );
        if self.is_fmc_boot() {
            use nv_rs_core::gpu::gsp_boot::{
                calculate_wpr_heap_size, init_wpr_meta_gb10b, init_wpr_meta_gh100,
                wpr_params_for_profile, Gh100WprInputs,
            };
            let profile = self.boot_id.profile().ok_or(EOPNOTSUPP)?;
            let wp = wpr_params_for_profile(&profile, false);
            let heap_size = calculate_wpr_heap_size(
                self.layout.fb_size,
                0,
                wp.heap_min_mb,
                wp.heap_max_mb,
                wp.heap_max_mb,
                wp.heap_extra_bytes,
                0,
            );
            let inp = Gh100WprInputs {
                pmu_reserved_size: wp.pmu_reserved_size as u32,
                sysmem_addr_of_radix3_elf: radix3,
                size_of_radix3_elf: image_len,
                sysmem_addr_of_bootloader: boot,
                size_of_bootloader: boot_len,
                bootloader_code_offset: code,
                bootloader_data_offset: data,
                bootloader_manifest_offset: manifest,
                sysmem_addr_of_signature: sig,
                size_of_signature: sig_len,
                non_wpr_heap_size: wp.non_wpr_heap_size,
                gsp_fw_heap_size: heap_size,
                frts_size: wp.frts_size,
                vf_partition_count: 0,
                sysmem_addr_of_crash_report: 0,
                size_of_crash_report: 0,
                sriov_enabled: false,
            };
            self.wpr = if profile.boot42_impl == 0xb {
                init_wpr_meta_gb10b(&inp)
            } else {
                init_wpr_meta_gh100(&inp)
            };
        } else {
            let layout = &self.layout;
            layout.fill_wpr_meta(
                &mut self.wpr,
                radix3,
                image_len,
                boot,
                boot_len,
                code,
                data,
                manifest,
                sig,
                sig_len,
            );
        }
        let elem = unsafe { core::slice::from_raw_parts_mut(self.elem, fw::MAX_ELEMENT_BYTES) };
        let bytes = &mut elem[..256];
        fw::zero(bytes);
        self.wpr.write_le_bytes(bytes).ok_or(EINVAL)?;
        self.wpr_meta.alloc_into(&mut self.dma, GSP_PAGE)?;
        self.wpr_meta.write(&mut self.dma, 0, bytes)?;

        let t0 = now_ns();
        let meta_dma = self.wpr_meta.addr();
        // Read-only SM Speed-Select probe (detects workstation SKUs and pre-boot external unlockers)
        // plus opt-in multi-gen (Turing/Ampere/Ada) pre-GSP FP32-accumulate Tensor unlock (#173).
        {
            use nv_rs_core::gpu::ada_tensor_unlock::{
                probe_tensor_speed_select, try_unlock_tensor_fp32_acc, AdaUnlockStatus,
                TensorFp32Rate,
            };
            let mut io = PciRegIo(self.pci);
            let gpu_id = unsafe { nv_rs_pci_gpu_id(self.pci) };
            let probe = probe_tensor_speed_select(&mut io);
            let mut final_rate = probe.rate;
            if probe.rate != TensorFp32Rate::Unknown {
                self.note(
                    b"pre-GSP tensor speed-select probe (rate, plm, ss0, readout)\0",
                    u64::from(probe.rate as u8),
                    u64::from(probe.plm),
                    u64::from(probe.ss0),
                    u64::from(probe.readout),
                );
            }
            if unsafe { nv_rs_unlock_ada_tensor() } {
                let st = try_unlock_tensor_fp32_acc(&mut io);
                let (tag, plm, ss0, ss1) = match st {
                    AdaUnlockStatus::Unlocked {
                        ss0_after,
                        ss1_after,
                        ..
                    } => {
                        final_rate = TensorFp32Rate::Full;
                        (1u8, probe.plm, ss0_after, ss1_after)
                    }
                    AdaUnlockStatus::AlreadyUnlocked => {
                        final_rate = TensorFp32Rate::Full;
                        (2u8, probe.plm, probe.ss0, probe.ss1)
                    }
                    AdaUnlockStatus::PlmLocked { plm } => (3u8, plm, probe.ss0, probe.ss1),
                    AdaUnlockStatus::UnsupportedArch { arch } => (4u8, arch, 0, 0),
                    AdaUnlockStatus::BusError => {
                        final_rate = TensorFp32Rate::Unknown;
                        (5u8, 0, 0, 0)
                    }
                };
                unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, tag, plm, ss0, ss1);
                }
                self.note(
                    b"pre-GSP tensor speed-select (status, plm, ss0, ss1)\0",
                    u64::from(tag),
                    u64::from(plm),
                    u64::from(ss0),
                    u64::from(ss1),
                );
            }
            unsafe {
                nv_rs_rmapi_set_tensor_fp32_rate(gpu_id, final_rate as u8);
            }
        }
        // Opt-in PCIe link-speed override (Gen1->Gen2/Gen3/Gen4 for CMP/legacy hosts, #168).
        {
            let mut io = PciRegIo(self.pci);
            if let Some((before, target, after)) =
                crate::adapter_start::apply_opt_in_pcie_gen_override(
                    self.pci,
                    &mut io,
                    nv_rs_core::gpu::pcie_bif::PcieSpeed::Gen4,
                    sleep_us,
                )
            {
                self.note(
                    b"PCIe link speed override (before, target, after)\0",
                    before as u64,
                    target as u64,
                    after as u64,
                    0,
                );
            }
        }
        if fsp::boots_through_fsp(self.fw_family) {
            self.fsp_boot(meta_dma)?;
        } else if self.is_fmc_boot() {
            // Hopper (GH100) & Blackwell (GB10x/GB20x): FMC BootROM handshake (`_nv041419rm` / `_nv041222rm`).
            let mut io = PciRegIo(self.pci);
            nv_rs_core::gpu::gsp_boot::reset_gsp_falcon_gh100(&mut io).map_err(|_| EIO)?;
            let args = nv_rs_core::gpu::gsp_boot::GspRiscvBootstrapArgs {
                class: nv_rs_core::gpu::gsp_boot::GspBootstrapClass::Gh100Blackwell,
                wpr_meta_dma: meta_dma,
                libos_args_dma: self.libos.addr(),
                bootloader_dma: boot,
                bootloader_code_offset: self.boot_code,
                bootloader_data_offset: self.boot_data,
                bootloader_manifest_offset: self.boot_manifest,
                os_version: 0,
                cc_scratch_val: 0,
            };
            nv_rs_core::gpu::gsp_boot::bootstrap_riscv_os_early(&mut io, &args).map_err(|_| EIO)?;
            let mut fmc_ok = false;
            let fmc_end = now_ns() + 5_000_000_000;
            loop {
                match nv_rs_core::gpu::gsp_boot::poll_gh100_bcr_boot_done(&mut io, meta_dma) {
                    Ok(true) => {
                        fmc_ok = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        self.dump(b"FMC boot error\0");
                        return Err(EIO);
                    }
                }
                if now_ns() > fmc_end {
                    break;
                }
                sleep_us(1000);
            }
            if !fmc_ok {
                self.dump(b"FMC boot timed out\0");
                return Err(ETIMEDOUT);
            }
            self.fwr(GSP, 0x040, self.libos.addr() as u32);
            self.fwr(GSP, 0x044, (self.libos.addr() >> 32) as u32);
            self.fwr(GSP, 0x080, 0);
        } else {
            self.run_ad10x_scrubber_if_needed()?;
            self.fwsec_frts()?;
            self.reset_riscv().map_err(|e| {
                self.error(b"GSP reset into RISC-V\0", e as u64, 0, 0, 0);
                e
            })?;
            self.fwr(GSP, 0x040, self.libos.addr() as u32);
            self.fwr(GSP, 0x044, (self.libos.addr() >> 32) as u32);
            let (m0, m1) = self.run(0, SEC2, meta_dma as u32, Some((meta_dma >> 32) as u32))?;
            if m0 != 0 {
                self.error(
                    b"booter-load: mailbox (mbox0, mbox1)\0",
                    u64::from(m0),
                    u64::from(m1),
                    0,
                    0,
                );
                self.dump(b"booter-load failed\0");
                return Err(EIO);
            }
            self.fwr(GSP, 0x080, 0); // the bootloader's appVersion
                                     // kgspBootstrap_TU102: running, or already suspended waiting for us (LIBOS_INTERRUPT_PROCESSOR_SUSPENDED)
            if !self.riscv_active() && self.frd(GSP, 0x040) != 0x8000_0000 {
                self.dump(b"RISC-V not active after booter-load\0");
                return Err(EIO);
            }
        }
        self.running = true;
        let seq = u32::MAX; // GSP_INIT_DONE is an event; it carries no sequence of ours
        let mut none = [0u8; 0];
        match self.wait(
            function::EVENT_GSP_INIT_DONE,
            seq,
            &mut none,
            INIT_DONE_TIMEOUT_MS,
        ) {
            Ok((res, _)) => {
                self.note(
                    b"GSP-RM up: ms after booter-load, result\0",
                    (now_ns() - t0) / 1_000_000,
                    u64::from(res),
                    0,
                    0,
                );
                // GSP_INIT_DONE carries GSP-RM's init status: a failed init (e.g. NV_ERR_INVALID_STATE 0x40) answers
                // no RPC afterwards, so the first one would only time out
                if res != 0 {
                    self.running = false;
                    self.dump(b"GSP_INIT_DONE reported an error\0");
                    return Err(EIO);
                }
            }
            Err(e) => {
                self.running = false;
                self.dump(b"no GSP_INIT_DONE\0");
                return Err(e);
            }
        }
        // the VBIOS copy is no longer needed (FWSEC-SB is built)
        if !self.vbios.is_null() {
            unsafe { nv_rs_clock_store_free(self.vbios.cast()) };
            self.vbios = ptr::null_mut();
        }
        // Opt-in GA100 (A100 / CMP 170HX) post-GSP HBM2e clock override (default 0=leave unchanged, #170).
        if self.fw_family == nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily::Ga100 {
            self.apply_opt_in_ga100_hbm()?;
        }
        Ok(())
    }
    #[inline(never)]
    fn apply_opt_in_ga100_hbm(&mut self) -> Result<(), i32> {
        use nv_rs_core::gpu::hbm_clock::{
            effective_hbm_ndiv_for_bdf, set_hbm_ndiv_for_profile, HbmArch, HbmUnlockStatus,
            PROFILE_GA100,
        };
        let global_ndiv = unsafe { nv_rs_ga100_hbm_ndiv() };
        let mut map_buf = core::mem::MaybeUninit::<[u8; 256]>::uninit();
        let map_len =
            unsafe { nv_rs_ga100_hbm_ndiv_map_copy(map_buf.as_mut_ptr().cast::<u8>(), 256) }
                .min(256);
        let mut dom = 0u16;
        let mut bus = 0u8;
        let mut dev = 0u8;
        let mut func = 0u8;
        let target = if map_len > 0
            && unsafe { nv_rs_pci_bdf(self.pci, &mut dom, &mut bus, &mut dev, &mut func) }
        {
            let slice =
                unsafe { core::slice::from_raw_parts(map_buf.as_ptr().cast::<u8>(), map_len) };
            effective_hbm_ndiv_for_bdf(global_ndiv, slice, dom, bus, dev, func)
        } else if global_ndiv > u32::from(u8::MAX) {
            u8::MAX
        } else {
            global_ndiv as u8
        };
        if target == 0 {
            return Ok(());
        }
        let mut io = PciRegIo(self.pci);
        match set_hbm_ndiv_for_profile(&mut io, &PROFILE_GA100, target, busy_us) {
            HbmUnlockStatus::Unlocked { from, to, lock_us } => {
                self.ga100_hbm_baseline = from.0;
                unsafe {
                    nv_rs_hbm_clock_arch_log(
                        HbmArch::Ga100.log_id(),
                        from.khz(),
                        to.khz(),
                        u32::from(from.ndiv()),
                        u32::from(to.ndiv()),
                        lock_us,
                    );
                }
                Ok(())
            }
            HbmUnlockStatus::FailedUnverified { from } => {
                self.ga100_hbm_baseline = from.0;
                self.error(
                    b"load: GA100 HBM rollback unverified; failing boot and retaining baseline\0",
                    u64::from(from.0),
                    u64::from(target),
                    0,
                    0,
                );
                Err(EIO)
            }
            _ => Ok(()),
        }
    }
    #[inline(never)]
    fn dump(&self, when: &'static [u8]) {
        let (status, more) = if self.turing() {
            (0x240, 0x268)
        } else {
            (0x388, 0x400)
        };
        self.error(
            when,
            u64::from(self.rd(GSP + RV + status)),
            u64::from(self.rd(GSP + RV + more)),
            u64::from(self.rd(GSP + 0x040)),
            u64::from(self.rd(SEC2 + 0x040)),
        );
        self.error(
            b"  WPR2 lo, hi; FRTS error; 0x1180f8\0",
            u64::from(self.rd(0x1f_a824)),
            u64::from(self.rd(0x1f_a828)),
            u64::from(self.rd(0x1438)),
            u64::from(self.rd(0x11_80f8)),
        );
    }

    // ---- unload ----

    /// GSP-RM unload, FWSEC-SB, Booter Unload; then both falcons are reset. Returns whether the falcons are known
    /// to be stopped (only then may the system memory they used be freed).
    #[inline(never)]
    fn unload(&mut self) -> bool {
        if self.rd(0) == u32::MAX {
            self.error(b"unload: BAR0 reads all-ones (device gone)\0", 0, 0, 0, 0);
            self.running = false;
            return true;
        }
        if self.ga100_hbm_baseline != 0 {
            let mut io = PciRegIo(self.pci);
            if nv_rs_core::gpu::hbm_clock::restore_hbm_for_profile(
                &mut io,
                &nv_rs_core::gpu::hbm_clock::PROFILE_GA100,
                nv_rs_core::gpu::hbm_clock::HbmCoeff(self.ga100_hbm_baseline),
                busy_us,
            ) {
                self.ga100_hbm_baseline = 0;
            } else {
                self.error(
                    b"unload: GA100 HBM baseline restore failed (retaining baseline)\0",
                    u64::from(self.ga100_hbm_baseline),
                    0,
                    0,
                    0,
                );
            }
        }
        if self.running {
            let un = [0u8; 8]; // rpc_unloading_guest_driver_v1F_07: bInPMTransition 0, bGc6Entering 0, newLevel 0
            let mut none = [0u8; 0];
            let r = self.rpc(function::UNLOADING_GUEST_DRIVER, &un, &mut none);
            if !poll_sleep(2_000_000, || self.frd(GSP, 0x040) == 0x8000_0000) {
                self.error(
                    b"unload: GSP mailbox0 after UNLOADING_GUEST_DRIVER (want 80000000)\0",
                    u64::from(self.frd(GSP, 0x040)),
                    r.err().unwrap_or(0) as u64,
                    0,
                    0,
                );
            }
            self.running = false;
        }
        // a Turing boot that stopped before FWSEC-FRTS, or a GB20x boot before its message to the FSP (no FMC file), gave
        // no falcon an address and set up no WPR2
        if (self.turing() || fsp::boots_through_fsp(self.fw_family)) && !self.frts_started {
            return true;
        }
        let mut booter_unload_ok = true;
        if !self.is_fmc_boot()
            && (self.rd(0x1f_a828) >> 4) != 0
            && (self.turing() || self.booter_unload.buf.live)
        {
            let _ = self.reset(GSP);
            if self.fwsec_sb.buf.live {
                let r = self.run(2, GSP, 0, None);
                self.note(
                    b"fwsec-sb: result, status\0",
                    r.err().unwrap_or(0) as u64,
                    u64::from(self.rd(0x1400 + 0x15 * 4) & 0xffff),
                    0,
                    0,
                );
            }
            let r = self.run(1, SEC2, 0xff, Some(0xff));
            let wpr2_lo = self.rd(0x1f_a824);
            let wpr2_hi = self.rd(0x1f_a828);
            // kgspExecuteBooterUnloadIfNeeded_TU102: mailbox 0 is 0 and WPR2 is down.
            match r {
                Err(e) => {
                    booter_unload_ok = false;
                    self.error(
                        b"booter-unload: transport failed (errno, WPR2 lo, hi)\0",
                        e as u64,
                        u64::from(wpr2_lo),
                        u64::from(wpr2_hi),
                        0,
                    );
                }
                Ok((m0, m1)) => match fw::classify_booter_unload(m0, wpr2_lo, wpr2_hi) {
                    fw::BooterUnloadOutcome::Clean => {
                        self.note(
                            b"booter-unload: result, WPR2 lo, hi\0",
                            0,
                            u64::from(wpr2_lo),
                            u64::from(wpr2_hi),
                            0,
                        );
                    }
                    fw::BooterUnloadOutcome::MailboxError(code) => {
                        booter_unload_ok = false;
                        self.error(
                            b"booter-unload: failed (mbox0, mbox1, WPR2 lo, hi)\0",
                            u64::from(code),
                            u64::from(m1),
                            u64::from(wpr2_lo),
                            u64::from(wpr2_hi),
                        );
                    }
                    fw::BooterUnloadOutcome::Wpr2StillUp { lo, hi } => {
                        booter_unload_ok = false;
                        self.error(
                            b"booter-unload: WPR2 still up after unload (lo, hi)\0",
                            u64::from(lo),
                            u64::from(hi),
                            0,
                            0,
                        );
                    }
                },
            }
        }
        if fsp::boots_through_fsp(self.fw_family) {
            // kgspTeardown_GH100: the FMC ends GSP-RM and halts the core (RISCV_CPUCTL.HALTED); nothing is reset here
            let halted = poll_sleep(2_000_000, || {
                let v = self.frd(GSP, RV + 0x388);
                v != u32::MAX && v & 0x10 != 0
            });
            let values = [RV + 0x388, 0x040, 0x044].map(|r| u64::from(self.frd(GSP, r)));
            self.note(
                b"unload: GSP halted, RISCV_CPUCTL, mailbox 0, 1\0",
                u64::from(halted),
                values[0],
                values[1],
                values[2],
            );
            return halted;
        }
        if self.is_fmc_boot() {
            // Wait for GSP RISC-V core to halt/idle after UNLOADING_GUEST_DRIVER before resetting falcon.
            let _ = poll_sleep(500_000, || {
                self.frd(GSP, RV + 0x388) & 0x80 == 0 || self.frd(GSP, 0x040) == 0x8000_0000
            });
            let mut io = PciRegIo(self.pci);
            return nv_rs_core::gpu::gsp_boot::reset_gsp_falcon_gh100(&mut io).is_ok();
        }
        // the falcons must not touch system memory any more: both reset and their state checked
        let gsp = self.reset(GSP);
        let sec2 = self.reset(SEC2);
        if gsp.is_err() || sec2.is_err() {
            self.error(
                b"unload: falcon reset failed (GSP, SEC2): system memory kept\0",
                gsp.err().unwrap_or(0) as u64,
                sec2.err().unwrap_or(0) as u64,
                0,
                0,
            );
            return false;
        }
        booter_unload_ok
    }
    #[inline(never)]
    fn free_all(&mut self) {
        self.shm_cpu = ptr::null_mut();
        self.shm_bytes = 0;
        let dma = &mut self.dma;
        for hs in [
            &mut self.booter_load,
            &mut self.booter_unload,
            &mut self.fwsec_sb,
            &mut self.frts,
        ] {
            hs.buf.free(dma);
        }
        for b in [
            &mut self.boot,
            &mut self.sig,
            &mut self.radix3,
            &mut self.wpr_meta,
            &mut self.libos,
            &mut self.rmargs,
            &mut self.shm,
            &mut self.sysmem_flush,
            &mut self.fmc,
            &mut self.fmc_args,
        ] {
            b.free(dma);
        }
        for b in self.logs.iter_mut() {
            b.free(dma);
        }
        for b in self.image.iter_mut() {
            b.free(dma);
        }
    }

    fn release_os(&mut self) {
        if !self.vbios.is_null() {
            unsafe { nv_rs_clock_store_free(self.vbios.cast()) };
            self.vbios = ptr::null_mut();
        }
        if !self.elem.is_null() {
            unsafe { nv_rs_clock_store_free(self.elem.cast()) };
            self.elem = ptr::null_mut();
        }
    }

    /// Ends GSP-RM and frees what can be freed: system memory only once the falcons are stopped (otherwise it is
    /// kept: a leak rather than a device writing into reused pages), then bus mastering and the DMA context.
    /// Reports both DMA closure and any unrestored GA100 HBM baseline so callers quarantine the slot rather
    /// than silently dropping an unrestored clock state.
    #[inline(never)]
    pub fn fini(&mut self) -> FiniStatus {
        let stopped = self.unload();
        if stopped {
            if self.bus_master {
                unsafe { nv_rs_pci_bus_master(self.pci, false) };
                self.bus_master = false;
            }
            // the falcons are stopped: point the flush registers away from the page before it is freed, so no stale
            // IOVA is left for a later flush (a fault under a translating IOMMU)
            if self.sysmem_flush.live && self.rd(0) != u32::MAX {
                if fsp::boots_through_fsp(self.fw_family) {
                    let _ = fsp::program_sysmem_flush(&mut PciRegIo(self.pci), 0);
                } else {
                    self.wr(0x10_0c10, 0);
                    if !self.turing() {
                        self.wr(0x10_0c40, 0);
                    }
                }
            }
            self.free_all();
            if self.dma_open && self.dma.close_in_place().is_ok() {
                self.dma_open = false;
            }
        }
        self.release_os();
        FiniStatus {
            dma_closed: !self.dma_open,
            pending_hbm_baseline: self.ga100_hbm_baseline,
        }
    }
}

/// Outcome of `Ga10xGsp::fini()` returned to teardown/boot error paths.
#[derive(Clone, Copy)]
pub(crate) struct FiniStatus {
    pub dma_closed: bool,
    pub pending_hbm_baseline: u32,
}

/// Retries restoring a pending GA100 HBMPLL stock baseline coefficient directly over BAR0
/// and returns `true` only after silicon canary check, PLL lock, and readback verification.
#[inline(never)]
pub(crate) fn retry_ga100_hbm_baseline_restore(pci: *mut c_void, baseline: u32) -> bool {
    if pci.is_null() || baseline == 0 {
        return false;
    }
    let mut io = PciRegIo(pci);
    nv_rs_core::gpu::hbm_clock::restore_hbm_for_profile(
        &mut io,
        &nv_rs_core::gpu::hbm_clock::PROFILE_GA100,
        nv_rs_core::gpu::hbm_clock::HbmCoeff(baseline),
        |us| unsafe { nv_rs_os_busy_us(us) },
    )
}

/// Boots GSP-RM on the GA10x or Turing GPU at `pci`. On failure everything is undone (as far as the
/// hardware allows); returns `Err((errno, dma_leaked, pending_hbm_baseline))` so the caller can
/// quarantine the GPU slot whenever falcons could not be confirmed stopped or a GA100 HBM baseline
/// remains unrestored.
pub(crate) fn boot(pci: *mut c_void) -> Result<Heap<Ga10xGsp>, (i32, bool, u32)> {
    // Safety: every field of Ga10xGsp is valid all-zero (integers, bools, raw pointers, `LinuxDma` = no context).
    let mut h = unsafe { Heap::<Ga10xGsp>::zeroed() }.ok_or((ENOMEM, false, 0))?;
    let g = h.get();
    Ga10xGsp::new_into(g, pci);
    // master's `gsp_abi` picks the firmware and the framing of gsp_bringup's path; this one boots a 580 GSP-RM
    // (580.196.07 on TU102 / TU116 / GA102 when driver_version is 580.196.07, else 580.178.04; its .fwversion is
    // checked) and speaks that ABI whatever `gsp_abi` says, so userspace must match driver_version
    if crate::gsp_bringup::gsp_abi() != nv_rs_core::gpu::gsp_rpc::GspAbiVersion::R580 {
        note(
            pci,
            b"GSP-RM 580 (gsp_abi is for gsp_bringup's path, not this one; driver_version picks 580.178.04 or 580.196.07)\0",
            0,
            0,
            0,
            0,
        );
    }
    // GA10x addresses 47 bits. nvdriver's probe holds the device at 32 bits for its lifetime: widen the streaming
    // mask first, or the system memory of every client (mapped per page with the DMA API) would be bounced through
    // swiotlb. The coherent mask stays at the probe's width, so our own buffers come from below 4 GiB (a 47-bit context
    // is refused while the probe's 32-bit lease holds: the 32-bit one is taken then).
    let widen = unsafe { nv_rs_pci_widen_dma(pci, 47) };
    if widen != 0 {
        error(
            pci,
            b"DMA mask not widened to 47 bits (error): staying at the probe's\0",
            widen as u64,
            0,
            0,
            0,
        );
    }
    let dma = match unsafe { LinuxDma::from_owned_pci(pci, 47) } {
        Ok(d) => Ok(d),
        Err(e) if e.0 == EBUSY => unsafe { LinuxDma::from_owned_pci(pci, 32) },
        Err(e) => Err(e),
    };
    g.dma = dma.map_err(|e| {
        error(pci, b"DMA context\0", e.0 as u64, 0, 0, 0);
        (e.0, false, 0)
    })?;
    g.dma_open = true;
    // Turing turns bus mastering on only once FWSEC-FRTS is about to run (`fwsec_frts`), so a refusal before it
    // leaves the device as it was
    let boot_id = nv_rs_core::gpu::chip_arch::BootId::from_pmc_boot(g.regs.rd(0), g.regs.rd(0xa00));
    if !fw::is_turing(GspFirmwareChipFamily::from_boot_id(&boot_id)) {
        unsafe { nv_rs_pci_bus_master(pci, true) };
        g.bus_master = true;
    }
    let r = g.init().and_then(|()| g.boot());
    if let Err(e) = r {
        error(pci, b"boot failed\0", e as u64, 0, 0, 0);
        let fini = g.fini();
        let dma_leaked = !fini.dma_closed;
        if dma_leaked {
            // system memory kept on purpose (the falcons were not confirmed stopped): leak the state
            let _ = h.into_raw();
        }
        return Err((e, dma_leaked, fini.pending_hbm_baseline));
    }
    Ok(h)
}
