//! Live-ready Turing–Blackwell GSP-RM firmware loader, boot handshake driver,
//! and persistent RPC forwarding bridge (`GspRpcSession`).
//!
//! Pre-GSP architectures (Maxwell, Pascal, Volta) remain on the pre-GSP first-open
//! path in `adapter_start.rs`. Turing (`TU10x`/`TU11x`), Ampere (`GA10x`),
//! Ada (`AD10x`), Hopper (`GH100`), and Blackwell (`GB10x`/`GB20x`) route here via
//! `BootId::from_pmc_boot(pmc_boot_0, pmc_boot_42)`.
//!
//! REA symbols wired from `nv-kernel.o_binary` (580.178.04):
//! - `_nv054965rm` / `_nv054967rm`: `rpc_message_header_v` init
//! - `_nv000343rm` / `_nv000342rm`: `GspMsgQueueSendCommand` / `ReceiveStatusMessage`
//! - `_nv013893rm`: `CONTINUATION_RECORD` (`0x47`) fragmentation (send side only, #60)
//! - `_nv041450rm`: `kgspWaitForRmInitDone` (`GSP_INIT_DONE` `0x1001`, `GSP_RUN_CPU_SEQUENCER` `0x1002`, `GSP_POST_NOCAT_RECORD` `0x1020`)
//! - `_nv054434rm`: `ALLOC_ROOT` (`0x02`)
//! - `_nv054866rm`: `rpcRmApiAlloc` (`GSP_RM_ALLOC` `0x67`)
//! - `_nv054869rm`: `rpcRmApiControl` (`GSP_RM_CONTROL` `0x4c`)
//! - `_nv054889rm`: `rpcRmApiFree` (`FREE` `0x0a`)
//! - `_nv054887rm`: `rpcRmApiDupObject` (`DUP_OBJECT` `0x15`)
//! - `_nv054844rm`: `rpcMapMemoryDma` (`MAP_MEMORY_DMA` `0x0e`)
//! - `_nv054924rm`: `UNLOADING_GUEST_DRIVER` v1 (`0x2f`)
use crate::{
    dma::LinuxDma,
    gpu::{GpuLease, LockedGpuRegisters},
};
use core::{ffi::c_void, mem, ptr, ptr::NonNull};
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    dma::{Backend, Backing, DeviceMapping},
    gpu::{
        chip_arch::{ArchFamily, BootId},
        gsp_boot::{
            reset_gsp_falcon_applies_to, GspFirmwareChipFamily, GspFwWprMeta,
            GspRadix3Layout, PageRun,
        },
        gsp_image,
        gsp_rpc::{
            event, func, ContinuationAssembler, DupObjectPayload, FreePayload, GspAbiVersion,
            GspPostNocatRecord, MapMemoryDmaPayload, RmAllocHeader, RmControlHeader,
            UnloadingGuestDriverPayload, ALLOC_ROOT_PAYLOAD_BYTES, DEFAULT_GSP_ABI,
            DUP_OBJECT_PAYLOAD_BYTES, FREE_PAYLOAD_BYTES, MAP_MEMORY_DMA_PAYLOAD_BYTES,
            MSG_ELEM_HDR_620_NO_ENC, MSG_ELEM_HEADER_BYTES, MSG_PAGE_BYTES, RM_ALLOC_HEADER_BYTES,
            RM_CONTROL_HEADER_BYTES, RPC_HEADER_BYTES, UNLOADING_GUEST_DRIVER_V1_BYTES,
        },
        gsp_sequencer::SequencerHost,
        gsp_transport::{self, GspBootConfig, RingIndices, PRIMARY_QUEUE_ID},
        registers::RegisterIo,
    },
};

const GSP_RING_PAGES: u32 = 4;
const GSP_RING_BYTES: usize = (GSP_RING_PAGES as usize) * MSG_PAGE_BYTES;
const GSP_SCRATCH_BYTES: usize = 2 * MSG_PAGE_BYTES;
/// Maximum payload bytes buffered in the heap-allocated `GspWorkspace` per RPC call
/// (64 KiB covers up to the 54,352-byte `0x2080a612` R620 control via `CONTINUATION_RECORD`).
pub const GSP_MAX_RPC_PAYLOAD: usize = 16 * MSG_PAGE_BYTES;
/// Per-packet RPC chunk cap (`MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES = 0xfd0`) so
/// every packet fits in one 4 KiB ring slot and larger payloads exercise `CONTINUATION_RECORD`.
pub const GSP_PACKET_MAX_RPC_BYTES: usize = MSG_PAGE_BYTES - MSG_ELEM_HEADER_BYTES;
const GSP_WPR_META_DMA_BYTES: u64 = 0x1000;
/// Size of one radix3 firmware-data run. 580.178.04 asks `memdescCreate` for
/// `NV_MEMORY_NONCONTIGUOUS` and fills the level-2 entries from `memdescGetPhysAddrs`, so the
/// run size is only an allocator choice: this keeps the ~30 MB `.fwimage` from ever needing a
/// single contiguous allocation while staying far below the per-context DMA slot count.
const GSP_RADIX3_CHUNK_BYTES: u64 = 0x20_0000;
/// Runs needed to cover 64 MiB of firmware data at [`GSP_RADIX3_CHUNK_BYTES`].
const GSP_RADIX3_MAX_CHUNKS: usize = 32;
const GSP_DEFAULT_FB_SIZE: u64 = 16u64 << 30;
const GSP_BOOT_POLL_ITERS: u32 = 100_000;
const GSP_RPC_POLL_ITERS: u32 = 100_000;
const MAX_GSP_SESSIONS: usize = 8;

const NOTE_GSP_STAGE: u32 = 0x4753_0001;
const NOTE_GSP_FAMILY: u32 = 0x4753_0002;
const NOTE_GSP_FW_STATUS: u32 = 0x4753_0003;
const NOTE_GSP_SEQ_CMDS: u32 = 0x4753_0004;
const NOTE_GSP_UNLOAD: u32 = 0x4753_0005;

static mut GSP_ABI: GspAbiVersion = DEFAULT_GSP_ABI;

/// Sets the active GSP-RM wire protocol ABI (`620` -> `R620` MCTP+NVDM, `580` -> `R580` legacy).
pub fn set_gsp_abi(abi: GspAbiVersion) {
    unsafe {
        *ptr::addr_of_mut!(GSP_ABI) = abi;
    }
}

/// Returns the active GSP-RM wire protocol ABI (default: `GspAbiVersion::R620` = `620.70.06`).
pub fn gsp_abi() -> GspAbiVersion {
    unsafe { *ptr::addr_of!(GSP_ABI) }
}

unsafe extern "C" {
    fn nv_rs_firmware_request(
        pci: *mut c_void,
        name: *const u8,
        data: *mut *const u8,
        size: *mut usize,
        handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_firmware_release(handle: *mut c_void);
    fn nv_rs_clock_store_alloc(bytes: usize) -> *mut c_void;
    fn nv_rs_clock_store_free(pointer: *mut c_void) -> i32;
    fn nv_rs_bringup_note(pci: *mut c_void, code: u32, value: u32);
    fn nv_rs_os_busy_us(microseconds: u32);
    fn nv_rs_pci_gpu_id(pci: *mut c_void) -> u32;
    fn nv_rs_pci_read32(pci: *mut c_void, offset: u64, value: *mut u32) -> i32;
    fn nv_rs_pci_write32(pci: *mut c_void, offset: u64, value: u32) -> i32;
    fn nv_rs_unlock_ada_tensor() -> bool;
    fn nv_rs_ada_tensor_unlock_log(gpu_id: u32, status: u8, plm: u32, ss0: u32, ss1: u32);
    fn nv_rs_dyn_bar1_p2p() -> bool;
    fn nv_rs_unpriv_profiling() -> bool;
    fn nv_rs_disable_ecc() -> bool;
}

#[inline]
fn zero_bytes_novec(dst: &mut [u8]) {
    let mut i = 0usize;
    while i < dst.len() {
        dst[i] = core::hint::black_box(0);
        i += 1;
    }
}

#[inline]
fn copy_bytes_novec(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    let mut i = 0usize;
    while i < n {
        dst[i] = core::hint::black_box(src[i]);
        i += 1;
    }
}

#[inline]
fn rd_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn rd_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

#[inline]
fn wr_u32_le(buf: &mut [u8], off: usize, val: u32) {
    let b = val.to_le_bytes();
    buf[off] = b[0];
    buf[off + 1] = b[1];
    buf[off + 2] = b[2];
    buf[off + 3] = b[3];
}

#[inline]
fn wr_u64_le(buf: &mut [u8], off: usize, val: u64) {
    let b = val.to_le_bytes();
    let mut i = 0usize;
    while i < 8 {
        buf[off + i] = b[i];
        i += 1;
    }
}

struct LoadedGspFirmware {
    handle: NonNull<c_void>,
    data: NonNull<u8>,
    size: usize,
}

impl LoadedGspFirmware {
    unsafe fn request(pci: *mut c_void, family: GspFirmwareChipFamily) -> Result<Self, i32> {
        unsafe {
            // One candidate per release the session's ABI is defined for: R580 has one,
            // R620 has 620.70.06 and then 620.73.04. A host installs one of them, so the
            // first path that loads wins; -ENOENT on a missing one is expected.
            let mut last = -95;
            for release in gsp_image::releases_for_abi(gsp_abi()) {
                let Some(name) = gsp_image::firmware_filename_cstr_for_release(family, *release)
                else {
                    continue;
                };
                let mut data = ptr::null();
                let mut size = 0usize;
                let mut handle = ptr::null_mut();
                let err =
                    nv_rs_firmware_request(pci, name.as_ptr(), &mut data, &mut size, &mut handle);
                if err != 0 {
                    last = err;
                    continue;
                }
                let (Some(handle), Some(data)) =
                    (NonNull::new(handle), NonNull::new(data.cast_mut()))
                else {
                    if !handle.is_null() {
                        nv_rs_firmware_release(handle);
                    }
                    return Err(-5);
                };
                return Ok(Self { handle, data, size });
            }
            Err(last)
        }
    }

    #[inline(never)]
    unsafe fn request_path(pci: *mut c_void, path: &str) -> Result<Self, i32> {
        let raw = path.as_bytes();
        if raw.is_empty() || raw.len() >= 96 {
            return Err(-22);
        }
        let mut buf = core::mem::MaybeUninit::<[u8; 96]>::uninit();
        let dst = buf.as_mut_ptr().cast::<u8>();
        for (i, &b) in raw.iter().enumerate() {
            unsafe { ptr::write_volatile(dst.add(i), b) };
        }
        unsafe { ptr::write_volatile(dst.add(raw.len()), 0) };
        let mut data = ptr::null();
        let mut size = 0usize;
        let mut handle = ptr::null_mut();
        let err = unsafe {
            nv_rs_firmware_request(pci, dst.cast_const(), &mut data, &mut size, &mut handle)
        };
        if err != 0 {
            return Err(err);
        }
        let (Some(handle), Some(data)) = (NonNull::new(handle), NonNull::new(data.cast_mut()))
        else {
            if !handle.is_null() {
                unsafe { nv_rs_firmware_release(handle) };
            }
            return Err(-5);
        };
        Ok(Self { handle, data, size })
    }

    fn bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.data.as_ptr(), self.size) }
    }
}

impl Drop for LoadedGspFirmware {
    fn drop(&mut self) {
        unsafe { nv_rs_firmware_release(self.handle.as_ptr()) };
    }
}

/// Heap-allocated workspace keeping kernel stack frames well below 1,024 bytes.
pub(crate) struct GspWorkspace {
    wpr_meta: GspFwWprMeta,
    wpr_bytes: [u8; 256],
    cmdq: [u8; GSP_RING_BYTES],
    msgq: [u8; GSP_RING_BYTES],
    scratch: [u8; GSP_SCRATCH_BYTES],
    payload_page: [u8; 0x1000],
    // Boot payload buffers live on the heap so `boot_gsp_rm`'s frame stays under 1 KiB.
    /// Page tables only; the firmware data pages are the chunks below.
    radix3_dma: Option<DmaBuffer>,
    /// `.fwimage` data pages, allocated as [`GSP_RADIX3_CHUNK_BYTES`] runs.
    radix3_data: [Option<DmaBuffer>; GSP_RADIX3_MAX_CHUNKS],
    /// Device address and length of each `radix3_data` run, for the level-2 PTEs.
    radix3_runs: [PageRun; GSP_RADIX3_MAX_CHUNKS],
    signature_dma: Option<DmaBuffer>,
    crash_report_dma: Option<DmaBuffer>,
    bootloader_dma: Option<DmaBuffer>,
    /// `sizeOfBootloader`: the raw ucode image length, not the padded allocation.
    bootloader_bytes: u64,
    tx_payload: [u8; GSP_MAX_RPC_PAYLOAD],
    rx_payload: [u8; GSP_MAX_RPC_PAYLOAD],
}

struct HeapWorkspace(NonNull<GspWorkspace>);

impl HeapWorkspace {
    fn allocate() -> Result<Self, i32> {
        let raw = unsafe { nv_rs_clock_store_alloc(mem::size_of::<GspWorkspace>()) }
            .cast::<GspWorkspace>();
        NonNull::new(raw).map(Self).ok_or(-12)
    }

    fn as_mut(&mut self) -> &mut GspWorkspace {
        unsafe { self.0.as_mut() }
    }

    fn into_raw(self) -> *mut GspWorkspace {
        let ptr = self.0.as_ptr();
        mem::forget(self);
        ptr
    }
}

impl Drop for HeapWorkspace {
    fn drop(&mut self) {
        let _ = unsafe { nv_rs_clock_store_free(self.0.as_ptr().cast()) };
    }
}

struct DmaBuffer {
    backing: Backing,
    mapping: DeviceMapping,
}

impl DmaBuffer {
    fn allocate(dma: &mut LinuxDma, bytes: u64) -> Result<Self, i32> {
        let backing = dma.allocate(bytes, 0x1000).map_err(|e| e.0)?;
        let mapping = match dma.map(&backing) {
            Ok(m) => m,
            Err(e) => {
                let _ = dma.release(&backing);
                return Err(e.0);
            }
        };
        Ok(Self { backing, mapping })
    }

    fn release(self, dma: &mut LinuxDma) {
        let _ = dma.unmap(&self.backing, &self.mapping);
        let _ = dma.release(&self.backing);
    }
}

/// Releases the scattered firmware-data pages.
#[inline(never)]
fn release_radix3_data(chunks: &mut [Option<DmaBuffer>], dma: &mut LinuxDma) {
    for chunk in chunks.iter_mut() {
        if let Some(b) = chunk.take() {
            b.release(dma);
        }
    }
}

/// Allocates the radix3, signature, crash-report and bootloader buffers into the heap
/// workspace and fills them (`kgspCreateRadix3`, `_kgspCreateSignatureMemdesc`, CrashCat
/// queue, `kgspPrepareBootBinaryImage`).
#[inline(never)]
fn prepare_boot_payload_dma(
    ws: &mut GspWorkspace,
    dma: &mut LinuxDma,
    fw_bytes: &[u8],
    boot_id: nv_rs_core::gpu::chip_arch::BootId,
    ext_bootloader: Option<&[u8]>,
) -> Result<(), i32> {
    let fw_family = nv_rs_core::gpu::gsp_boot::GspFirmwareChipFamily::from_boot_id(&boot_id);
    let bundled_ucode = nv_rs_core::gpu::gsp_ucode::bootloader_for(fw_family);
    let bootloader_len = match (bundled_ucode, ext_bootloader) {
        (Some(u), _) => u.image.len(),
        (None, Some(bytes)) if !bytes.is_empty() => bytes.len(),
        _ => return Err(-2), // -ENOENT: bootloader firmware file missing
    };
    let sizes = gsp_transport::boot_payload_sizes(fw_bytes, boot_id, false, gsp_abi())
        .map_err(status_errno)?;
    let layout = GspRadix3Layout::compute(sizes.fwimage_bytes).ok_or(-22)?;
    // Page tables stay one small contiguous allocation; only the firmware data pages are
    // scattered, and the level-2 entries carry each page's real address.
    let radix3 = DmaBuffer::allocate(dma, layout.pt_bytes)?;
    // The run list lives in the heap workspace: 32 entries on this frame would blow the
    // 1 KiB budget, and moving an array of them lowers to `memcpy`, which the module gate
    // rejects.
    for chunk in ws.radix3_data.iter_mut() {
        *chunk = None;
    }
    let mut run_count = 0usize;
    let mut remaining = layout.num_pages * 0x1000;
    while remaining != 0 {
        if run_count == GSP_RADIX3_MAX_CHUNKS {
            release_radix3_data(&mut ws.radix3_data, dma);
            radix3.release(dma);
            return Err(-12);
        }
        let bytes = remaining.min(GSP_RADIX3_CHUNK_BYTES);
        let chunk = match DmaBuffer::allocate(dma, bytes) {
            Ok(b) => b,
            Err(e) => {
                release_radix3_data(&mut ws.radix3_data, dma);
                radix3.release(dma);
                return Err(e);
            }
        };
        ws.radix3_runs[run_count] = PageRun::new(chunk.mapping.address, bytes);
        ws.radix3_data[run_count] = Some(chunk);
        run_count += 1;
        remaining -= bytes;
    }
    let signature = match DmaBuffer::allocate(dma, sizes.signature_alloc_bytes) {
        Ok(b) => b,
        Err(e) => {
            release_radix3_data(&mut ws.radix3_data, dma);
            radix3.release(dma);
            return Err(e);
        }
    };
    let crash_report = match DmaBuffer::allocate(dma, gsp_transport::GSP_CRASH_REPORT_BYTES) {
        Ok(b) => b,
        Err(e) => {
            signature.release(dma);
            release_radix3_data(&mut ws.radix3_data, dma);
            radix3.release(dma);
            return Err(e);
        }
    };

    // The bootloader is never a section of the firmware container and never a queue alias.
    let bootloader_alloc_bytes = (bootloader_len as u64 + 0xfff) & !0xfff;
    let bootloader = match DmaBuffer::allocate(dma, bootloader_alloc_bytes) {
        Ok(b) => b,
        Err(e) => {
            crash_report.release(dma);
            signature.release(dma);
            release_radix3_data(&mut ws.radix3_data, dma);
            radix3.release(dma);
            return Err(e);
        }
    };

    let radix3_addr = radix3.mapping.address;
    let res = gsp_transport::write_boot_payloads(
        fw_bytes,
        boot_id,
        false,
        gsp_abi(),
        radix3_addr,
        &ws.radix3_runs[..run_count],
        &mut ws.payload_page,
        &mut KernelPayloadSink {
            dma,
            radix3: &radix3,
            radix3_chunks: &ws.radix3_data,
            radix3_runs: &ws.radix3_runs[..run_count],
            signature: &signature,
            crash_report: &crash_report,
            bootloader: &bootloader,
        },
        bundled_ucode,
    )
    .map_err(status_errno)
    .and_then(|_| {
        if bundled_ucode.is_none() {
            if let Some(bytes) = ext_bootloader {
                unsafe { dma.write_backing(&bootloader.backing, 0, bytes) }.map_err(|e| e.0)?;
            }
        }
        Ok(())
    })
    .and_then(|_| dma.flush_backing(&radix3.backing).map_err(|e| e.0))
    .and_then(|_| dma.flush_backing(&signature.backing).map_err(|e| e.0))
    .and_then(|_| dma.flush_backing(&crash_report.backing).map_err(|e| e.0));

    // Every data chunk received part of the image, so each one needs its own write-back.
    let res = if res.is_ok() {
        let mut flushed: Result<(), i32> = Ok(());
        for chunk in ws.radix3_data.iter().flatten() {
            if let Err(e) = dma.flush_backing(&chunk.backing) {
                flushed = Err(e.0);
                break;
            }
        }
        flushed
    } else {
        res
    };

    let res = match res {
        Ok(()) => dma.flush_backing(&bootloader.backing).map_err(|e| e.0),
        Err(e) => Err(e),
    };

    if let Err(e) = res {
        bootloader.release(dma);
        crash_report.release(dma);
        signature.release(dma);
        release_radix3_data(&mut ws.radix3_data, dma);
        radix3.release(dma);
        return Err(e);
    }

    ws.radix3_dma = Some(radix3);
    ws.signature_dma = Some(signature);
    ws.crash_report_dma = Some(crash_report);
    ws.bootloader_dma = Some(bootloader);
    // `sizeOfBootloader` is `pKernelGsp->gspRmBootUcodeSize`: the image length, not the
    // page-aligned allocation `kgspPrepareBootBinaryImage_IMPL` maps it into.
    ws.bootloader_bytes = bootloader_len as u64;
    Ok(())
}

/// Addresses of the four boot payload buffers: radix3 page tables, signature, crash-report
/// queue, and the bootloader image with its `sizeOfBootloader`. Every one is mandatory once
/// `prepare_boot_payload_dma` succeeds, and a zero device address is a valid mapping, so
/// absence is reported by the `Option` itself rather than by an address test.
#[inline(never)]
fn payload_boot_dma(ws: &mut GspWorkspace) -> Result<(u64, u64, u64, (u64, u64)), i32> {
    match (
        ws.radix3_dma.as_ref(),
        ws.signature_dma.as_ref(),
        ws.crash_report_dma.as_ref(),
        ws.bootloader_dma.as_ref(),
    ) {
        (Some(r), Some(s), Some(c), Some(b)) => Ok((
            r.mapping.address,
            s.mapping.address,
            c.mapping.address,
            (b.mapping.address, ws.bootloader_bytes),
        )),
        _ => Err(-12),
    }
}

/// Stops the GSP RISC-V core before its boot payload DMA goes back to the allocator.
///
/// `reset_gsp_falcon` is `kflcnReset_TU102`, the sequence `kgspTeardown_TU102` reaches
/// through `kflcnReset_HAL` (`kflcnPreResetWait_GA102`, `kgspResetHw_TU102` then
/// `kflcnWaitForResetToFinish_TU102`), so `true` means the pre-reset handshake, the
/// `ENGINE.RESET` toggle and the IMEM/DMEM scrubbers all completed before the caller
/// frees these buffers. Keeping the register lease and its `Result` out of line leaves
/// `boot_gsp_rm`'s frame under its 1,024-byte budget.
///
/// Families whose `kflcnResetHw` we have not implemented (`kgspResetHw_GH100`,
/// `kgspResetHw_GB100` wait on `ENGINE.RESET_STATUS` instead of just the propagation
/// reads) report `false`, so their buffers stay allocated rather than being freed on a
/// reset that does not prove the engine stopped.
#[inline(never)]
fn run_sec2_booter_load(
    guard: &mut crate::gpu::LockedGpuRegisters,
    dma: &mut LinuxDma,
    blob: &[u8],
    wpr_meta_dma: u64,
) {
    let Ok(parsed) = nv_rs_core::gpu::ga10x_gsp::parse_booter(blob) else {
        return;
    };
    let start = parsed.data_off as usize;
    let end = start.saturating_add(parsed.ucode.image_len as usize);
    if end > blob.len() || parsed.ucode.image_len == 0 {
        return;
    }
    let img_bytes = &blob[start..end];
    let alloc_len = (img_bytes.len() as u64 + 0xfff) & !0xfff;
    let Ok(booter_dma) = DmaBuffer::allocate(dma, alloc_len) else {
        return;
    };
    let write_ok = unsafe { dma.write_backing(&booter_dma.backing, 0, img_bytes) }
        .and_then(|_| dma.flush_backing(&booter_dma.backing))
        .is_ok();
    if write_ok {
        let desc = nv_rs_core::gpu::gsp_boot::Sec2BooterLoadDesc {
            image_dma: booter_dma.mapping.address,
            imem_size: parsed.ucode.imem_size,
            imem_offset: parsed.ucode.imem_base_img,
            sec_imem_offset: parsed.ucode.imem_base,
            dmem_size: parsed.ucode.dmem_size,
            dmem_offset: parsed.ucode.dmem_base_img,
            wpr_meta_dma,
            max_poll_iters: GSP_BOOT_POLL_ITERS,
        };
        let _ = nv_rs_core::gpu::gsp_boot::execute_sec2_booter_load(guard, &desc);
    }
    booter_dma.release(dma);
}

#[inline(never)]
fn stop_gsp_engine(lease: &GpuLease, family: ArchFamily) -> bool {
    unsafe { lease.lock_register_io() }
        .map(|mut guard| {
            nv_rs_core::gpu::gsp_boot::reset_gsp_falcon_for_family(&mut guard, family).is_ok()
        })
        .unwrap_or(false)
}

/// Streams the GSP boot payloads into their own DMA buffers, one page at a time.
struct KernelPayloadSink<'a> {
    dma: &'a mut LinuxDma,
    radix3: &'a DmaBuffer,
    radix3_chunks: &'a [Option<DmaBuffer>],
    radix3_runs: &'a [PageRun],
    signature: &'a DmaBuffer,
    crash_report: &'a DmaBuffer,
    bootloader: &'a DmaBuffer,
}

impl gsp_transport::GspPayloadSink for KernelPayloadSink<'_> {
    fn write(
        &mut self,
        buffer: gsp_transport::GspPayloadBuffer,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), NvStatus> {
        let target = match buffer {
            gsp_transport::GspPayloadBuffer::Radix3 => self.radix3,
            gsp_transport::GspPayloadBuffer::Radix3Data => {
                return self.write_radix3_data(offset, bytes)
            }
            gsp_transport::GspPayloadBuffer::Signature => self.signature,
            gsp_transport::GspPayloadBuffer::CrashReport => self.crash_report,
            gsp_transport::GspPayloadBuffer::Bootloader => self.bootloader,
        };
        unsafe {
            self.dma
                .write_backing(&target.backing, offset, bytes)
                .map_err(|_| NvStatus(0x40))
        }
    }
}

impl KernelPayloadSink<'_> {
    /// Scatters one contiguous payload slice across the firmware data runs, so a 30 MB
    /// `.fwimage` can land in several physically separate chunks.
    fn write_radix3_data(&mut self, offset: u64, bytes: &[u8]) -> Result<(), NvStatus> {
        let dma = &mut *self.dma;
        let runs = self.radix3_runs;
        let chunks = self.radix3_chunks;
        let mut written = 0usize;
        let mut base = 0u64;
        for (index, run) in runs.iter().enumerate() {
            if written == bytes.len() {
                return Ok(());
            }
            let end = base.checked_add(run.bytes).ok_or(NvStatus(0x40))?;
            let at = offset.checked_add(written as u64).ok_or(NvStatus(0x40))?;
            if at >= end {
                base = end;
                continue;
            }
            let start = at - base;
            let take = ((run.bytes - start) as usize).min(bytes.len() - written);
            let chunk = chunks
                .get(index)
                .and_then(Option::as_ref)
                .ok_or(NvStatus(0x40))?;
            unsafe {
                dma.write_backing(&chunk.backing, start, &bytes[written..written + take])
                    .map_err(|_| NvStatus(0x40))?;
            }
            written += take;
            base = end;
        }
        if written == bytes.len() {
            Ok(())
        } else {
            Err(NvStatus(0x40))
        }
    }
}

struct KernelSequencerHost<'a> {
    regs: &'a mut LockedGpuRegisters,
    reg_save_area: [u32; 8],
    dma: &'a mut LinuxDma,
    cmdq_dma: &'a DmaBuffer,
    msgq_dma: &'a DmaBuffer,
}

impl RegisterIo for KernelSequencerHost<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.regs.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.regs.write32(offset, value)
    }
    fn publish_cmdq(&mut self, ring: &[u8]) -> Result<(), NvStatus> {
        // Publish the payload before the caller rings the producer index.
        unsafe {
            self.dma
                .write_backing(&self.cmdq_dma.backing, 0, ring)
                .map_err(|_| NvStatus(0x40))?;
        }
        self.dma
            .flush_backing(&self.cmdq_dma.backing)
            .map_err(|_| NvStatus(0x40))
    }
    fn refresh_msgq(&mut self, ring: &mut [u8]) -> Result<(), NvStatus> {
        // Copy device-written messages into the CPU ring before decoding.
        unsafe {
            self.dma
                .read_backing(&self.msgq_dma.backing, 0, ring)
                .map_err(|_| NvStatus(0x40))
        }
    }
}

impl SequencerHost for KernelSequencerHost<'_> {
    fn delay_us(&mut self, us: u32) {
        unsafe { nv_rs_os_busy_us(us) };
    }
    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
        let slot = self
            .reg_save_area
            .get_mut(index as usize)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        *slot = value;
        Ok(())
    }
    fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
        Ok(())
    }
}

/// DMA-backed queue sync shared by the live and boot hosts.
struct GspQueueDma<'a> {
    dma: &'a mut LinuxDma,
    cmdq: &'a DmaBuffer,
    msgq: &'a DmaBuffer,
}

impl GspQueueDma<'_> {
    fn publish_cmdq(&mut self, ring: &[u8]) -> Result<(), NvStatus> {
        unsafe {
            self.dma
                .write_backing(&self.cmdq.backing, 0, ring)
                .map_err(|_| NvStatus(0x40))?;
        }
        self.dma
            .flush_backing(&self.cmdq.backing)
            .map_err(|_| NvStatus(0x40))
    }

    fn refresh_msgq(&mut self, ring: &mut [u8]) -> Result<(), NvStatus> {
        unsafe {
            self.dma
                .read_backing(&self.msgq.backing, 0, ring)
                .map_err(|_| NvStatus(0x40))
        }
    }
}

/// Live PCI BAR0 + sequencer host used by `GspRpcSession` under `nv_rs_rmapi_lock`.
struct GspPciHost<'a> {
    pci: *mut c_void,
    reg_save_area: [u32; 8],
    queue: Option<GspQueueDma<'a>>,
}

impl RegisterIo for GspPciHost<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        if self.pci.is_null() {
            return Err(NvStatus(0x40));
        }
        let mut val = 0u32;
        let rc = unsafe { nv_rs_pci_read32(self.pci, u64::from(offset), &mut val) };
        if rc == 0 {
            Ok(val)
        } else {
            Err(NvStatus(0x40))
        }
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        if self.pci.is_null() {
            return Err(NvStatus(0x40));
        }
        let rc = unsafe { nv_rs_pci_write32(self.pci, u64::from(offset), value) };
        if rc == 0 {
            Ok(())
        } else {
            Err(NvStatus(0x40))
        }
    }
    fn publish_cmdq(&mut self, ring: &[u8]) -> Result<(), NvStatus> {
        self.queue
            .as_mut()
            .map_or(Ok(()), |queue| queue.publish_cmdq(ring))
    }
    fn refresh_msgq(&mut self, ring: &mut [u8]) -> Result<(), NvStatus> {
        self.queue
            .as_mut()
            .map_or(Ok(()), |queue| queue.refresh_msgq(ring))
    }
}

impl SequencerHost for GspPciHost<'_> {
    fn delay_us(&mut self, us: u32) {
        unsafe { nv_rs_os_busy_us(us) };
    }

    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
        let slot = self
            .reg_save_area
            .get_mut(index as usize)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        *slot = value;
        Ok(())
    }

    fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
        Ok(())
    }
}

/// Pure, transport-agnostic GSP-RM RPC client engine operating on any `SequencerHost`
/// (`GspPciHost` in live kernel mode, or a synthetic GSP-RM responder in unit tests).
///
/// Mirrors the exact 580.178.04 RPC dispatch sequence (`_nv013008rm` / `_nv013890rm` /
/// `_nv013893rm` `CONTINUATION_RECORD` fragmentation, send side only) and handles async
/// `GSP_RUN_CPU_SEQUENCER` (`0x1002`) and `GSP_POST_NOCAT_RECORD` (`0x1020`) events
/// arriving on the status queue while waiting for a synchronous RPC reply.
pub struct GspRpcEngine {
    pub indices: RingIndices,
    pub max_poll_iters: u32,
    pub sequencer_cmds_executed: u32,
    pub nocat_records_seen: u32,
    pub last_nocat: Option<GspPostNocatRecord>,
}

impl GspRpcEngine {
    pub const fn new(indices: RingIndices, max_poll_iters: u32) -> Self {
        Self {
            indices,
            max_poll_iters,
            sequencer_cmds_executed: 0,
            nocat_records_seen: 0,
            last_nocat: None,
        }
    }

    /// Sends `(function, tx_payload)` with automatic `CONTINUATION_RECORD` (`0x47`)
    /// fragmentation and waits for the matching response (reassembling any response
    /// `CONTINUATION_RECORD`s into `rx_out`), while servicing intervening async events
    /// (`GSP_RUN_CPU_SEQUENCER`, `GSP_POST_NOCAT_RECORD`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        tx_payload: &[u8],
        rx_out: &mut [u8],
        expected_rx_len: usize,
    ) -> Result<(NvStatus, usize), NvStatus> {
        self.rpc_call_with_abi(
            host,
            cmdq,
            msgq,
            scratch,
            function,
            tx_payload,
            rx_out,
            expected_rx_len,
            gsp_abi(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rpc_call_with_abi<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        function: u32,
        tx_payload: &[u8],
        rx_out: &mut [u8],
        expected_rx_len: usize,
        abi: GspAbiVersion,
    ) -> Result<(NvStatus, usize), NvStatus> {
        let (start_seq, _packets) = match abi {
            GspAbiVersion::R620 => gsp_transport::send_rpc_fragmented_620(
                host,
                &mut self.indices,
                PRIMARY_QUEUE_ID,
                cmdq,
                scratch,
                function,
                tx_payload,
                0,
                MSG_PAGE_BYTES - MSG_ELEM_HDR_620_NO_ENC,
            )?,
            GspAbiVersion::R580 => gsp_transport::send_rpc_fragmented(
                host,
                &mut self.indices,
                PRIMARY_QUEUE_ID,
                cmdq,
                scratch,
                function,
                tx_payload,
                0,
                GSP_PACKET_MAX_RPC_BYTES,
            )?,
        };
        let cap = expected_rx_len.min(rx_out.len());
        let mut asm = ContinuationAssembler::new(function, start_seq, cap);
        let polls = self.max_poll_iters.max(1);
        let pstart = match abi {
            GspAbiVersion::R620 => MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES,
            GspAbiVersion::R580 => MSG_ELEM_HEADER_BYTES + RPC_HEADER_BYTES,
        };
        for _ in 0..polls {
            let received = match abi {
                GspAbiVersion::R620 => gsp_transport::recv_rpc_620(
                    host,
                    &mut self.indices,
                    PRIMARY_QUEUE_ID,
                    msgq,
                    scratch,
                )?
                .map(|(_, rpc, plen)| (rpc, plen)),
                GspAbiVersion::R580 => gsp_transport::recv_rpc(
                    host,
                    &mut self.indices,
                    PRIMARY_QUEUE_ID,
                    msgq,
                    scratch,
                )?
                .map(|(_, rpc, plen)| (rpc, plen)),
            };
            match received {
                Some((rpc, plen)) => {
                    if rpc.function == event::GSP_RUN_CPU_SEQUENCER {
                        let ran = gsp_transport::dispatch_sequencer_event(
                            host,
                            &rpc,
                            &scratch[pstart..pstart + plen],
                        )?;
                        self.sequencer_cmds_executed =
                            self.sequencer_cmds_executed.saturating_add(ran);
                        continue;
                    }
                    if rpc.function == event::GSP_POST_NOCAT_RECORD {
                        if let Ok(rec) = GspPostNocatRecord::decode(&scratch[pstart..pstart + plen])
                        {
                            self.last_nocat = Some(rec);
                        }
                        self.nocat_records_seen = self.nocat_records_seen.saturating_add(1);
                        continue;
                    }
                    if rpc.function >= event::FIRST_EVENT {
                        // Other async GSP notification events (e.g. POST_EVENT, UCODE_LIBOS_PRINT)
                        continue;
                    }
                    let done = asm
                        .push(&rpc, &scratch[pstart..pstart + plen], &mut rx_out[..cap])
                        .map_err(|_| NvStatus(0x25))?;
                    if done {
                        return Ok((asm.primary_status(), asm.received_bytes()));
                    }
                }
                None => host.delay_us(10),
            }
        }
        Err(NvStatus(0x65)) // NV_ERR_TIMEOUT
    }

    /// `_nv054434rm`: `ALLOC_ROOT` (`0x02`, 108-byte payload).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn alloc_root<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        process_id: u32,
        name: &[u8],
    ) -> Result<NvStatus, NvStatus> {
        if tx_buf.len() < ALLOC_ROOT_PAYLOAD_BYTES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..ALLOC_ROOT_PAYLOAD_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, process_id);
        let copy_len = name.len().min(99);
        copy_bytes_novec(&mut tx_buf[0x08..0x08 + copy_len], &name[..copy_len]);
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::ALLOC_ROOT,
            &tx_buf[..ALLOC_ROOT_PAYLOAD_BYTES],
            rx_buf,
            ALLOC_ROOT_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    /// `_nv054869rm`: `rpcRmApiControl` (`GSP_RM_CONTROL` `0x4c`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_control<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let total = RM_CONTROL_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > tx_buf.len() || total > rx_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..RM_CONTROL_HEADER_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, object);
        wr_u32_le(tx_buf, 0x08, cmd);
        wr_u32_le(tx_buf, 0x0c, 0);
        wr_u32_le(tx_buf, 0x10, params.len() as u32);
        copy_bytes_novec(&mut tx_buf[RM_CONTROL_HEADER_BYTES..total], params);
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::GSP_RM_CONTROL,
            &tx_buf[..total],
            rx_buf,
            total,
        )?;
        if rx_len >= RM_CONTROL_HEADER_BYTES {
            if let Ok((_out_hdr, out_params)) = RmControlHeader::decode(&rx_buf[..rx_len]) {
                copy_bytes_novec(params, out_params);
            }
        }
        Ok(st)
    }

    /// `_nv054866rm`: `rpcRmApiAlloc` (`GSP_RM_ALLOC` `0x67`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_alloc<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        parent: u32,
        object: u32,
        class: u32,
        params: &mut [u8],
    ) -> Result<NvStatus, NvStatus> {
        let total = RM_ALLOC_HEADER_BYTES
            .checked_add(params.len())
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if total > tx_buf.len() || total > rx_buf.len() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        zero_bytes_novec(&mut tx_buf[..RM_ALLOC_HEADER_BYTES]);
        wr_u32_le(tx_buf, 0x00, client);
        wr_u32_le(tx_buf, 0x04, parent);
        wr_u32_le(tx_buf, 0x08, object);
        wr_u32_le(tx_buf, 0x0c, class);
        wr_u32_le(tx_buf, 0x10, 0);
        wr_u32_le(tx_buf, 0x14, params.len() as u32);
        copy_bytes_novec(&mut tx_buf[RM_ALLOC_HEADER_BYTES..total], params);
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::GSP_RM_ALLOC,
            &tx_buf[..total],
            rx_buf,
            total,
        )?;
        if rx_len >= RM_ALLOC_HEADER_BYTES {
            if let Ok((_out_hdr, out_params)) = RmAllocHeader::decode(&rx_buf[..rx_len]) {
                copy_bytes_novec(params, out_params);
            }
        }
        Ok(st)
    }

    /// `_nv054889rm`: `rpcRmApiFree` (`FREE` `0x0a`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_free<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        client: u32,
        object: u32,
    ) -> Result<NvStatus, NvStatus> {
        let payload = FreePayload {
            client,
            parent: 0,
            object,
            status: 0,
        };
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::FREE,
            &tx_buf[..n],
            rx_buf,
            FREE_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    /// `_nv054887rm`: `rpcRmApiDupObject` (`DUP_OBJECT` `0x15`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn rm_dup_object<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        payload: DupObjectPayload,
    ) -> Result<NvStatus, NvStatus> {
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::DUP_OBJECT,
            &tx_buf[..n],
            rx_buf,
            DUP_OBJECT_PAYLOAD_BYTES,
        )?;
        Ok(st)
    }

    /// `_nv054844rm`: `rpcMapMemoryDma` (`MAP_MEMORY_DMA` `0x0e`).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn map_memory_dma<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        payload: &mut MapMemoryDmaPayload,
    ) -> Result<NvStatus, NvStatus> {
        let n = payload
            .encode(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, rx_len) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::MAP_MEMORY_DMA,
            &tx_buf[..n],
            rx_buf,
            MAP_MEMORY_DMA_PAYLOAD_BYTES,
        )?;
        if st == NvStatus::OK && rx_len >= MAP_MEMORY_DMA_PAYLOAD_BYTES {
            if let Ok(decoded) = MapMemoryDmaPayload::decode(&rx_buf[..rx_len]) {
                payload.dma_offset = decoded.dma_offset;
            }
        }
        Ok(st)
    }

    /// `_nv054924rm`: `UNLOADING_GUEST_DRIVER` v1 (`0x2f`, 8-byte payload).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn unloading_guest_driver<H: SequencerHost>(
        &mut self,
        host: &mut H,
        cmdq: &mut [u8],
        msgq: &mut [u8],
        scratch: &mut [u8],
        tx_buf: &mut [u8],
        rx_buf: &mut [u8],
        in_pm_transition: bool,
        gc6_entering: bool,
        new_level: u32,
    ) -> Result<NvStatus, NvStatus> {
        let payload = UnloadingGuestDriverPayload {
            in_pm_transition,
            gc6_entering,
            new_level,
        };
        let n = payload
            .encode_v1(tx_buf)
            .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        let (st, _) = self.rpc_call(
            host,
            cmdq,
            msgq,
            scratch,
            func::UNLOADING_GUEST_DRIVER,
            &tx_buf[..n],
            rx_buf,
            UNLOADING_GUEST_DRIVER_V1_BYTES,
        )?;
        Ok(st)
    }
}

/// Persistent live GSP-RM RPC session for one Turing–Blackwell GPU.
struct LiveGspSession {
    active: bool,
    gpu_id: u32,
    pci: *mut c_void,
    family: ArchFamily,
    engine: GspRpcEngine,
    workspace: *mut GspWorkspace,
    dma: Option<LinuxDma>,
    wpr_dma: Option<DmaBuffer>,
    cmdq_dma: Option<DmaBuffer>,
    msgq_dma: Option<DmaBuffer>,
    /// `kgspCreateRadix3` page tables; the `.fwimage` data pages are the chunks below.
    radix3_dma: Option<DmaBuffer>,
    /// `.fwimage` data pages, allocated as [`GSP_RADIX3_CHUNK_BYTES`] runs.
    radix3_data: [Option<DmaBuffer>; GSP_RADIX3_MAX_CHUNKS],
    /// `_kgspCreateSignatureMemdesc` buffer (`.fwsignature_<chip>`, 256-byte aligned).
    signature_dma: Option<DmaBuffer>,
    /// CrashCat sysmem queue handed to GSP-RM as `sysmemAddrOfCrashReportQueue`.
    crash_report_dma: Option<DmaBuffer>,
    bootloader_dma: Option<DmaBuffer>,
}

impl LiveGspSession {
    const fn empty() -> Self {
        Self {
            active: false,
            gpu_id: 0,
            pci: ptr::null_mut(),
            family: ArchFamily::Turing,
            engine: GspRpcEngine::new(RingIndices::new(GSP_RING_PAGES), GSP_RPC_POLL_ITERS),
            workspace: ptr::null_mut(),
            dma: None,
            wpr_dma: None,
            cmdq_dma: None,
            msgq_dma: None,
            radix3_dma: None,
            radix3_data: [const { None }; GSP_RADIX3_MAX_CHUNKS],
            signature_dma: None,
            crash_report_dma: None,
            bootloader_dma: None,
        }
    }

    #[inline(never)]
    fn teardown(&mut self) {
        if self.active && !self.pci.is_null() && !self.workspace.is_null() {
            let queue = match (
                self.dma.as_mut(),
                self.cmdq_dma.as_ref(),
                self.msgq_dma.as_ref(),
            ) {
                (Some(dma), Some(cmdq), Some(msgq)) => Some(GspQueueDma { dma, cmdq, msgq }),
                _ => None,
            };
            let mut host = GspPciHost {
                pci: self.pci,
                reg_save_area: [0; 8],
                queue,
            };
            let ws = unsafe { &mut *self.workspace };
            let st = self.engine.unloading_guest_driver(
                &mut host,
                &mut ws.cmdq,
                &mut ws.msgq,
                &mut ws.scratch,
                &mut ws.tx_payload,
                &mut ws.rx_payload,
                false,
                false,
                0,
            );
            let note_val = match st {
                Ok(s) => s.0,
                Err(s) => 0x8000_0000 | s.0,
            };
            unsafe { nv_rs_bringup_note(self.pci, NOTE_GSP_UNLOAD, note_val) };
        }
        // `kgspTeardown_TU102` resets the GSP before FWSEC-SB and Booter Unload, so the
        // engine can no longer write through the addresses it was handed before anything
        // it addressed is torn down. A failed `UNLOADING_GUEST_DRIVER` leaves GSP-RM
        // running, which is exactly when that ordering matters.
        let engine_stopped = if self.pci.is_null() || !reset_gsp_falcon_applies_to(self.family) {
            false
        } else {
            let mut host = GspPciHost {
                pci: self.pci,
                reg_save_area: [0; 8],
                queue: None,
            };
            nv_rs_core::gpu::gsp_boot::reset_gsp_falcon_for_family(&mut host, self.family).is_ok()
        };
        if let Some(mut dma) = self.dma.take() {
            if engine_stopped {
                if let Some(b) = self.bootloader_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.crash_report_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.signature_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.radix3_dma.take() {
                    b.release(&mut dma);
                }
                release_radix3_data(&mut self.radix3_data, &mut dma);
                if let Some(b) = self.msgq_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.cmdq_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = self.wpr_dma.take() {
                    b.release(&mut dma);
                }
                let _ = dma.close_in_place();
            }
            // If the engine could not be stopped, everything it can address stays
            // allocated: only the host-side descriptors are dropped.
        }
        if !self.workspace.is_null() {
            let raw = self.workspace;
            self.workspace = ptr::null_mut();
            let _ = unsafe { nv_rs_clock_store_free(raw.cast()) };
        }
        self.active = false;
        self.gpu_id = 0;
        self.pci = ptr::null_mut();
    }
}

struct GspSessionPool {
    sessions: [LiveGspSession; MAX_GSP_SESSIONS],
}

impl GspSessionPool {
    const fn new() -> Self {
        Self {
            sessions: [const { LiveGspSession::empty() }; MAX_GSP_SESSIONS],
        }
    }

    fn by_gpu_mut(&mut self, gpu_id: u32) -> Option<&mut LiveGspSession> {
        if gpu_id == 0 {
            self.sessions.iter_mut().find(|s| s.active)
        } else {
            self.sessions
                .iter_mut()
                .find(|s| s.active && s.gpu_id == gpu_id)
        }
    }

    fn any_active(&self) -> bool {
        self.sessions.iter().any(|s| s.active)
    }

    fn has_active(&self, gpu_id: u32) -> bool {
        self.sessions
            .iter()
            .any(|s| s.active && (gpu_id == 0 || s.gpu_id == gpu_id))
    }

    /// Exact lookup: unlike [`Self::has_active`], `0` is a real GPU id and not a wildcard.
    fn has_session(&self, gpu_id: u32) -> bool {
        self.sessions.iter().any(|s| s.active && s.gpu_id == gpu_id)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn install(
        &mut self,
        gpu_id: u32,
        pci: *mut c_void,
        family: ArchFamily,
        indices: RingIndices,
        mut dma: LinuxDma,
        wpr_dma: DmaBuffer,
        cmdq_dma: DmaBuffer,
        msgq_dma: DmaBuffer,
        mut workspace: HeapWorkspace,
    ) -> Result<(), i32> {
        if let Some(existing) = self
            .sessions
            .iter_mut()
            .find(|s| s.active && s.gpu_id == gpu_id)
        {
            existing.teardown();
        }
        let Some(slot) = self.sessions.iter_mut().find(|s| !s.active) else {
            // No slot will take these buffers. The GPU has already booted, so its GSP is
            // running with these addresses: stop it first, exactly as the non-install path
            // does. `DmaBuffer` has no `Drop`, so whatever cannot be released safely is
            // leaked deliberately rather than freed under a live engine.
            let engine_stopped = if pci.is_null() || !reset_gsp_falcon_applies_to(family) {
                false
            } else {
                let mut host = GspPciHost {
                    pci,
                    reg_save_area: [0; 8],
                    queue: None,
                };
                nv_rs_core::gpu::gsp_boot::reset_gsp_falcon_for_family(&mut host, family).is_ok()
            };
            if engine_stopped {
                let state = workspace.as_mut();
                if let Some(b) = state.bootloader_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.crash_report_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.signature_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.radix3_dma.take() {
                    b.release(&mut dma);
                }
                release_radix3_data(&mut state.radix3_data, &mut dma);
                msgq_dma.release(&mut dma);
                cmdq_dma.release(&mut dma);
                wpr_dma.release(&mut dma);
                let _ = dma.close_in_place();
            }
            return Err(-12);
        };
        slot.active = true;
        slot.gpu_id = gpu_id;
        slot.pci = pci;
        slot.family = family;
        slot.engine = GspRpcEngine::new(indices, GSP_RPC_POLL_ITERS);
        {
            let state = workspace.as_mut();
            slot.radix3_dma = state.radix3_dma.take();
            for (dst, src) in slot
                .radix3_data
                .iter_mut()
                .zip(state.radix3_data.iter_mut())
            {
                *dst = src.take();
            }
            slot.signature_dma = state.signature_dma.take();
            slot.crash_report_dma = state.crash_report_dma.take();
            slot.bootloader_dma = state.bootloader_dma.take();
        }
        slot.workspace = workspace.into_raw();
        slot.dma = Some(dma);
        slot.wpr_dma = Some(wpr_dma);
        slot.cmdq_dma = Some(cmdq_dma);
        slot.msgq_dma = Some(msgq_dma);
        Ok(())
    }
}

static mut GSP_SESSIONS: GspSessionPool = GspSessionPool::new();

/// Returns `true` if `gpu_id` (or any GPU when `gpu_id == 0`) has an active live GSP-RM RPC session.
pub fn has_active_session(gpu_id: u32) -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).has_active(gpu_id) }
}

/// Returns `true` if `gpu_id` (exact match, `0` included) has an active live GSP-RM
/// session. `nv_rs_gpu_first_open` uses it to reuse a session instead of booting GSP a
/// second time for a GPU that already owns one.
pub fn has_session_for(gpu_id: u32) -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).has_session(gpu_id) }
}

/// Returns `true` if any Turing–Blackwell GPU has an active live GSP-RM RPC session.
pub fn any_active_session() -> bool {
    unsafe { (*ptr::addr_of!(GSP_SESSIONS)).any_active() }
}

/// Sends `UNLOADING_GUEST_DRIVER` (`0x2f`) and tears down the live GSP-RM session for `gpu_id`.
#[inline(never)]
pub fn teardown_gsp_rm(gpu_id: u32) {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    if let Some(session) = pool.by_gpu_mut(gpu_id) {
        session.teardown();
    }
}

/// Tears down all live GSP-RM sessions (sending `UNLOADING_GUEST_DRIVER` on each) during shutdown.
#[inline(never)]
pub fn teardown_all_gsp_sessions() {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    for session in pool.sessions.iter_mut() {
        if session.active {
            session.teardown();
        }
    }
}

/// Forwards an RM ioctl escape (`ALLOC` `0x2b`, `CONTROL` `0x2a`, `FREE` `0x29`,
/// `DUP_OBJECT` `0x34`, `MAP_MEMORY_DMA` `0x57`) over the live GSP-RM RPC command queue
/// for `gpu_id`.
///
/// Returns `Some(status)` when forwarded to GSP-RM (with `top` status word and `params`
/// updated in-place), or `None` when no GSP-RM session owns `gpu_id` or the escape is
/// handled locally.
#[inline(never)]
pub fn forward_escape(
    gpu_id: u32,
    escape: u32,
    top: &mut [u8],
    params: &mut [u8],
) -> Option<NvStatus> {
    let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
    let session = pool.by_gpu_mut(gpu_id)?;
    if !session.active || session.pci.is_null() || session.workspace.is_null() {
        return None;
    }
    let queue = match (
        session.dma.as_mut(),
        session.cmdq_dma.as_ref(),
        session.msgq_dma.as_ref(),
    ) {
        (Some(dma), Some(cmdq), Some(msgq)) => Some(GspQueueDma { dma, cmdq, msgq }),
        _ => None,
    };
    let mut host = GspPciHost {
        pci: session.pci,
        reg_save_area: [0; 8],
        queue,
    };
    let ws = unsafe { &mut *session.workspace };
    let status = match escape {
        // NV_ESC_RM_FREE (0x29, 0x10 bytes: hRoot, hObjectParent, hObjectOld, status)
        0x29 if top.len() >= 0x10 => {
            let client = rd_u32_le(top, 0);
            let object = rd_u32_le(top, 8);
            let st = session
                .engine
                .rm_free(
                    &mut host,
                    &mut ws.cmdq,
                    &mut ws.msgq,
                    &mut ws.scratch,
                    &mut ws.tx_payload,
                    &mut ws.rx_payload,
                    client,
                    object,
                )
                .unwrap_or_else(|e| e);
            wr_u32_le(top, 12, st.0);
            Some(st)
        }
        // NV_ESC_RM_CONTROL (0x2a, 0x20 bytes: hClient, hObject, cmd, flags, params_ptr, params_size, status)
        0x2a if top.len() >= 0x20 => {
            let client = rd_u32_le(top, 0);
            let object = rd_u32_le(top, 4);
            let cmd = rd_u32_le(top, 8);
            let st = session
                .engine
                .rm_control(
                    &mut host,
                    &mut ws.cmdq,
                    &mut ws.msgq,
                    &mut ws.scratch,
                    &mut ws.tx_payload,
                    &mut ws.rx_payload,
                    client,
                    object,
                    cmd,
                    params,
                )
                .unwrap_or_else(|e| e);
            wr_u32_le(top, 28, st.0);
            Some(st)
        }
        // NV_ESC_RM_ALLOC (0x2b, 0x20 or 0x30 bytes: hRoot, hObjectParent, hObjectNew, hClass, ...)
        0x2b if top.len() >= 0x20 => {
            let client = rd_u32_le(top, 0);
            let parent = rd_u32_le(top, 4);
            let object = rd_u32_le(top, 8);
            let class = rd_u32_le(top, 12);
            let status_off = if top.len() >= 0x30 { 40 } else { 28 };
            let st = if class == 0x0000 || class == 0x0041 {
                session
                    .engine
                    .alloc_root(
                        &mut host,
                        &mut ws.cmdq,
                        &mut ws.msgq,
                        &mut ws.scratch,
                        &mut ws.tx_payload,
                        &mut ws.rx_payload,
                        client,
                        0,
                        b"nvidia-rs",
                    )
                    .unwrap_or_else(|e| e)
            } else {
                session
                    .engine
                    .rm_alloc(
                        &mut host,
                        &mut ws.cmdq,
                        &mut ws.msgq,
                        &mut ws.scratch,
                        &mut ws.tx_payload,
                        &mut ws.rx_payload,
                        client,
                        parent,
                        object,
                        class,
                        params,
                    )
                    .unwrap_or_else(|e| e)
            };
            wr_u32_le(top, status_off, st.0);
            Some(st)
        }
        // NV_ESC_RM_DUP_OBJECT (0x34, 0x1c bytes)
        0x34 if top.len() >= 0x1c => {
            let payload = DupObjectPayload {
                client: rd_u32_le(top, 0),
                parent: rd_u32_le(top, 4),
                object: rd_u32_le(top, 8),
                client_src: rd_u32_le(top, 12),
                object_src: rd_u32_le(top, 16),
                flags: rd_u32_le(top, 20),
                status: 0,
            };
            let st = session
                .engine
                .rm_dup_object(
                    &mut host,
                    &mut ws.cmdq,
                    &mut ws.msgq,
                    &mut ws.scratch,
                    &mut ws.tx_payload,
                    &mut ws.rx_payload,
                    payload,
                )
                .unwrap_or_else(|e| e);
            wr_u32_le(top, 24, st.0);
            Some(st)
        }
        // NV_ESC_RM_MAP_MEMORY_DMA (0x57, 0x40 bytes: hClient, hDevice, hDma, hMemory, offset, length, flags, dmaOffset, status)
        0x57 if top.len() >= 0x40 => {
            let mut payload = MapMemoryDmaPayload {
                client: rd_u32_le(top, 0x00),
                device: rd_u32_le(top, 0x04),
                dma: rd_u32_le(top, 0x08),
                memory: rd_u32_le(top, 0x0c),
                offset: rd_u64_le(top, 0x10),
                length: rd_u64_le(top, 0x18),
                flags: rd_u32_le(top, 0x20),
                dma_offset: rd_u64_le(top, 0x28),
            };
            let st = session
                .engine
                .map_memory_dma(
                    &mut host,
                    &mut ws.cmdq,
                    &mut ws.msgq,
                    &mut ws.scratch,
                    &mut ws.tx_payload,
                    &mut ws.rx_payload,
                    &mut payload,
                )
                .unwrap_or_else(|e| e);
            if st == NvStatus::OK {
                wr_u64_le(top, 0x28, payload.dma_offset);
            }
            wr_u32_le(top, 0x38, st.0);
            Some(st)
        }
        _ => None,
    };
    status
}

fn status_errno(status: NvStatus) -> i32 {
    match status {
        NvStatus::OK => 0,
        NvStatus::NOT_SUPPORTED => -95,
        NvStatus::INVALID_ARGUMENT => -22,
        NvStatus(0x65) => -110, // ETIMEDOUT
        _ => -5,
    }
}

/// Returns `true` when `boot_id` identifies a Turing–Blackwell GSP-RM architecture.
pub const fn is_gsp_rm_arch(boot_id: &BootId) -> bool {
    match boot_id.arch_family() {
        Some(family) => family.uses_gsp_rm(),
        None => false,
    }
}

/// Executes the Turing–Blackwell GSP-RM firmware loader and boot handshake pipeline:
/// 1. Resolves architecture family & firmware filename (`gsp_tu10x.bin` / `gsp_ga10x.bin`).
/// 2. Requests firmware via the Linux `request_firmware` C bridge (outside the register lock).
/// 3. Validates ELF64 sections & `"580.178.04"` `.fwversion`, computes `GspRadix3Layout`,
///    and builds architecture-exact 256-byte `GspFwWprMeta`.
/// 4. Allocates DMA-coherent WPR2 metadata and `cmdq`/`msgq` page rings.
/// 5. Writes `NV_PGSP_QUEUE_HEAD/TAIL` + `NV_PGSP_FALCON_MAILBOX0/1` and runs the
///    `GSP_RUN_CPU_SEQUENCER` (`0x1002`) + `GSP_INIT_DONE` (`0x1001`) RPC handshake loop.
/// 6. When `level >= 9` (runtime mode), installs a persistent live `GspRpcSession` so
///    RM ioctls forward over the GSP command queue until teardown sends `UNLOADING_GUEST_DRIVER`.
#[inline(never)]
pub fn boot_gsp_rm(lease: &GpuLease, boot_id: BootId, level: u32) -> Result<(), i32> {
    let family = boot_id.arch_family().ok_or(-95)?;
    if !family.uses_gsp_rm() {
        return Err(-95);
    }
    let fw_family = GspFirmwareChipFamily::from_boot_id(&boot_id);
    if fw_family == GspFirmwareChipFamily::Null {
        return Err(-95);
    }
    let pci = lease.pci_token();
    unsafe {
        nv_rs_bringup_note(pci, NOTE_GSP_FAMILY, fw_family as u32);
        nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 1);
    }
    // Preserve software-only no-write gate when bringup=0.
    if level == 0 {
        return Err(-95);
    }
    // Every GSP-RM family (Turing through Blackwell) boots through the unified split-RM
    // runtime (`ga10x*.rs` + `gsp_route.rs`), selecting FWSEC+SEC2 Booter or Hopper/Blackwell
    // FMC directly from `fw_family.boot_mode()`.
    #[cfg(not(nv_rs_edu_guest))]
    if fw_family.boot_mode().is_some() && crate::ga10x::gsp_enabled() {
        return crate::ga10x::open(pci, level);
    }

    // A live session already owns this GPU's GSP, so a second open of the node must reuse
    // it. Booting again would hand GSP a second set of payload addresses, and
    // `GspSessionPool::install` would then tear down (reset included) the session it had
    // just created, publishing a session whose engine is stopped.
    if level >= 9 && has_session_for(unsafe { nv_rs_pci_gpu_id(pci) }) {
        return Ok(());
    }

    // Request firmware in sleepable process context before locking registers.
    let loaded = match unsafe { LoadedGspFirmware::request(pci, fw_family) } {
        Ok(fw) => {
            unsafe { nv_rs_bringup_note(pci, NOTE_GSP_FW_STATUS, fw.size as u32) };
            fw
        }
        Err(err) => {
            unsafe { nv_rs_bringup_note(pci, NOTE_GSP_FW_STATUS, err as u32) };
            return Err(err);
        }
    };

    // Request external bootloader firmware when this family doesn't carry a bundled image
    // (GA100, AD10x, GH100, GB10x, GB20x) — never refuse a supported family at boot.
    let loaded_bl = if nv_rs_core::gpu::gsp_ucode::bootloader_for(fw_family).is_none() {
        let bl_name = nv_rs_core::gpu::gsp_ucode::bootloader_firmware_name(fw_family);
        if !bl_name.is_empty() {
            unsafe { LoadedGspFirmware::request_path(pci, bl_name) }.ok()
        } else {
            None
        }
    } else {
        None
    };
    // Request SEC2 HS Booter Load firmware on Turing (TU10x/TU11x), GA100, GA10x, and AD10x.
    let loaded_booter = nv_rs_core::gpu::gsp_ucode::booter_firmware_names(fw_family)
        .and_then(|(load_name, _)| unsafe { LoadedGspFirmware::request_path(pci, load_name) }.ok());

    let mut ws = HeapWorkspace::allocate()?;
    let mut dma = unsafe { LinuxDma::from_owned_pci(pci, 32) }.map_err(|e| e.0)?;
    let wpr_dma = DmaBuffer::allocate(&mut dma, GSP_WPR_META_DMA_BYTES)?;
    let cmdq_dma = match DmaBuffer::allocate(&mut dma, GSP_RING_BYTES as u64) {
        Ok(b) => b,
        Err(e) => {
            wpr_dma.release(&mut dma);
            let _ = dma.close_in_place();
            return Err(e);
        }
    };
    let msgq_dma = match DmaBuffer::allocate(&mut dma, GSP_RING_BYTES as u64) {
        Ok(b) => b,
        Err(e) => {
            cmdq_dma.release(&mut dma);
            wpr_dma.release(&mut dma);
            let _ = dma.close_in_place();
            return Err(e);
        }
    };

    // `kgspCreateRadix3` / `_kgspCreateSignatureMemdesc` / CrashCat each get their own
    // sysmem buffer; none of them may alias the command or message queue. The buffers are
    // owned by the heap workspace, which also keeps this frame small.
    if let Err(e) = prepare_boot_payload_dma(
        ws.as_mut(),
        &mut dma,
        loaded.bytes(),
        boot_id,
        loaded_bl.as_ref().map(|b| b.bytes()),
    ) {
        msgq_dma.release(&mut dma);
        cmdq_dma.release(&mut dma);
        wpr_dma.release(&mut dma);
        let _ = dma.close_in_place();
        return Err(e);
    }

    // Set once the register lease is held: from that point the boot may have handed GSP a
    // payload address, so the buffers can only be released after a confirmed reset.
    let mut bootstrap_begun = false;
    let outcome_res = (|| {
        let mut guard = unsafe { lease.lock_register_io() }?;
        bootstrap_begun = true;
        if unsafe { nv_rs_unlock_ada_tensor() } {
            use nv_rs_core::gpu::ada_tensor_unlock::{try_unlock_ada_tensor, AdaUnlockStatus};
            let gpu_id = unsafe { nv_rs_pci_gpu_id(pci) };
            match try_unlock_ada_tensor(&mut guard) {
                AdaUnlockStatus::Unlocked {
                    ss0_after,
                    ss1_after,
                    ..
                } => unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, 1, 0, ss0_after, ss1_after);
                },
                AdaUnlockStatus::AlreadyUnlocked => unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, 2, 0, 0, 0);
                },
                AdaUnlockStatus::PlmLocked { plm } => unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, 3, plm, 0, 0);
                },
                AdaUnlockStatus::UnsupportedArch { arch } => unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, 4, arch, 0, 0);
                },
                AdaUnlockStatus::BusError => unsafe {
                    nv_rs_ada_tensor_unlock_log(gpu_id, 5, 0, 0, 0);
                },
            }
        }
        unsafe {
            unsafe extern "C" {
                fn nv_rs_pci_bus_master(pci: *mut c_void, enable: bool) -> i32;
            }
            let _ = nv_rs_pci_bus_master(pci, true);
        }
        let fb_size = boot_id
            .arch_family()
            .and_then(|fam| {
                nv_rs_core::mmu::vram::read_vram_bytes_for_family(fam, |reg| guard.read(reg).ok())
            })
            .unwrap_or(GSP_DEFAULT_FB_SIZE);
        let state = ws.as_mut();
        let payload = payload_boot_dma(state)?;
        let cfg = GspBootConfig {
            boot_id,
            fb_size,
            wpr_meta_dma: wpr_dma.mapping.address,
            radix3_elf_dma: payload.0,
            // Always the bundled ucode image: `prepare_boot_payload_dma` refuses a family
            // that has none, so this never aliases the command or message queue.
            bootloader_dma: payload.3 .0,
            bootloader_size: payload.3 .1,
            signature_dma: payload.1,
            crash_report_dma: payload.2,
            crash_report_size: gsp_transport::GSP_CRASH_REPORT_BYTES as u32,
            ring_pages: GSP_RING_PAGES,
            max_poll_iters: GSP_BOOT_POLL_ITERS,
            confidential_compute: false,
        };
        let state = ws.as_mut();
        let plan =
            gsp_transport::prepare_gsp_boot(loaded.bytes(), &cfg, &mut state.wpr_meta, gsp_abi())
                .map_err(status_errno)?;
        state
            .wpr_meta
            .write_le_bytes(&mut state.wpr_bytes)
            .ok_or(-22)?;
        unsafe {
            dma.write_backing(&wpr_dma.backing, 0, &state.wpr_bytes)
                .map_err(|e| e.0)?;
        }
        dma.flush_backing(&wpr_dma.backing).map_err(|e| e.0)?;
        // Run SEC2 HS Booter Load on Turing (TU10x/TU11x), GA100, GA10x, and AD10x when
        // booter_load firmware is present so SEC2 establishes WPR2 before GSP boots (#74).
        if let Some(ref booter_fw) = loaded_booter {
            run_sec2_booter_load(
                &mut guard,
                &mut dma,
                booter_fw.bytes(),
                wpr_dma.mapping.address,
            );
        }
        unsafe { nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 2) };

        let mut host = KernelSequencerHost {
            regs: &mut guard,
            reg_save_area: [0; 8],
            dma: &mut dma,
            cmdq_dma: &cmdq_dma,
            msgq_dma: &msgq_dma,
        };
        let outcome = gsp_transport::execute_gsp_boot_with_abi(
            &mut host,
            plan,
            &cfg,
            &mut state.cmdq,
            &mut state.msgq,
            &mut state.scratch,
            gsp_abi(),
        )
        .map_err(status_errno)?;
        drop(host);
        unsafe {
            nv_rs_bringup_note(pci, NOTE_GSP_SEQ_CMDS, outcome.sequencer_cmds_executed);
            nv_rs_bringup_note(pci, NOTE_GSP_STAGE, 3);
        }
        Ok(outcome)
    })();

    match outcome_res {
        Ok(outcome) if level >= 9 => {
            let gpu_id = unsafe { nv_rs_pci_gpu_id(pci) };
            let pool = unsafe { &mut *ptr::addr_of_mut!(GSP_SESSIONS) };
            if let Err(e) = pool.install(
                gpu_id,
                pci,
                family,
                outcome.indices,
                dma,
                wpr_dma,
                cmdq_dma,
                msgq_dma,
                ws,
            ) {
                return Err(e);
            }
            // Push Dynamic BAR1 P2P + unprivileged profiling + optional ECC disable registry table.
            if let Some(session) = pool
                .sessions
                .iter_mut()
                .find(|s| s.active && s.gpu_id == gpu_id)
            {
                if !session.workspace.is_null() {
                    let ws = unsafe { &mut *session.workspace };
                    let reg_cfg = nv_rs_core::gpu::gsp_rpc::GspUnlockRegistryConfig {
                        enable_resizable_bar: true,
                        enable_dyn_bar1_p2p: unsafe { nv_rs_dyn_bar1_p2p() },
                        unpriv_profiling: unsafe { nv_rs_unpriv_profiling() },
                        disable_ecc: unsafe { nv_rs_disable_ecc() },
                    };
                    if let Ok(reg_len) =
                        nv_rs_core::gpu::gsp_rpc::pack_unlock_registry(reg_cfg, &mut ws.tx_payload)
                    {
                        let queue = match (
                            session.dma.as_mut(),
                            session.cmdq_dma.as_ref(),
                            session.msgq_dma.as_ref(),
                        ) {
                            (Some(dma), Some(cmdq), Some(msgq)) => {
                                Some(GspQueueDma { dma, cmdq, msgq })
                            }
                            _ => None,
                        };
                        let mut host = GspPciHost {
                            pci: session.pci,
                            reg_save_area: [0; 8],
                            queue,
                        };
                        let _ = session.engine.rpc_call(
                            &mut host,
                            &mut ws.cmdq,
                            &mut ws.msgq,
                            &mut ws.scratch,
                            func::SET_REGISTRY,
                            &ws.tx_payload[..reg_len],
                            &mut ws.rx_payload,
                            0,
                        );
                    }
                }
            }
            Ok(())
        }
        res => {
            // A GSP that failed to boot, or booted but will not be kept, may still be
            // running with the CrashCat/radix3/signature addresses in its registers.
            // Stop it before handing those pages back to the allocator, or the device
            // can write into memory the kernel has already reused. A failure that never
            // reached the register lease cannot have handed GSP anything, so it releases
            // without a reset instead of leaking when the lock has been lost for good.
            if !bootstrap_begun || stop_gsp_engine(lease, family) {
                let state = ws.as_mut();
                if let Some(b) = state.bootloader_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.crash_report_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.signature_dma.take() {
                    b.release(&mut dma);
                }
                if let Some(b) = state.radix3_dma.take() {
                    b.release(&mut dma);
                }
                release_radix3_data(&mut state.radix3_data, &mut dma);
                msgq_dma.release(&mut dma);
                cmdq_dma.release(&mut dma);
                wpr_dma.release(&mut dma);
                let _ = dma.close_in_place();
            }
            // With no confirmation that the engine stopped, every payload buffer stays
            // allocated: leaking them is preferable to a device writing into pages the
            // kernel has already reused.
            res.map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nv_rs_core::gpu::gsp_rpc::{
        cmdq_head_reg, msgq_head_reg, pack_message, unpack_message, AllocRootPayload,
        ContinuationSplitter, NV_PGSP_CMDQ_TAIL_0, NV_PGSP_MSGQ_TAIL_0,
    };

    /// Pure mock BAR0 + sequencer host for unit-testing `GspRpcEngine` round-trips.
    struct MockGspHost {
        regs: [u32; 64],
    }

    impl MockGspHost {
        fn new() -> Self {
            Self { regs: [0; 64] }
        }

        fn idx(offset: u32) -> usize {
            ((offset >> 2) & 63) as usize
        }

        fn set_reg(&mut self, offset: u32, val: u32) {
            self.regs[Self::idx(offset)] = val;
        }
    }

    impl RegisterIo for MockGspHost {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            Ok(self.regs[Self::idx(offset)])
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.regs[Self::idx(offset)] = value;
            Ok(())
        }
    }

    impl SequencerHost for MockGspHost {
        fn delay_us(&mut self, _us: u32) {}
        fn store_reg(&mut self, _index: u32, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    fn push_gsp_reply(
        host: &mut MockGspHost,
        msgq: &mut [u8],
        msgq_head: &mut u32,
        func_id: u32,
        start_seq: u32,
        status: u32,
        payload: &[u8],
    ) {
        let mut split =
            ContinuationSplitter::new(func_id, payload, start_seq, 0, GSP_PACKET_MAX_RPC_BYTES)
                .unwrap();
        let mut frame = [0u8; MSG_PAGE_BYTES];
        let mut first = true;
        while let Some((mut hdr, chunk)) = split.next_chunk() {
            hdr.rpc_result = if first { status } else { 0 };
            hdr.rpc_result_private = 0;
            first = false;
            let (len, _) = pack_message(&mut frame, hdr.sequence, &hdr, chunk).unwrap();
            *msgq_head =
                gsp_transport::write_ring_pages(msgq, GSP_RING_PAGES, *msgq_head, &frame[..len])
                    .unwrap();
            host.set_reg(msgq_head_reg(0).unwrap(), *msgq_head);
        }
    }

    #[test]
    fn gsp_rpc_engine_end_to_end_and_continuation_roundtrip() {
        let mut host = MockGspHost::new();
        let mut eng = GspRpcEngine::new(RingIndices::new(GSP_RING_PAGES), 16);
        let mut cmdq = [0u8; GSP_RING_BYTES];
        let mut msgq = [0u8; GSP_RING_BYTES];
        let mut scratch = [0u8; GSP_SCRATCH_BYTES];
        let mut tx_buf = [0u8; GSP_MAX_RPC_PAYLOAD];
        let mut rx_buf = [0u8; GSP_MAX_RPC_PAYLOAD];
        let mut msgq_head = 0u32;

        // 1. ALLOC_ROOT (0x02): pre-queue synthetic GSP reply at seq 0
        let root_reply = [0u8; ALLOC_ROOT_PAYLOAD_BYTES];
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::ALLOC_ROOT,
            0,
            0,
            &root_reply,
        );
        let st = eng
            .alloc_root(
                &mut host,
                &mut cmdq,
                &msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                0xc1d0_0001,
                4242,
                b"cuda",
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(host.regs[MockGspHost::idx(cmdq_head_reg(0).unwrap())], 1);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, 1);

        // Verify TX frame in cmdq[0..MSG_PAGE_BYTES]
        let (_seq, tx_rpc, tx_body) = unpack_message(&cmdq[..MSG_PAGE_BYTES]).unwrap();
        assert_eq!(tx_rpc.function, func::ALLOC_ROOT);
        assert_eq!(
            AllocRootPayload::decode(tx_body).unwrap().client,
            0xc1d0_0001
        );

        // 2. MAP_MEMORY_DMA (0x0e): synthetic GSP assigns GPU VA 0x7f00_1000_0000
        let mut mdma = MapMemoryDmaPayload {
            client: 0xc1d0_0001,
            device: 0x0001_0001,
            dma: 0x0002_0001,
            memory: 0x0003_0001,
            offset: 0,
            length: 0x10000,
            flags: 0,
            dma_offset: 0,
        };
        let mut mdma_reply = [0u8; MAP_MEMORY_DMA_PAYLOAD_BYTES];
        let mut mdma_out = mdma;
        mdma_out.dma_offset = 0x0000_7f00_1000_0000;
        mdma_out.encode(&mut mdma_reply).unwrap();
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::MAP_MEMORY_DMA,
            1,
            0,
            &mdma_reply,
        );
        let st = eng
            .map_memory_dma(
                &mut host,
                &mut cmdq,
                &msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                &mut mdma,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(mdma.dma_offset, 0x0000_7f00_1000_0000);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, 2);

        // 3. Multi-page CONTINUATION_RECORD (0x47) GSP_RM_CONTROL (0x4c) round-trip (6000B payload)
        let mut big_params = [0u8; 6000];
        for (i, b) in big_params.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(13).wrapping_add(5);
        }
        let mut reply_params = big_params;
        reply_params[0] ^= 0xff;
        let hdr = RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x0002_0001,
            cmd: 0x2080_0102,
            status: 0,
            params_size: big_params.len() as u32,
        };
        let mut ctrl_reply = [0u8; RM_CONTROL_HEADER_BYTES + 6000];
        let total = hdr.encode(&reply_params, &mut ctrl_reply).unwrap();
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::GSP_RM_CONTROL,
            2,
            0,
            &ctrl_reply[..total],
        );
        let st = eng
            .rm_control(
                &mut host,
                &mut cmdq,
                &msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                0xc1d0_0001,
                0x0002_0001,
                0x2080_0102,
                &mut big_params,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        assert_eq!(big_params, reply_params);
        host.set_reg(NV_PGSP_CMDQ_TAIL_0, eng.indices.tx_head);

        // 4. UNLOADING_GUEST_DRIVER v1 (0x2f)
        let unload_reply = [0u8; UNLOADING_GUEST_DRIVER_V1_BYTES];
        let unload_seq = eng.indices.next_seq;
        push_gsp_reply(
            &mut host,
            &mut msgq,
            &mut msgq_head,
            func::UNLOADING_GUEST_DRIVER,
            unload_seq,
            0,
            &unload_reply,
        );
        let st = eng
            .unloading_guest_driver(
                &mut host,
                &mut cmdq,
                &msgq,
                &mut scratch,
                &mut tx_buf,
                &mut rx_buf,
                false,
                false,
                0,
            )
            .unwrap();
        assert_eq!(st, NvStatus::OK);
        let _ = NV_PGSP_MSGQ_TAIL_0;
    }
}
