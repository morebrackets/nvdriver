//! GA10x kernel-side RM objects: what NVIDIA's kernel side does itself for channel groups, context shares,
//! channels, GR objects and VA spaces on a GPU run by GSP-RM (open-gpu-kernel-modules 580.178.04:
//! `kernel_channel_group_api.c`, `kernel_channel_group_gv100.c`, `kernel_ctxshare.c`, `kernel_channel.c`,
//! `kernel_graphics_object.c`, `kernel_graphics_context.c`, `vaspace_api.c`, `subdevice_ctrl_timer_kernel.c`), checked
//! call by call against NVIDIA's open 580.178.04 modules running the same CUDA programs on an RTX 3090. GSP-RM gets
//! the objects; the kernel side gives them their memory (instance blocks, method buffers, GR context buffers, page
//! directories) and answers the controls that are its own.
//!
//! All entry points run under the RM API node's lock.
use core::ffi::c_void;

use crate::dma::LinuxDma;
use crate::ga10x::Ga10xGpu;
use crate::ga10x_gsp::{self, DmaBuf, EINVAL, ENOMEM, ENOSPC};
use nv_rs_core::gpu::ga10x_gsp as fw;

unsafe extern "C" {
    fn nv_rs_rmapi_os_kernel_write(token: u64, offset: u64, bytes: *const u8, length: usize)
        -> u32;
    fn nv_rs_os_capable_admin() -> bool;
    fn nv_rs_os_tgid() -> u32;
    fn nv_rs_os_cpu_clock(which: u32) -> u64;
}

const MAX_TSG: usize = 128;
const MAX_CHAN: usize = 512;
const MAX_SHARE: usize = 256;
const MAX_VAS: usize = 64;
const CHIDS: usize = 2048;
const CHID_MIN: usize = 8;

/// GR context buffers a channel group gets at its first GR object (PROMOTE_CTX MAIN, PM, PATCH).
/// Ampere/Ada default `[0x19_6000, 0x1_1b00, 0x5000]`; scaled cleanly for Hopper/Blackwell.
const CTX_SIZE: [u64; 3] = [0x19_6000, 0x1_1b00, 0x5000];

/// Returns the GPFIFO channel class for the active GSP-RM architecture family.
#[allow(dead_code)]
pub(crate) const fn channel_class_for_family(
    family: nv_rs_core::gpu::chip_arch::ArchFamily,
) -> u32 {
    use nv_rs_core::gpu::chip_arch::ArchFamily;
    match family {
        ArchFamily::Turing => 0xc46f,
        ArchFamily::Ampere | ArchFamily::Ada => 0xc56f,
        ArchFamily::Hopper => 0xc86f,
        ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin => 0xc96f,
        _ => 0xc56f,
    }
}

/// Returns `(main, pm, patch)` GR context buffer sizes for a GSP-RM architecture family.
#[allow(dead_code)]
pub(crate) const fn ctx_sizes_for_family(
    family: nv_rs_core::gpu::chip_arch::ArchFamily,
) -> [u64; 3] {
    use nv_rs_core::gpu::chip_arch::ArchFamily;
    match family {
        ArchFamily::Turing => [0x18_0000, 0x1_0000, 0x5000],
        ArchFamily::Ampere | ArchFamily::Ada => CTX_SIZE,
        ArchFamily::Hopper => [0x24_0000, 0x2_0000, 0x8000],
        ArchFamily::Blackwell1 | ArchFamily::Blackwell2 | ArchFamily::Rubin => {
            [0x28_0000, 0x2_0000, 0x8000]
        }
        _ => CTX_SIZE,
    }
}

const ST_NO_MEMORY: u32 = 0x51;
const ST_INSUFFICIENT_RESOURCES: u32 = 0x1a;
const ST_INVALID_ARGUMENT: u32 = 0x1f;
const ST_INVALID_STATE: u32 = 0x40;
const ST_NOT_SUPPORTED: u32 = 0x56;
const ST_OBJECT_NOT_FOUND: u32 = 0x57;
const ST_OUT_OF_RANGE: u32 = 0x5b;

#[derive(Clone, Copy)]
struct Tsg {
    client: u32,
    handle: u32,
    engine: u32,
    mthd_size: u32,
    mthd: [u64; 2],
    ctx_promoted: bool,
    ctx: [u64; 3],
    ctx_size: [u64; 3],
    /// The 64 subcontext ids in use.
    subctx: u64,
}

#[derive(Clone, Copy)]
struct Chan {
    client: u32,
    handle: u32,
    /// RM parent handle (`tsg` for TSG channels, `device` for standalone channels).
    parent: u32,
    /// Parent TSG handle (`0xa06c`), or `0` for standalone Device-parented channels
    /// (used by NVENC/NVDEC/NVJPG/OFA and non-TSG Vulkan/CUDA clients).
    tsg: u32,
    /// `NV2080_ENGINE_TYPE_*` for this channel (standalone or TSG).
    engine: u32,
    /// Bound `FERMI_VASPACE_A` handle (`DEV_DEFAULT_VAS` for standalone `hVASpace == 0`).
    vas: u32,
    chid: u32,
    inst: u64,
    /// Kernel-owned method buffer for standalone Device-parented channels (`0` when TSG-owned).
    own_mthd: u64,
    own_mthd_size: u32,
    /// Kernel-allocated Falcon engine context buffer for NVDEC/NVENC/NVJPG/OFA (`kflcnAllocContext`).
    flcn_ctx_pa: u64,
    flcn_ctx_va: u64,
    flcn_ctx_size: u64,
    /// The error notifier's system-memory allocation (nvdriver's OS token), 0 = none.
    err: u64,
    /// True when the error notifier resides in VRAM (`err_pa` is FB physical offset).
    err_vram: bool,
    err_pa: u64,
    err_size: u64,
    /// Notifier index for `NV_CHANNELGPFIFO_NOTIFICATION_TYPE_WORK_SUBMIT_TOKEN` (default 1,
    /// updated by `NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX`).
    notif_index: u32,
    /// The client's memory objects GSP-RM has the addresses of: USERD (`hUserdMemory[0]`) and the error notifier
    /// (`hObjectError` backing memory, 0 = none). The channel goes before either of them (`channel_using_memory`).
    userd_pa: u64,
    userd_mem: u32,
    err_mem: u32,
}

#[derive(Clone, Copy)]
struct Share {
    client: u32,
    handle: u32,
    tsg: u32,
    id: u32,
}

#[derive(Clone, Copy)]
struct Vas {
    client: u32,
    handle: u32,
    /// GSP-RM `FERMI_VASPACE_A` handle (equals `handle` for explicit VA spaces, or an internal
    /// `0x5b00_0000 | slot` handle when backing a `Device`'s implicit default VA space).
    gsp_handle: u32,
    root: u64,
}

/// The kernel-side object tables of one GA10x GPU. Valid all-zero.
pub(crate) struct Objects {
    tsg: [Tsg; MAX_TSG],
    chan: [Chan; MAX_CHAN],
    share: [Share; MAX_SHARE],
    vas: [Vas; MAX_VAS],
    chids: [u64; CHIDS / 64],
    /// Cached `NV2080_CTRL_CMD_GPU_GET_CONSTRUCTED_FALCON_INFO` (`engDesc`, `ctxBufferSize`).
    flcn_loaded: bool,
    flcn_count: usize,
    flcn_desc: [u32; 32],
    flcn_ctx_size: [u32; 32],
}

impl Objects {
    fn tsg(&mut self, client: u32, handle: u32) -> Option<usize> {
        self.tsg
            .iter()
            .position(|t| t.handle != 0 && t.client == client && t.handle == handle)
    }

    fn chan(&mut self, client: u32, handle: u32) -> Option<usize> {
        self.chan
            .iter()
            .position(|c| c.handle != 0 && c.client == client && c.handle == handle)
    }

    fn chid_used(&self, i: usize) -> bool {
        self.chids[i / 64] >> (i % 64) & 1 != 0
    }

    fn chid_set(&mut self, i: usize, on: bool) {
        if on {
            self.chids[i / 64] |= 1 << (i % 64);
        } else {
            self.chids[i / 64] &= !(1 << (i % 64));
        }
    }

    fn free_chid(&self, from: usize) -> Option<usize> {
        (from..CHIDS).find(|&i| !self.chid_used(i))
    }
}

// ---- system memory for GPU objects (method buffers, the FECS event buffer) ----

const POOL_CHUNK: u64 = 0x20_0000;
const POOL_CHUNKS: usize = 16;
const POOL_PAGES: usize = (POOL_CHUNK >> 12) as usize;

/// Coherent system memory handed to GSP-RM for objects: 2 MiB chunks (one DMA context, allocated as needed), 4 KiB
/// pages, first fit. Valid all-zero.
pub(crate) struct SysPool {
    pci: *mut c_void,
    dma: LinuxDma,
    open: bool,
    chunks: [DmaBuf; POOL_CHUNKS],
    map: [[u64; POOL_PAGES / 64]; POOL_CHUNKS],
}

static ZERO_PAGE: [u8; 4096] = [0; 4096];

impl SysPool {
    #[inline(never)]
    pub fn open(&mut self, pci: *mut c_void) -> Result<(), i32> {
        self.pci = pci;
        let dma = match unsafe { LinuxDma::from_owned_pci(pci, 47) } {
            Ok(d) => Ok(d),
            Err(e) if e.0 == ga10x_gsp::EBUSY => unsafe { LinuxDma::from_owned_pci(pci, 32) },
            Err(e) => Err(e),
        };
        self.dma = dma.map_err(|e| e.0)?;
        self.open = true;
        Ok(())
    }

    fn used(&self, c: usize, i: usize) -> bool {
        self.map[c][i / 64] >> (i % 64) & 1 != 0
    }

    fn mark(&mut self, c: usize, start: usize, n: usize, on: bool) {
        for i in start..start + n {
            if on {
                self.map[c][i / 64] |= 1 << (i % 64);
            } else {
                self.map[c][i / 64] &= !(1 << (i % 64));
            }
        }
    }

    /// `bytes` (up to 2 MiB) of zeroed system memory; its device address.
    #[inline(never)]
    pub fn alloc(&mut self, bytes: u64) -> Result<u64, i32> {
        if !self.open || bytes == 0 || bytes > POOL_CHUNK {
            return Err(EINVAL);
        }
        let n = (fw::align_up(bytes, 0x1000) >> 12) as usize;
        for c in 0..POOL_CHUNKS {
            if !self.chunks[c].live {
                self.chunks[c].alloc_into(&mut self.dma, POOL_CHUNK)?;
            }
            let mut i = 0usize;
            while i + n <= POOL_PAGES {
                match (i..i + n).find(|&k| self.used(c, k)) {
                    Some(k) => i = k + 1,
                    None => {
                        self.mark(c, i, n, true);
                        for p in i..i + n {
                            self.chunks[c].write(&mut self.dma, (p as u64) << 12, &ZERO_PAGE)?;
                        }
                        return Ok(self.chunks[c].addr() + ((i as u64) << 12));
                    }
                }
            }
        }
        Err(ENOMEM)
    }
    #[inline(never)]
    pub fn free(&mut self, addr: u64, bytes: u64) {
        if addr == 0 || bytes == 0 {
            return;
        }
        let n = (fw::align_up(bytes, 0x1000) >> 12) as usize;
        for c in 0..POOL_CHUNKS {
            let (live, base) = (self.chunks[c].live, self.chunks[c].addr());
            if live && addr >= base && addr + bytes <= base + POOL_CHUNK {
                let start = ((addr - base) >> 12) as usize;
                self.mark(c, start, n, false);
                return;
            }
        }
        ga10x_gsp::error(
            self.pci,
            b"system memory free outside the pool (address, bytes)\0",
            addr,
            bytes,
            0,
            0,
        );
    }
    #[inline(never)]
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        let (chunks, dma) = (&mut self.chunks, &mut self.dma);
        for c in chunks.iter_mut() {
            c.free(dma);
        }
        if self.dma.close_in_place().is_ok() {
            self.open = false;
        }
    }
}

// ---- VA spaces ----

/// `FERMI_VASPACE_A` the kernel side manages: page directories down to GSP-RM's reserved range, then
/// `NV90F1_CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES` on the object. `(RM status, root)`.
#[inline(never)]
pub(crate) fn vas_kernel_side(
    g: &mut Ga10xGpu,
    client: u32,
    object: u32,
) -> Result<(u32, u64), i32> {
    let slot = g
        .objs
        .vas
        .iter()
        .position(|v| v.handle == 0)
        .ok_or(ENOSPC)?;
    let mut p = crate::ga10x_mem::params(0xb8)?;
    let mut pd = [0u64; 4];
    g.mem.vas_server_pdes(&mut p.get()[..0xb8], &mut pd)?;
    let st = match g.rm_control(client, object, 0x90f1_0106, &mut p.get()[..0xb8]) {
        Ok(st) => st,
        Err(e) => {
            free_tree(g, pd[0], 0);
            return Err(e);
        }
    };
    if st != 0 {
        free_tree(g, pd[0], 0);
        return Ok((st, 0));
    }
    g.objs.vas[slot] = Vas {
        client,
        handle: object,
        gsp_handle: object,
        root: pd[0],
    };
    Ok((0, pd[0]))
}

/// Returns the PD3 root physical address for a kernel-managed VA space (`FERMI_VASPACE_A` handle
/// or `Device` handle for the implicit default VA space).
pub(crate) fn vas_root(g: &Ga10xGpu, client: u32, handle: u32) -> Option<u64> {
    g.objs
        .vas
        .iter()
        .find(|v| v.client == client && v.handle == handle && v.root != 0)
        .map(|v| v.root)
}

/// Base of kernel-internal `FERMI_VASPACE_A` handles backing each `Device`'s implicit default VA
/// space (`hVASpace == 0`, used by standalone RM channels such as NVENC/NVDEC). Each slot uses a
/// distinct `DEV_DEFAULT_VAS_BASE + slot + 1` handle so clients with multiple devices never collide.
const DEV_DEFAULT_VAS_BASE: u32 = 0x5b00_0000;

/// Ensures a `Device`'s implicit default VA space (`hVASpace == 0`) has a live kernel-managed
/// `FERMI_VASPACE_A` on GSP-RM with its split-VAS server-reserved PDEs installed, tracked under
/// `(client, device)` so freeing the `Device` releases the page tables cleanly.
/// Returns `Ok((0, gsp_vas_handle))` on success.
#[inline(never)]
pub(crate) fn ensure_device_vas_kernel_side(
    g: &mut Ga10xGpu,
    client: u32,
    device: u32,
) -> Result<(u32, u32), i32> {
    if let Some(v) = g
        .objs
        .vas
        .iter()
        .find(|v| v.client == client && v.handle == device && v.root != 0)
    {
        return Ok((0, v.gsp_handle));
    }
    let slot = g
        .objs
        .vas
        .iter()
        .position(|v| v.root == 0)
        .ok_or(ENOSPC)?;
    let gsp_handle = DEV_DEFAULT_VAS_BASE | ((slot as u32) + 1);
    let mut pb = crate::ga10x_mem::params(0x38)?;
    let va = &mut pb.get()[..0x38];
    fw::zero(va);
    // NV_VASPACE_ALLOCATION_INDEX_GPU_NEW = 0x00, flags = 0 (kernel-managed).
    let st = g.rm_alloc(client, device, gsp_handle, 0x90f1, va)?;
    if st != 0 {
        return Ok((st, 0));
    }
    match vas_kernel_side(g, client, gsp_handle) {
        Ok((0, _root)) => {
            if let Some(v) = g
                .objs
                .vas
                .iter_mut()
                .find(|v| v.client == client && v.handle == gsp_handle)
            {
                v.handle = device;
                v.gsp_handle = gsp_handle;
            }
            Ok((0, gsp_handle))
        }
        Ok((st, _)) => {
            let _ = g.rm_free(client, device, gsp_handle);
            Ok((st, 0))
        }
        Err(e) => {
            let _ = g.rm_free(client, device, gsp_handle);
            Err(e)
        }
    }
}

/// Frees a kernel-managed space's tables: every directory and page table reached from `table` that is in the
/// kernel-side area (GSP-RM's own tables below its reserved range are not ours and stay). `level` 0 = PD3.
#[inline(never)]
fn free_tree(g: &mut Ga10xGpu, table: u64, level: u32) {
    if table < g.mem.int_floor || table >= g.mem.int_top {
        return;
    }
    let (entries, stride) = match level {
        0 => (4u64, 8u64),
        1 | 2 => (512, 8),
        3 => (256, 16),
        _ => (0, 0),
    };
    for i in 0..entries {
        let off = i * stride;
        // PD0: the small-page table pointer is the upper half; the lower half is a big-page table or a 2 MiB PTE
        let halves: &[u64] = if level == 3 { &[0, 8] } else { &[0] };
        for &h in halves {
            let e = g.mem.rd64(table + off + h);
            if e & 1 != 0 || (e >> 1) & 3 == 0 {
                continue; // a PTE, or nothing
            }
            let child = ((e >> 8) & ((1 << 46) - 1)) << 12;
            if level < 3 {
                free_tree(g, child, level + 1);
            } else if child >= g.mem.int_floor && child < g.mem.int_top {
                g.mem.free(child, 0x1000);
            }
        }
    }
    g.mem.free(table, 0x1000);
}
#[inline(never)]
fn vas_release(g: &mut Ga10xGpu, i: usize) {
    let root = g.objs.vas[i].root;
    g.objs.vas[i] = Vas {
        client: 0,
        handle: 0,
        gsp_handle: 0,
        root: 0,
    };
    free_tree(g, root, 0);
}

// ---- channel groups, context shares, channels ----
#[inline(never)]
fn chan_release(g: &mut Ga10xGpu, i: usize) {
    let c = g.objs.chan[i];
    g.objs.chid_set(c.chid as usize, false);
    if c.own_mthd != 0 && c.own_mthd_size != 0 {
        g.sys.free(c.own_mthd, u64::from(c.own_mthd_size));
    }
    if c.flcn_ctx_pa != 0 && c.flcn_ctx_size != 0 {
        if c.flcn_ctx_va != 0 {
            if let Some(root) = g
                .objs
                .vas
                .iter()
                .find(|v| v.root != 0 && v.client == c.client && v.handle == c.vas)
                .map(|v| v.root)
            {
                let mut off = 0u64;
                while off < c.flcn_ctx_size {
                    g.mem.unmap4k(root, c.flcn_ctx_va + off);
                    off += 0x1000;
                }
                let _ = g.mem.tlb_invalidate(root);
            }
        }
        g.mem.free(c.flcn_ctx_pa, c.flcn_ctx_size);
    }
    let inst = c.inst;
    let c = &mut g.objs.chan[i];
    c.handle = 0;
    c.client = 0;
    c.parent = 0;
    c.tsg = 0;
    c.engine = 0;
    c.vas = 0;
    c.own_mthd = 0;
    c.own_mthd_size = 0;
    c.flcn_ctx_pa = 0;
    c.flcn_ctx_va = 0;
    c.flcn_ctx_size = 0;
    c.err = 0;
    c.err_vram = false;
    c.err_pa = 0;
    c.err_size = 0;
    c.notif_index = 0;
    c.userd_mem = 0;
    c.err_mem = 0;
    g.mem.free(inst, 0x1000);
}
#[inline(never)]
fn tsg_release(g: &mut Ga10xGpu, i: usize) {
    let t = g.objs.tsg[i];
    for &m in t.mthd.iter() {
        g.sys.free(m, u64::from(t.mthd_size));
    }
    if t.ctx_promoted {
        for k in 0..3 {
            if t.ctx[k] != 0 && t.ctx_size[k] != 0 {
                g.mem.free(t.ctx[k], t.ctx_size[k]);
            }
        }
    }
    let t = &mut g.objs.tsg[i];
    t.handle = 0;
    t.client = 0;
    t.ctx_promoted = false;
    t.ctx = [0; 3];
    t.ctx_size = [0; 3];
    t.subctx = 0;
    t.mthd = [0; 2];
}
#[inline(never)]
fn share_release(g: &mut Ga10xGpu, i: usize) {
    let s = g.objs.share[i];
    if let Some(t) = g.objs.tsg(s.client, s.tsg) {
        g.objs.tsg[t].subctx &= !(1u64 << (s.id & 63));
    }
    g.objs.share[i] = Share {
        client: 0,
        handle: 0,
        tsg: 0,
        id: 0,
    };
}

fn put_memdesc(
    p: &mut [u8],
    off: usize,
    base: u64,
    size: u64,
    aperture: u32,
    cache: u32,
) -> Result<(), i32> {
    let e = |_| EINVAL;
    fw::wr64(p, off, base).map_err(e)?;
    fw::wr64(p, off + 8, size).map_err(e)?;
    fw::wr32(p, off + 16, aperture).map_err(e)?;
    fw::wr32(p, off + 20, cache).map_err(e)
}

/// `KEPLER_CHANNEL_GROUP_A`: `NV2080_CTRL_CMD_CE_GET_FAULT_METHOD_BUFFER_SIZE` (0x20802a08) on GSP-RM's internal
/// subdevice, the alloc with the user's parameters, then the two method buffers (system memory, zeroed) through
/// `NVA06C_CTRL_CMD_INTERNAL_PROMOTE_FAULT_METHOD_BUFFERS` (0xa06c010a: `methodBufferMemdesc[2]` of { base, size,
/// alignment, addressSpace 1 = system, cpuCacheAttrib 0 }, `bar2Addr[2]` = 0, `numValidEntries` = 2; 0x58 bytes).
#[inline(never)]
pub(crate) fn tsg_alloc(
    g: &mut Ga10xGpu,
    client: u32,
    parent: u32,
    object: u32,
    params: &mut [u8],
) -> Result<u32, i32> {
    let slot = g
        .objs
        .tsg
        .iter()
        .position(|t| t.handle == 0)
        .ok_or(ENOSPC)?;
    let mut size = [0u8; 4];
    let (ic, is) = (g.mem.info.client, g.mem.info.subdevice);
    let st = g.rm_control(ic, is, 0x2080_2a08, &mut size)?;
    let size = u32::from_le_bytes(size);
    if st != 0 || size == 0 || size > 0x4_0000 {
        return Ok(if st != 0 { st } else { ST_INVALID_STATE });
    }
    let st = g.rm_alloc(client, parent, object, 0xa06c, params)?;
    if st != 0 {
        return Ok(st);
    }
    let engine = if params.len() >= 16 {
        fw::rd32(params, 12).unwrap_or(0)
    } else {
        0
    };
    {
        let t = &mut g.objs.tsg[slot];
        t.client = client;
        t.handle = object;
        t.engine = engine;
        t.mthd_size = size;
        t.mthd = [0; 2];
        t.ctx_promoted = false;
        t.ctx = [0; 3];
        t.subctx = 0;
    }
    let mut p = [0u8; 0x58];
    let mut r = Ok(0u32);
    for i in 0..2 {
        match g.sys.alloc(u64::from(size)) {
            Ok(a) => g.objs.tsg[slot].mthd[i] = a,
            Err(_) => r = Ok(ST_NO_MEMORY),
        }
    }
    if r == Ok(0) {
        // methodBufferMemdesc: base +0, size +8, alignment +16 (u64), addressSpace +24 (1 = system), cpuCacheAttrib +28
        let e = |_| EINVAL;
        for i in 0..2 {
            let m = g.objs.tsg[slot].mthd[i];
            fw::wr64(&mut p, 32 * i, m).map_err(e)?;
            fw::wr64(&mut p, 32 * i + 8, u64::from(size)).map_err(e)?;
            fw::wr64(&mut p, 32 * i + 16, 1).map_err(e)?;
            fw::wr32(&mut p, 32 * i + 24, 1).map_err(e)?;
            fw::wr32(&mut p, 32 * i + 28, 0).map_err(e)?;
        }
        fw::wr32(&mut p, 0x50, 2).map_err(e)?;
        r = g.rm_control(client, object, 0xa06c_010a, &mut p);
    }
    match r {
        Ok(0) => Ok(0),
        other => {
            // undo: GSP-RM's group goes, and its kernel-side memory only once GSP-RM freed it
            let freed = g.rm_free(client, parent, object);
            if freed == Ok(0) {
                tsg_release(g, slot);
            }
            match other {
                Ok(st) => Ok(st),
                Err(e) => Err(e),
            }
        }
    }
}

/// `FERMI_CONTEXT_SHARE_A`: the kernel side picks the subcontext id (params: hVASpace, flags, subctxId): ASYNC
/// (flags 1) the highest free one, SYNC the lowest (`kctxshareInitCommon`); the id stays taken until the share is
/// freed.
#[inline(never)]
pub(crate) fn ctxshare_alloc(
    g: &mut Ga10xGpu,
    client: u32,
    parent: u32,
    object: u32,
    params: &mut [u8],
) -> Result<u32, i32> {
    let t = g.objs.tsg(client, parent).ok_or(EINVAL)?;
    let slot = g
        .objs
        .share
        .iter()
        .position(|s| s.handle == 0)
        .ok_or(ENOSPC)?;
    if params.len() < 12 {
        return Err(EINVAL);
    }
    let used = g.objs.tsg[t].subctx;
    let async_ = fw::rd32(params, 4).unwrap_or(0) & 1 != 0;
    let id = if async_ {
        (0..64).rev().find(|&i| used & (1 << i) == 0)
    } else {
        (0..64).find(|&i| used & (1 << i) == 0)
    };
    let Some(id) = id else {
        return Ok(ST_INSUFFICIENT_RESOURCES);
    };
    fw::wr32(params, 8, id).map_err(|_| EINVAL)?;
    let st = g.rm_alloc(client, parent, object, 0x9067, params)?;
    if st == 0 {
        g.objs.tsg[t].subctx |= 1 << id;
        g.objs.share[slot] = Share {
            client,
            handle: object,
            tsg: parent,
            id,
        };
    }
    Ok(st)
}

/// `AMPERE_CHANNEL_GPFIFO_A` (`NV_CHANNEL_ALLOC_PARAMS`, 0x170 bytes): the user's part up to `hObjectEccError`
/// (0x90) as given; the ChID ours, pinned through flags `USERD_INDEX_PAGE_FIXED` (21) with page (20:12) = ChID / 8
/// and index (10:8) = ChID % 8; `PRIVILEGED_CHANNEL` (5) set only for a process with CAP_SYS_ADMIN, as NVIDIA's
/// kernel side does (the caller's bit is ignored); a 4 KiB instance block in video memory with RAMFC its first
/// 0x200 bytes; USERD and the error notifier at their physical addresses; the group's method buffer of the
/// channel's runqueue (flags 4:4); `internalFlags` PRIVILEGE (1:0) ADMIN or USER, ERROR_NOTIFIER_TYPE (3:2) MEMORY 3
/// or NONE 1, ECC_ERROR_NOTIFIER_TYPE (5:4) NONE 1; `ProcessID`. The ChID goes back to the caller (`cid`, +0x84).
/// `err_token` is the error notifier's allocation (written by [`work_submit_token`]).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn channel_alloc(
    g: &mut Ga10xGpu,
    client: u32,
    parent: u32,
    object: u32,
    class: u32,
    user: &mut [u8],
    userd_pa: u64,
    err_pa: u64,
    err_token: u64,
    err_size: u64,
    err_vram: bool,
    err_mem: u32,
) -> Result<u32, i32> {
    let tsg_idx = g.objs.tsg(client, parent);
    let slot = g
        .objs
        .chan
        .iter()
        .position(|c| c.handle == 0)
        .ok_or(ENOSPC)?;
    let chid = g.objs.free_chid(CHID_MIN).ok_or(ENOSPC)? as u32;
    let mut pb = crate::ga10x_mem::params(0x170)?;
    let p = &mut pb.get()[..0x170];
    fw::copy(&mut p[..0x90], user);
    let admin = unsafe { nv_rs_os_capable_admin() };
    let mut flags = fw::rd32(p, 0x14).unwrap_or(0);
    let rq = (flags >> 4) & 1;
    // Clear USERD_INDEX_PAGE_FIXED/VALUE (21:12), USERD_INDEX_FIXED/VALUE (11:8), PRIVILEGED (5).
    // PAGE_FIXED=1 with INDEX_FIXED=1 returns NV_ERR_INVALID_STATE in GSP-RM.
    flags &= !((0x3ff << 12) | (0xf << 8) | (1 << 5));
    flags |= (1 << 21) | (chid / 8) << 12 | (chid % 8) << 8;
    if admin {
        flags |= 1 << 5;
    }
    let mut chan_vas_key = fw::rd32(p, 0x1c).unwrap_or(0);
    if tsg_idx.is_none() && chan_vas_key == 0 {
        let (st, gsp_vas) = ensure_device_vas_kernel_side(g, client, parent)?;
        if st != 0 {
            return Ok(st);
        }
        fw::wr32(p, 0x1c, gsp_vas).map_err(|_| EINVAL)?;
        chan_vas_key = parent;
    }
    let (mthd_pa, mthd_size, own_mthd, phys_tsg, chan_engine) = match tsg_idx {
        Some(t) => {
            let tsg = g.objs.tsg[t];
            (tsg.mthd[rq as usize], tsg.mthd_size, 0u64, 0u32, tsg.engine)
        }
        None => {
            // Standalone Device-parented channel (NVENC / NVDEC / NVJPG / OFA / non-TSG):
            // mirrors `kchannelConstruct_IMPL` + `_kchannelSendChannelAllocRpc`, which wraps
            // the channel in an implicit physical TSG (`hPhysChannelGroup`) with its own
            // fault method buffer in system memory.
            let mut sz_bytes = [0u8; 4];
            let (ic, is) = (g.mem.info.client, g.mem.info.subdevice);
            let st = g.rm_control(ic, is, 0x2080_2a08, &mut sz_bytes)?;
            let sz = u32::from_le_bytes(sz_bytes);
            if st != 0 || sz == 0 || sz > 0x4_0000 {
                return Ok(if st != 0 { st } else { ST_INVALID_STATE });
            }
            let m = g.sys.alloc(u64::from(sz))?;
            let eng = fw::rd32(p, 0x80).unwrap_or(0);
            let implicit_tsg = 0x5a00_0000u32 | (chid & 0xfff);
            (m, sz, m, implicit_tsg, eng)
        }
    };
    let inst = match g.mem.alloc(0x1000, 0x1000) {
        Some(a) => a,
        None => {
            if own_mthd != 0 {
                g.sys.free(own_mthd, u64::from(mthd_size));
            }
            return Err(ENOMEM);
        }
    };
    let e = |_| EINVAL;
    fw::wr32(p, 0x14, flags).map_err(e)?;
    fw::wr32(p, 0x84, 0).map_err(e)?;
    put_memdesc(p, 0x90, inst, 0x1000, 2, 1)?; // instanceMem
    put_memdesc(p, 0xa8, userd_pa, 0x200, 2, 1)?; // userdMem
    put_memdesc(p, 0xc0, inst, 0x200, 2, 1)?; // ramfcMem
    put_memdesc(p, 0xd8, mthd_pa, u64::from(mthd_size), 1, 0)?; // mthdbufMem
    if phys_tsg != 0 {
        fw::wr32(p, 0xf0, phys_tsg).map_err(e)?; // hPhysChannelGroup
    }
    if err_pa != 0 {
        let (ap, cache) = if err_vram { (2, 1) } else { (1, 0) };
        let desc_sz = if err_size != 0 { err_size } else { 0x1000 };
        put_memdesc(p, 0xf8, err_pa, desc_sz, ap, cache)?; // errorNotifierMem
    }
    let notifier = if err_pa != 0 { 3u32 } else { 1 };
    fw::wr32(p, 0xf4, u32::from(admin) | notifier << 2 | 1 << 4).map_err(e)?;
    fw::wr32(p, 0x128, unsafe { nv_rs_os_tgid() }).map_err(e)?;
    let st = match g.rm_alloc(client, parent, object, class, p) {
        Ok(st) => st,
        Err(err) => {
            g.mem.free(inst, 0x1000);
            if own_mthd != 0 {
                g.sys.free(own_mthd, u64::from(mthd_size));
            }
            return Err(err);
        }
    };
    if st != 0 {
        g.mem.free(inst, 0x1000);
        if own_mthd != 0 {
            g.sys.free(own_mthd, u64::from(mthd_size));
        }
        return Ok(st);
    }
    {
        let c = &mut g.objs.chan[slot];
        c.client = client;
        c.handle = object;
        c.parent = parent;
        c.tsg = if tsg_idx.is_some() { parent } else { 0 };
        c.engine = chan_engine;
        c.vas = chan_vas_key;
        c.chid = chid;
        c.inst = inst;
        c.own_mthd = own_mthd;
        c.own_mthd_size = if own_mthd != 0 { mthd_size } else { 0 };
        c.flcn_ctx_pa = 0;
        c.flcn_ctx_va = 0;
        c.flcn_ctx_size = 0;
        c.err = if err_pa != 0 && !err_vram { err_token } else { 0 };
        c.err_vram = err_pa != 0 && err_vram;
        c.err_pa = err_pa;
        c.err_size = if err_pa != 0 {
            err_size.max(0x1000)
        } else {
            0
        };
        c.notif_index = 1;
        c.userd_pa = userd_pa;
        c.userd_mem = fw::rd32(user, 0x20).unwrap_or(0);
        c.err_mem = if err_pa != 0 { err_mem } else { 0 };
    }
    g.objs.chid_set(chid as usize, true);
    if user.len() >= 0x88 {
        fw::wr32(user, 0x84, chid).map_err(e)?;
    }
    Ok(0)
}

// ---- GR contexts ----

const GOLD_CLIENT: u32 = 0xc1e0_f001;
const GOLD_DEVICE: u32 = 0xcaf0_0000;
const GOLD_SUBDEV: u32 = 0xcaf0_0001;
const GOLD_GROUP: u32 = 0xcaf0_0002;
const GOLD_VAS: u32 = 0xbaba_0042;
const GOLD_CHAN: u32 = 0xbaba_0045;
const GOLD_GR: u32 = 0xbaba_0046;

/// A golden attempt's temporaries (0: none): main, patch, instance block and USERD in video memory, the method buffer
/// in system memory. `held`: the free of that attempt's golden client failed, so GSP-RM may still have the client, its
/// VA space (with our tables) and these buffers.
#[derive(Clone, Copy)]
pub(crate) struct GoldenTemps {
    held: bool,
    vid: [u64; 4],
    vid_size: [u64; 4],
    mthd: u64,
    mthd_size: u64,
}

/// The golden context. Before any client's GR context, NVIDIA's kernel side makes one GR channel of its own during
/// init: an internal client with device, subdevice and a kernel-managed VA space, a channel under the device (engine
/// GR0, no subcontexts, privileged, internalFlags 0x16, hPhysChannelGroup naming its internal group), PROMOTE_CTX of
/// the main, patch, global and FECS / priv-access buffers at VAs it mapped itself, and a 3D object (AMPERE_B 0xc797,
/// no parameters); GSP-RM captures the golden context image there. Then all of it is freed: in GSP-RM, and here the
/// VA space's tables and the temporary buffers. Without it the first client context GSP-RM builds faults
/// (INJECTED_BUNDLE_ERROR through subcontext 0's empty PDB).
#[inline(never)]
fn golden(g: &mut Ga10xGpu) -> Result<(), i32> {
    // an earlier attempt whose client free failed: that free again first. Until GSP-RM confirms it, nothing of that
    // attempt is freed and no new attempt starts (it would ask GSP-RM for the same handles). When that attempt made
    // the golden context, only this cleanup is left, and each GR allocation tries it again
    if g.golden_held.held {
        if g.rm_free(GOLD_CLIENT, 0, GOLD_CLIENT) != Ok(0) {
            return if g.golden_done {
                Ok(())
            } else {
                Err(ga10x_gsp::EBUSY)
            };
        }
        ga10x_gsp::note(
            g.pci,
            b"golden: earlier client freed, its memory released\0",
            0,
            0,
            0,
            0,
        );
        let t = g.golden_held;
        g.golden_held.held = false;
        golden_release(g, t);
    }
    if g.golden_done {
        return Ok(());
    }
    let ctx = g.ctx_sizes();
    let main = g.mem.alloc(ctx[0], 0x1000);
    let patch = g.mem.alloc(ctx[2], 0x1000);
    let inst = g.mem.alloc(0x1000, 0x1000);
    let userd = g.mem.alloc(0x1000, 0x1000);
    let chid = g.objs.free_chid(1).filter(|&c| c < CHID_MIN);
    let mut size = [0u8; 4];
    let (ic, is) = (g.mem.info.client, g.mem.info.subdevice);
    let st = g.rm_control(ic, is, 0x2080_2a08, &mut size);
    let size = u64::from(u32::from_le_bytes(size));
    let mthd = if size != 0 {
        g.sys.alloc(size).ok()
    } else {
        None
    };
    // whether GSP-RM may hold the golden client (and so the buffers below it)
    let mut client = false;
    let r = match (main, patch, inst, userd, chid, st, mthd) {
        (Some(main), Some(patch), Some(inst), Some(userd), Some(chid), Ok(0), Some(mthd)) => {
            golden_run(
                g,
                main,
                patch,
                ctx,
                inst,
                userd,
                chid as u32,
                mthd,
                size,
                &mut client,
            )
        }
        _ => {
            ga10x_gsp::error(
                g.pci,
                b"golden: setup (chid, method buffer size)\0",
                chid.unwrap_or(usize::MAX) as u64,
                size,
                0,
                0,
            );
            Err(ENOMEM)
        }
    };
    let t = GoldenTemps {
        held: false,
        vid: [
            main.unwrap_or(0),
            patch.unwrap_or(0),
            inst.unwrap_or(0),
            userd.unwrap_or(0),
        ],
        vid_size: [ctx[0], ctx[2], 0x1000, 0x1000],
        mthd: mthd.unwrap_or(0),
        mthd_size: size,
    };
    // all of it was GSP-RM's to keep only until the free of its client; without a client GSP-RM never had any of it.
    // A failed free keeps it all, and the next attempt frees that client first
    if !client {
        golden_release(g, t);
    } else {
        let freed = g.rm_free(GOLD_CLIENT, 0, GOLD_CLIENT);
        if freed == Ok(0) {
            golden_release(g, t);
        } else {
            ga10x_gsp::error(
                g.pci,
                b"golden: client free (status, error), its memory kept\0",
                u64::from(freed.unwrap_or(u32::MAX)),
                freed.err().unwrap_or(0) as u64,
                0,
                0,
            );
            g.golden_held = GoldenTemps { held: true, ..t };
        }
    }
    r
}

/// Frees a golden attempt's temporaries: the VA space's tables and the buffers. Only once GSP-RM has no golden client.
#[inline(never)]
fn golden_release(g: &mut Ga10xGpu, t: GoldenTemps) {
    if let Some(i) = g
        .objs
        .vas
        .iter()
        .position(|v| v.handle == GOLD_VAS && v.client == GOLD_CLIENT)
    {
        vas_release(g, i);
    }
    for (pa, sz) in t.vid.into_iter().zip(t.vid_size) {
        if pa != 0 && sz != 0 {
            g.mem.free(pa, sz);
        }
    }
    if t.mthd != 0 {
        g.sys.free(t.mthd, t.mthd_size);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn golden_run(
    g: &mut Ga10xGpu,
    main: u64,
    patch: u64,
    ctx: [u64; 3],
    inst: u64,
    userd: u64,
    chid: u32,
    mthd: u64,
    mthd_size: u64,
    client: &mut bool,
) -> Result<(), i32> {
    let (chan_class, gr_class) = g.golden_classes();
    // VAs as NVIDIA's kernel side used: main, patch, bundle CB, pagepool, attribute CB, RTV, FECS event, priv access
    // map (not mapped), unrestricted priv access map
    const GID: [u16; 9] = [0, 2, 3, 4, 5, 6, 9, 10, 11];
    const GVA: [u64; 9] = [
        0x1_2002_0000,
        0x1_201b_6000,
        0x1_201b_b000,
        0x1_2024_0000,
        0x1_2100_0000,
        0x1_2026_0000,
        0x1_2001_0000,
        0,
        0x1_201c_0000,
    ];
    let mut gva = GVA;
    if ctx[0] > GVA[1] - GVA[0] {
        gva[0] = 0x1_2400_0000;
    }
    if ctx[2] > GVA[2] - GVA[1] {
        gva[1] = 0x1_2500_0000;
    }
    let mut pb = crate::ga10x_mem::params(0x230)?;
    let fail = |g: &Ga10xGpu, what: &'static [u8], st: u32| {
        ga10x_gsp::error(g.pci, what, u64::from(st), 0, 0, 0);
        Err(ga10x_gsp::EIO)
    };
    // client (NV0000_ALLOC_PARAMETERS: hClient, processID), device, subdevice, VA space
    {
        let p = &mut pb.get()[..120];
        fw::wr32(p, 0, GOLD_CLIENT).map_err(|_| EINVAL)?;
        fw::wr32(p, 4, u32::MAX).map_err(|_| EINVAL)?;
        // from here GSP-RM may have the client (a transport error leaves that open); a refusal says it has not
        *client = true;
        let st = g.rm_alloc(GOLD_CLIENT, 0, GOLD_CLIENT, 0, p)?;
        if st != 0 {
            *client = false;
            return fail(g, b"golden: client (status)\0", st);
        }
    }
    for (parent, object, class, len) in [
        (GOLD_CLIENT, GOLD_DEVICE, 0x80u32, 0x38usize),
        (GOLD_DEVICE, GOLD_SUBDEV, 0x2080, 4),
        (GOLD_DEVICE, GOLD_VAS, 0x90f1, 0x38),
    ] {
        let p = &mut pb.get()[..len];
        fw::zero(p);
        let st = g.rm_alloc(GOLD_CLIENT, parent, object, class, p)?;
        if st != 0 {
            return fail(g, b"golden: device / subdevice / VA space (status)\0", st);
        }
    }
    let (st, root) = vas_kernel_side(g, GOLD_CLIENT, GOLD_VAS)?;
    if st != 0 {
        return fail(g, b"golden: VA space directories (status)\0", st);
    }
    // the buffers at their VAs, 4 KiB pages in the space's tables
    for i in 0..9 {
        if gva[i] == 0 {
            continue;
        }
        let (pa, sz, sys) = match GID[i] {
            0 => (main, ctx[0], false),
            2 => (patch, ctx[2], false),
            id => (
                g.gr_global_pa[id as usize],
                g.gr_global_size[id as usize],
                id == 9,
            ),
        };
        let mut off = 0u64;
        while off < sz && pa != 0 {
            g.mem.map4k(root, gva[i] + off, pa + off, sys)?;
            off += 0x1000;
        }
    }
    g.mem.tlb_invalidate(0)?;
    // the channel (as NVIDIA's: GPFIFO none, 0x20 entries, flags PAGE_FIXED + ChID, PRIVILEGED; engine GR0)
    {
        let p = &mut pb.get()[..0x170];
        fw::zero(p);
        let e = |_| EINVAL;
        fw::wr32(p, 0x10, 0x20).map_err(e)?;
        fw::wr32(
            p,
            0x14,
            (1 << 21) | (chid / 8) << 12 | (chid % 8) << 8 | (1 << 5),
        )
        .map_err(e)?;
        fw::wr32(p, 0x1c, GOLD_VAS).map_err(e)?;
        fw::wr32(p, 0x80, 1).map_err(e)?;
        put_memdesc(p, 0x90, inst, 0x1000, 2, 1)?;
        put_memdesc(p, 0xa8, userd, 0x200, 2, 1)?;
        put_memdesc(p, 0xc0, inst, 0x200, 2, 1)?;
        put_memdesc(p, 0xd8, mthd, mthd_size, 1, 0)?;
        fw::wr32(p, 0xf0, GOLD_GROUP).map_err(e)?;
        fw::wr32(p, 0xf4, 0x16).map_err(e)?; // PRIVILEGE KERNEL, notifiers NONE
        fw::wr32(p, 0x128, unsafe { nv_rs_os_tgid() }).map_err(e)?;
        let st = g.rm_alloc(GOLD_CLIENT, GOLD_DEVICE, GOLD_CHAN, chan_class, p)?;
        ga10x_gsp::note(
            g.pci,
            b"golden: channel (chid, instance, root, status)\0",
            u64::from(chid),
            inst,
            root,
            u64::from(st),
        );
        if st != 0 {
            return fail(g, b"golden: channel (status)\0", st);
        }
    }
    // PROMOTE_CTX on the subdevice: hChanClient, hObject = the channel; entries with VAs
    {
        let p = &mut pb.get()[..0x230];
        fw::zero(p);
        let e = |_| EINVAL;
        fw::wr32(p, 0x00, 1).map_err(e)?;
        fw::wr32(p, 0x0c, GOLD_CLIENT).map_err(e)?;
        fw::wr32(p, 0x10, GOLD_CHAN).map_err(e)?;
        let mut n = 0usize;
        for i in 0..9 {
            let id = GID[i];
            let (pa, sz) = match id {
                0 => (main, ctx[0]),
                2 => (patch, ctx[2]),
                id => (g.gr_global_pa[id as usize], g.gr_global_size[id as usize]),
            };
            if pa == 0 {
                continue;
            }
            let o = 0x30 + 0x20 * n;
            if matches!(id, 0 | 2 | 9 | 10 | 11) {
                fw::wr64(p, o, pa).map_err(e)?;
                fw::wr64(p, o + 0x10, sz).map_err(e)?;
                fw::wr32(p, o + 0x18, if id == 9 { 5 } else { 4 }).map_err(e)?;
                fw::wr8(p, o + 0x1e, 1).map_err(e)?;
            }
            fw::wr64(p, o + 0x08, gva[i]).map_err(e)?;
            fw::wr16(p, o + 0x1c, id).map_err(e)?;
            fw::wr8(p, o + 0x1f, u8::from(gva[i] == 0)).map_err(e)?;
            n += 1;
        }
        fw::wr32(p, 0x28, n as u32).map_err(e)?;
        let st = g.rm_control(GOLD_CLIENT, GOLD_SUBDEV, 0x2080_012b, p)?;
        ga10x_gsp::note(
            g.pci,
            b"golden: promote (buffers, status)\0",
            n as u64,
            u64::from(st),
            0,
            0,
        );
        if st != 0 {
            return fail(g, b"golden: promote (status)\0", st);
        }
    }
    // the 3D object: GSP-RM captures the golden context
    let st = g.rm_alloc(GOLD_CLIENT, GOLD_CHAN, GOLD_GR, gr_class, &mut [])?;
    ga10x_gsp::note(
        g.pci,
        b"golden: 3D class (class, status)\0",
        u64::from(gr_class),
        u64::from(st),
        0,
        0,
    );
    if st != 0 {
        return fail(g, b"golden: 3D class (status)\0", st);
    }
    g.golden_done = true;
    g.gr_global_init = true;
    Ok(())
}

/// A compute object under a channel: the group's GR context buffers (main, PM, patch: video memory from the
/// kernel-side area) promoted with bInitialize + bNonmapped before the group's first compute object
/// (`NV2080_CTRL_CMD_GPU_PROMOTE_CTX` 0x2080012b on the client's subdevice); the GPU's first also gets the FECS event
/// buffer and the two priv access maps initialized. The golden context first, once per GPU: without it the allocation
/// fails (the first client context GSP-RM would build without one faults).
#[inline(never)]
pub(crate) fn gr_object_alloc(
    g: &mut Ga10xGpu,
    client: u32,
    subdevice: u32,
    parent: u32,
    object: u32,
    class: u32,
    params: &mut [u8],
) -> Result<u32, i32> {
    let c = g.objs.chan(client, parent).ok_or(EINVAL)?;
    let tsg_handle = g.objs.chan[c].tsg;
    let t = g.objs.tsg(client, tsg_handle).ok_or(EINVAL)?;
    // Ok also when the golden context is in place and only the cleanup of its attempt is pending
    if !g.golden_done || g.golden_held.held {
        if let Err(e) = golden(g) {
            ga10x_gsp::error(g.pci, b"golden context (error)\0", e as u64, 0, 0, 0);
            return Ok(if e == ENOMEM {
                ST_NO_MEMORY
            } else {
                ST_INVALID_STATE
            });
        }
    }
    if !g.objs.tsg[t].ctx_promoted {
        // the parameter block is filled before the buffers are allocated, all but their addresses: after that the
        // only early returns free them
        let mut pb = crate::ga10x_mem::params(0x230)?;
        let p = &mut pb.get()[..0x230];
        let e = |_| EINVAL;
        fw::wr32(p, 0x00, 1).map_err(e)?; // engineType GR0
        fw::wr32(p, 0x0c, client).map_err(e)?; // hChanClient
        fw::wr32(p, 0x10, parent).map_err(e)?; // hObject: the channel
        let mut n = 3usize;
        if !g.gr_global_init {
            for id in [9u16, 10, 11] {
                let pa = g.gr_global_pa[id as usize];
                if pa == 0 {
                    continue;
                }
                let o = 0x30 + 0x20 * n;
                fw::wr64(p, o, pa).map_err(e)?;
                fw::wr64(p, o + 0x10, g.gr_global_size[id as usize]).map_err(e)?;
                fw::wr32(p, o + 0x18, if id == 9 { 5 } else { 4 }).map_err(e)?;
                fw::wr16(p, o + 0x1c, id).map_err(e)?;
                fw::wr8(p, o + 0x1e, 1).map_err(e)?;
                fw::wr8(p, o + 0x1f, 1).map_err(e)?;
                n += 1;
            }
        }
        let ctx = g.ctx_sizes();
        fw::wr32(p, 0x28, n as u32).map_err(e)?;
        for k in 0..3 {
            let o = 0x30 + 0x20 * k;
            fw::wr64(p, o + 0x10, ctx[k]).map_err(e)?;
            fw::wr32(p, o + 0x18, 4).map_err(e)?; // physAttr as NVIDIA's kernel side sent it
            fw::wr16(p, o + 0x1c, k as u16).map_err(e)?; // MAIN, PM, PATCH
            fw::wr8(p, o + 0x1e, 1).map_err(e)?; // bInitialize
            fw::wr8(p, o + 0x1f, 1).map_err(e)?; // bNonmapped
        }
        let mut pa = [0u64; 3];
        for k in 0..3 {
            let a = g.mem.alloc(ctx[k], 0x1000);
            let placed = a.is_some_and(|a| fw::wr64(p, 0x30 + 0x20 * k, a).is_ok());
            if let Some(a) = a {
                pa[k] = a;
            }
            if !placed {
                for (a, sz) in pa.into_iter().zip(ctx) {
                    if a != 0 {
                        g.mem.free(a, sz);
                    }
                }
                return Ok(ST_NO_MEMORY);
            }
        }
        let st = g.rm_control(client, subdevice, 0x2080_012b, p);
        if st != Ok(0) {
            for k in 0..3 {
                g.mem.free(pa[k], ctx[k]);
            }
            return st;
        }
        g.gr_global_init = true;
        g.objs.tsg[t].ctx_promoted = true;
        g.objs.tsg[t].ctx = pa;
        g.objs.tsg[t].ctx_size = ctx;
    }
    g.rm_alloc(client, parent, object, class, params)
}

fn media_eng_desc(nv2080_engine: u32) -> Option<u32> {
    fw::media_eng_desc(nv2080_engine)
}

/// Queries (and caches) `NV2080_CTRL_CMD_GPU_GET_CONSTRUCTED_FALCON_INFO` (`0x208001b0`) from
/// GSP-RM to obtain the exact `ctxBufferSize` for a Falcon engine descriptor (`gpu.c:5350`).
#[inline(never)]
fn falcon_ctx_buffer_size(g: &mut Ga10xGpu, eng_desc: u32) -> Result<u32, i32> {
    if !g.objs.flcn_loaded {
        let mut pb = crate::ga10x_mem::params(0x504)?;
        let p = &mut pb.get()[..0x504];
        let (ic, is) = (g.mem.info.client, g.mem.info.subdevice);
        let st = g.rm_control(ic, is, 0x2080_01b0, p)?;
        if st == 0 {
            let count = (fw::rd32(p, 0).unwrap_or(0) as usize).min(32);
            for i in 0..count {
                let off = 4 + i * 20;
                g.objs.flcn_desc[i] = fw::rd32(p, off).unwrap_or(0);
                g.objs.flcn_ctx_size[i] = fw::rd32(p, off + 8).unwrap_or(0);
            }
            g.objs.flcn_count = count;
            g.objs.flcn_loaded = true;
        } else {
            return Ok(0);
        }
    }
    for i in 0..g.objs.flcn_count {
        if g.objs.flcn_desc[i] == eng_desc {
            return Ok(g.objs.flcn_ctx_size[i]);
        }
    }
    Ok(0)
}

/// Per-ChID stride (1 MiB) in the kernel-reserved Falcon context VA window.
const FLCN_CTX_VA_BASE: u64 = 0x0000_00f8_0000_0000;
const FLCN_CTX_VA_STRIDE: u64 = 0x0010_0000;

/// Video/media Falcon object (`NVC*B7_VIDEO_ENCODER`, `NVC*B0_VIDEO_DECODER`, `NVC*D1_VIDEO_NVJPG`,
/// `NVC*FA_VIDEO_OFA`) under a channel: mirrors `msencctxConstructHal_KERNEL` /
/// `nvdecctxConstructHal_KERNEL` -> `kflcnAllocContext_IMPL` (`kernel_falcon.c:279`):
/// allocates a zeroed Falcon context buffer of `ctxBufferSize`, maps it into the channel's
/// kernel-managed VA space (or promotes physical address when externally owned), calls
/// `NV2080_CTRL_CMD_GPU_PROMOTE_CTX` (`0x2080012b`), and forwards `GSP_RM_ALLOC`.
#[inline(never)]
pub(crate) fn media_object_alloc(
    g: &mut Ga10xGpu,
    client: u32,
    subdevice: u32,
    parent: u32,
    object: u32,
    class: u32,
    params: &mut [u8],
) -> Result<u32, i32> {
    let c = g.objs.chan(client, parent).ok_or(EINVAL)?;
    let (chid, eng_type, chan_vas, has_ctx) = {
        let ch = &g.objs.chan[c];
        (ch.chid, ch.engine, ch.vas, ch.flcn_ctx_pa != 0)
    };
    let eng_desc = media_eng_desc(eng_type);
    let ctx_size = match eng_desc {
        Some(d) => falcon_ctx_buffer_size(g, d)?,
        None => 0,
    };
    if ctx_size != 0 && !has_ctx {
        let sz = fw::align_up(u64::from(ctx_size), 0x1000);
        if sz > FLCN_CTX_VA_STRIDE {
            return Ok(ST_OUT_OF_RANGE);
        }
        let Some(pa) = g.mem.alloc(sz, 0x1000) else {
            return Ok(ST_NO_MEMORY);
        };
        let vas_root = g
            .objs
            .vas
            .iter()
            .find(|v| v.root != 0 && v.client == client && v.handle == chan_vas)
            .map(|v| v.root)
            .unwrap_or(0);
        let mut va = 0u64;
        let mut pb = match crate::ga10x_mem::params(0x230) {
            Ok(b) => b,
            Err(e) => {
                g.mem.free(pa, sz);
                return Err(e);
            }
        };
        let p = &mut pb.get()[..0x230];
        let e = |_| EINVAL;
        fw::wr32(p, 0x00, eng_type).map_err(e)?;
        fw::wr32(p, 0x04, client).map_err(e)?;
        fw::wr32(p, 0x08, chid).map_err(e)?;
        fw::wr32(p, 0x0c, client).map_err(e)?;
        fw::wr32(p, 0x10, parent).map_err(e)?;
        fw::wr64(p, 0x20, u64::from(ctx_size)).map_err(e)?;
        if vas_root != 0 {
            va = FLCN_CTX_VA_BASE + (u64::from(chid) * FLCN_CTX_VA_STRIDE);
            let mut off = 0u64;
            while off < sz {
                if let Err(err) = g.mem.map4k(vas_root, va + off, pa + off, false) {
                    let mut u = 0u64;
                    while u < off {
                        g.mem.unmap4k(vas_root, va + u);
                        u += 0x1000;
                    }
                    g.mem.free(pa, sz);
                    return Err(err);
                }
                off += 0x1000;
            }
            let _ = g.mem.tlb_invalidate(vas_root);
            fw::wr64(p, 0x18, va).map_err(e)?;
            fw::wr32(p, 0x28, 0).map_err(e)?;
        } else {
            fw::wr32(p, 0x28, 1).map_err(e)?;
            fw::wr64(p, 0x30, pa).map_err(e)?;
            fw::wr64(p, 0x40, sz).map_err(e)?;
            fw::wr32(p, 0x48, 4).map_err(e)?;
            fw::wr16(p, 0x4c, 0).map_err(e)?;
            fw::wr8(p, 0x4e, 1).map_err(e)?;
            fw::wr8(p, 0x4f, 1).map_err(e)?;
        }
        let st = g.rm_control(client, subdevice, 0x2080_012b, p);
        if st != Ok(0) {
            if vas_root != 0 {
                let mut off = 0u64;
                while off < sz {
                    g.mem.unmap4k(vas_root, va + off);
                    off += 0x1000;
                }
                let _ = g.mem.tlb_invalidate(vas_root);
            }
            g.mem.free(pa, sz);
            return st;
        }
        // Retained on the channel until `chan_release` (even if `rm_alloc` below fails)
        // because GSP-RM now holds the promoted context reference for the channel's lifetime.
        let ch = &mut g.objs.chan[c];
        ch.flcn_ctx_pa = pa;
        ch.flcn_ctx_va = va;
        ch.flcn_ctx_size = sz;
    }
    g.rm_alloc(client, parent, object, class, params)
}

// ---- channel queries and controls the kernel side answers ----
/// A channel of `client` whose USERD or error notifier is the client's memory object `memory`: `(channel, group)`.
pub(crate) fn channel_using_memory(g: &Ga10xGpu, client: u32, memory: u32) -> Option<(u32, u32)> {
    if memory == 0 {
        return None;
    }
    g.objs
        .chan
        .iter()
        .find(|c| {
            c.handle != 0 && c.client == client && (c.userd_mem == memory || c.err_mem == memory)
        })
        .map(|c| (c.handle, c.parent))
}

/// `NVC36F_CTRL_CMD_GPFIFO_SET_WORK_SUBMIT_TOKEN_NOTIF_INDEX` (0xc36f010a):
/// Kernel-side only on GSP-RM (mirrors `kchannelCtrlCmdGpfifoSetWorkSubmitTokenNotifIndex_IMPL` +
/// `kchannelUpdateWorkSubmitTokenNotifIndex_IMPL` in 580.126.09 `kernel_channel.c`).
#[inline(never)]
pub(crate) fn set_work_submit_token_notif_index(
    g: &mut Ga10xGpu,
    client: u32,
    object: u32,
    index: u32,
) -> u32 {
    let Some(c) = g.objs.chan(client, object) else {
        return ST_OBJECT_NOT_FOUND;
    };
    // Clobbering slot 0 (NV_CHANNELGPFIFO_NOTIFICATION_TYPE_ERROR) is illegal.
    if index == 0 {
        return ST_INVALID_ARGUMENT;
    }
    let Some(needed) = u64::from(index).checked_add(1).and_then(|n| n.checked_mul(16)) else {
        return ST_OUT_OF_RANGE;
    };
    let ch = g.objs.chan[c];
    if ch.err_mem == 0 || ch.err_size == 0 {
        return ST_OBJECT_NOT_FOUND;
    }
    if ch.err_size < needed {
        return ST_OUT_OF_RANGE;
    }
    g.objs.chan[c].notif_index = index;
    0
}

#[inline(never)]
pub(crate) fn channel_chid(g: &mut Ga10xGpu, client: u32, object: u32) -> Option<u32> {
    let c = g.objs.chan(client, object)?;
    Some(g.objs.chan[c].chid)
}

fn ptimer(g: &Ga10xGpu) -> u64 {
    let r = g.mem.regs;
    loop {
        let hi = r.rd(0x9410);
        let lo = r.rd(0x9400);
        if r.rd(0x9410) == hi {
            return u64::from(hi) << 32 | u64::from(lo);
        }
    }
}

pub(crate) const fn nv2080_to_rm_engine_type(nv2080: u32) -> Option<usize> {
    fw::nv2080_to_rm_engine_type(nv2080)
}

/// `NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN`: `NV_CTRL_VF_DOORBELL` RUNLIST_ID (22:16) | VECTOR (11:0) = ChID
/// (`kfifoGenerateWorkSubmitTokenHal_GA100`). As `kchannelNotifyWorkSubmitToken`, the token also goes into the
/// channel's error notifier, `NvNotification` slot `NV_CHANNELGPFIFO_NOTIFICATION_TYPE_WORK_SUBMIT_TOKEN` (1):
/// timeStamp (PTIMER ns), info32 = token, info16 = 0, status = IN_PROGRESS | 0x7fff, the status written last. libcuda
/// reads the token there and rings the doorbell only once it has it.
#[inline(never)]
pub(crate) fn work_submit_token(g: &mut Ga10xGpu, client: u32, object: u32) -> Option<u32> {
    let c = g.objs.chan(client, object)?;
    let ch = g.objs.chan[c];
    let engine_nv2080 = if ch.tsg != 0 {
        let t = g.objs.tsg(client, ch.tsg)?;
        if g.objs.tsg[t].engine != 0 {
            g.objs.tsg[t].engine
        } else {
            1
        }
    } else if ch.engine != 0 {
        ch.engine
    } else {
        1
    };
    let engine = nv2080_to_rm_engine_type(engine_nv2080)?;
    if engine >= g.runlist.len() || !g.runlist_valid[engine] {
        return None;
    }
    let token = u32::from(g.runlist[engine]) << 16 | (ch.chid & 0xfff);
    let notif_off = u64::from(ch.notif_index.max(1)) * 16;
    if ch.err != 0 && notif_off + 16 <= ch.err_size {
        // NvNotification slot `notif_index`: timeStamp, info32, then info16 + status (written last)
        let ns = ptimer(g);
        let mut rec = [0u8; 12];
        let _ = fw::wr64(&mut rec, 0, ns);
        let _ = fw::wr32(&mut rec, 8, token);
        let tail = 0xffff_0000u32.to_le_bytes();
        unsafe {
            nv_rs_rmapi_os_kernel_write(ch.err, notif_off, rec.as_ptr(), rec.len());
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            nv_rs_rmapi_os_kernel_write(ch.err, notif_off + 12, tail.as_ptr(), tail.len());
        }
    } else if ch.err_vram && ch.err_pa != 0 && notif_off + 16 <= ch.err_size {
        let ns = ptimer(g);
        g.mem.wr64(ch.err_pa + notif_off, ns);
        g.mem.wr32(ch.err_pa + notif_off + 8, token);
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        g.mem.wr32(ch.err_pa + notif_off + 12, 0xffff_0000);
    }
    Some(token)
}

/// UVM stops a channel before it unmaps the channel's context buffers (`uvm_va_space_destroy` ->
/// `remove_gpu_va_space`). NVIDIA's UVM (`nvGpuOpsStopChannel`) sends `NVA06F_CTRL_CMD_STOP_CHANNEL` (0xa06f0112,
/// bImmediate = 1) on the channel, then for a GR channel `NV2080_CTRL_CMD_GPU_EVICT_CTX` (0x2080012c: engineType GR0,
/// hClient, ChID 0, hChanClient, hObject; 20 bytes) on its session's subdevice, so the engine saves the context while
/// the buffers are still mapped. Here on the channel's own client and subdevice. Returns the first RM error.
#[inline(never)]
pub(crate) fn stop_channel(
    g: &mut Ga10xGpu,
    client: u32,
    subdevice: u32,
    handle: u32,
) -> Result<u32, i32> {
    let c = g.objs.chan(client, handle).ok_or(EINVAL)?;
    let ch = g.objs.chan[c];
    let engine = if ch.tsg != 0 {
        g.objs.tsg(client, ch.tsg).map_or(1, |t| {
            if g.objs.tsg[t].engine != 0 {
                g.objs.tsg[t].engine
            } else {
                1
            }
        })
    } else if ch.engine != 0 {
        ch.engine
    } else {
        1
    };
    let mut p = [1u8];
    let st = g.rm_control(client, handle, 0xa06f_0112, &mut p)?;
    let mut st2 = 0u32;
    if engine == 1 && subdevice != 0 {
        let mut e = [0u8; 20];
        for (o, v) in [(0usize, 1u32), (4, client), (12, client), (16, handle)] {
            fw::wr32(&mut e, o, v).map_err(|_| EINVAL)?;
        }
        st2 = g.rm_control(client, subdevice, 0x2080_012c, &mut e)?;
    }
    if st != 0 || st2 != 0 {
        ga10x_gsp::error(
            g.pci,
            b"stop channel: STOP_CHANNEL, EVICT_CTX status (handle)\0",
            u64::from(st),
            u64::from(st2),
            u64::from(handle),
            0,
        );
    }
    Ok(if st != 0 { st } else { st2 })
}

/// UVM_REGISTER_CHANNEL: runlist, group index, and the context buffers UVM maps into the VA space, by PROMOTE_CTX
/// id (as NVIDIA's UVM bound them on this card: MAIN 0, PM 1, PATCH 2 of the group; BUNDLE_CB 3, PAGEPOOL 4,
/// ATTRIBUTE_CB 5, RTV_CB 6, FECS_EVENT 9 (system memory: bit 63 of the address), PRIV_ACCESS_MAP 10,
/// UNRESTRICTED_PRIV_ACCESS_MAP 11 of the GPU).
#[inline(never)]
pub(crate) fn channel_info(
    g: &mut Ga10xGpu,
    client: u32,
    handle: u32,
    ids: &mut [u32; 12],
    pa: &mut [u64; 12],
    size: &mut [u64; 12],
) -> Option<(u32, u32, usize)> {
    let c = g.objs.chan(client, handle)?;
    let t = g.objs.tsg(client, g.objs.chan[c].tsg)?;
    let tsg = g.objs.tsg[t];
    let engine = nv2080_to_rm_engine_type(if tsg.engine != 0 { tsg.engine } else { 1 }).unwrap_or(1);
    let runlist = if engine < g.runlist.len() {
        u32::from(g.runlist[engine])
    } else {
        0
    };
    let mut k = 0usize;
    if tsg.ctx_promoted {
        for (id, sz) in [
            (0u32, fw::align_up(tsg.ctx_size[0], 0x1000)),
            (1, fw::align_up(tsg.ctx_size[1], 0x1000)),
            (2, fw::align_up(tsg.ctx_size[2], 0x1000)),
        ] {
            ids[k] = id;
            pa[k] = tsg.ctx[id as usize];
            size[k] = sz;
            k += 1;
        }
        for id in [3usize, 4, 5, 6, 9, 10, 11] {
            if g.gr_global_pa[id] == 0 {
                continue;
            }
            ids[k] = id as u32;
            pa[k] = g.gr_global_pa[id] | if id == 9 { 1 << 63 } else { 0 };
            size[k] = g.gr_global_size[id];
            k += 1;
        }
    }
    Some((runlist, t as u32, k))
}

/// The binding: PROMOTE_CTX with each buffer's GPU VA (bInitialize 0, bNonmapped 0) on the client's subdevice, as
/// NVIDIA's UVM `BindChannelResources` did (hChanClient = the channel's client, hObject = the channel).
#[inline(never)]
pub(crate) fn bind_channel(
    g: &mut Ga10xGpu,
    client: u32,
    subdevice: u32,
    handle: u32,
    ids: &[u32],
    vas: &[u64],
) -> Result<u32, i32> {
    let n = ids.len().min(vas.len());
    if n > 16 {
        return Err(EINVAL);
    }
    let mut pb = crate::ga10x_mem::params(0x230)?;
    let p = &mut pb.get()[..0x230];
    let e = |_| EINVAL;
    fw::wr32(p, 0x00, 1).map_err(e)?;
    fw::wr32(p, 0x0c, client).map_err(e)?;
    fw::wr32(p, 0x10, handle).map_err(e)?;
    fw::wr32(p, 0x28, n as u32).map_err(e)?;
    for i in 0..n {
        fw::wr64(p, 0x30 + 0x20 * i + 0x08, vas[i]).map_err(e)?;
        fw::wr16(p, 0x30 + 0x20 * i + 0x1c, ids[i] as u16).map_err(e)?;
    }
    g.rm_control(client, subdevice, 0x2080_012b, p)
}

/// Controls whose answer NVIDIA's kernel side shapes from GSP-RM's: `NV2080_CTRL_CMD_GPU_GET_ENGINES_V2`
/// (0x20800170: only the engines it exposes) and `NV2080_CTRL_CMD_CE_GET_ALL_CAPS` (0x20802a0a: the exposed CEs
/// present, the first two non-GR CEs given SYSMEM_READ and SYSMEM_WRITE).
#[inline(never)]
pub(crate) fn kernel_view(g: &mut Ga10xGpu, cmd: u32, p: &mut [u8]) {
    if g.mem.info.engine_caps[0] == 0 {
        return;
    }
    if cmd == 0x2080_0170 && p.len() >= 4 {
        let n = (fw::rd32(p, 0).unwrap_or(0) as usize).min((p.len() - 4) / 4);
        let mut k = 0usize;
        for i in 0..n {
            let t = fw::rd32(p, 4 + 4 * i).unwrap_or(0);
            if g.mem.engine_exposed(t) {
                let _ = fw::wr32(p, 4 + 4 * k, t);
                k += 1;
            }
        }
        for i in k..n {
            let _ = fw::wr32(p, 4 + 4 * i, 0);
        }
        let _ = fw::wr32(p, 0, k as u32);
    } else if cmd == 0x2080_2a0a && p.len() >= 0x88 {
        let (mut present, mut rd, mut wr) = (0u64, None, None);
        for i in 0..64usize {
            if i >= 10 || !g.mem.engine_exposed(9 + i as u32) {
                p[2 * i] = 0;
                p[2 * i + 1] = 0;
                continue;
            }
            if p[2 * i] == 0 && p[2 * i + 1] == 0 {
                continue;
            }
            present |= 1 << i;
            if p[2 * i] & 0x01 == 0 {
                if rd.is_none() {
                    rd = Some(i);
                } else if wr.is_none() {
                    wr = Some(i);
                }
            }
        }
        if let Some(i) = rd {
            p[2 * i] |= 0x04; // SYSMEM_READ
        }
        if let Some(i) = wr {
            p[2 * i] |= 0x08; // SYSMEM_WRITE
        }
        let _ = fw::wr64(p, 0x80, present);
    }
}

/// `NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY` (0x00801813 on the device: physAddress, numEntries, flags (APERTURE 1:0
/// 0 = video memory, 1 = coherent system; ALL_CHANNELS 3), hVASpace, chId, subDeviceId (instance + 1), pasid; 0x20
/// bytes; as NVIDIA's UVM: 4 entries, flags 8, subDeviceId 1, pasid 0xffffffff).
#[inline(never)]
pub(crate) fn set_page_directory(
    g: &mut Ga10xGpu,
    client: u32,
    device: u32,
    vas: u32,
    root: u64,
    sysmem: bool,
) -> Result<u32, i32> {
    let mut p = [0u8; 0x20];
    let e = |_| EINVAL;
    fw::wr64(&mut p, 0, root).map_err(e)?;
    fw::wr32(&mut p, 0x08, 4).map_err(e)?;
    fw::wr32(&mut p, 0x0c, (1 << 3) | u32::from(sysmem)).map_err(e)?;
    fw::wr32(&mut p, 0x10, vas).map_err(e)?;
    fw::wr32(&mut p, 0x18, 1).map_err(e)?;
    fw::wr32(&mut p, 0x1c, u32::MAX).map_err(e)?;
    g.rm_control(client, device, 0x0080_1813, &mut p)
}

/// `NV0080_CTRL_CMD_DMA_UNSET_PAGE_DIRECTORY` (0x00801814: hVASpace, subDeviceId).
#[inline(never)]
pub(crate) fn unset_page_directory(
    g: &mut Ga10xGpu,
    client: u32,
    device: u32,
    vas: u32,
) -> Result<u32, i32> {
    let mut p = [0u8; 8];
    fw::wr32(&mut p, 0, vas).map_err(|_| EINVAL)?;
    fw::wr32(&mut p, 4, 1).map_err(|_| EINVAL)?;
    g.rm_control(client, device, 0x0080_1814, &mut p)
}

/// `NV2080_CTRL_CMD_TIMER_GET_GPU_CPU_TIME_CORRELATION_INFO` for the CPU clocks, as NVIDIA's kernel side
/// (`subdevice_ctrl_timer_kernel.c`): GSP-RM cannot read them. Params (264 B): cpuClkId u8, sampleCount u8,
/// samples[16] { u64 cpuTime, u64 gpuTime } at +8. `None`: the GSP's own clock, GSP-RM answers.
#[inline(never)]
pub(crate) fn time_correlation(g: &mut Ga10xGpu, p: &mut [u8]) -> Option<u32> {
    if p.len() < 264 {
        return Some(ST_INVALID_ARGUMENT);
    }
    let (id, n) = (p[0], usize::from(p[1]));
    if id >> 4 == 1 {
        return None;
    }
    if id >> 4 != 0 || n > 16 {
        return Some(ST_INVALID_ARGUMENT);
    }
    let clock = match id & 0xf {
        1 => 1, // OSTIME: microseconds since the epoch
        2 => 2, // TSC
        3 => 3, // PLATFORM_API: CLOCK_MONOTONIC_RAW, ns
        _ => return Some(ST_NOT_SUPPORTED),
    };
    for i in 0..n {
        let o = 8 + 16 * i;
        if clock == 3 {
            // the GPU time between two CPU reads, the pair with the shortest gap of three
            let r = g.mem.regs;
            let (mut best, mut cpu, mut gpu) = (u64::MAX, 0u64, 0u64);
            for _ in 0..3 {
                let hi = r.rd(0x9410);
                let a = unsafe { nv_rs_os_cpu_clock(3) };
                let lo = r.rd(0x9400);
                let b = unsafe { nv_rs_os_cpu_clock(3) };
                if r.rd(0x9410) != hi || b < a {
                    continue;
                }
                if b - a < best {
                    best = b - a;
                    cpu = a + (b - a) / 2;
                    gpu = u64::from(hi) << 32 | u64::from(lo);
                }
            }
            if best == u64::MAX {
                cpu = unsafe { nv_rs_os_cpu_clock(3) };
                gpu = ptimer(g);
            }
            let _ = fw::wr64(p, o, cpu);
            let _ = fw::wr64(p, o + 8, gpu);
        } else {
            let _ = fw::wr64(p, o, unsafe { nv_rs_os_cpu_clock(clock) });
            let _ = fw::wr64(p, o + 8, ptimer(g));
        }
    }
    Some(0)
}

// ---- object lifetime ----

/// An object of the GPU went away in GSP-RM: its kernel-side state and memory go.
#[inline(never)]
pub(crate) fn obj_free(g: &mut Ga10xGpu, client: u32, object: u32) {
    if let Some(c) = g.objs.chan(client, object) {
        chan_release(g, c);
    }
    if let Some(i) = g
        .objs
        .share
        .iter()
        .position(|s| s.handle == object && s.client == client)
    {
        share_release(g, i);
    }
    if let Some(t) = g.objs.tsg(client, object) {
        tsg_release(g, t);
    }
    if let Some(i) = g
        .objs
        .vas
        .iter()
        .position(|v| v.handle == object && v.client == client)
    {
        vas_release(g, i);
    }
}

/// A client went away in GSP-RM (with everything below it).
#[inline(never)]
pub(crate) fn client_free(g: &mut Ga10xGpu, client: u32) {
    for i in 0..MAX_CHAN {
        if g.objs.chan[i].handle != 0 && g.objs.chan[i].client == client {
            chan_release(g, i);
        }
    }
    for i in 0..MAX_SHARE {
        if g.objs.share[i].handle != 0 && g.objs.share[i].client == client {
            share_release(g, i);
        }
    }
    for i in 0..MAX_TSG {
        if g.objs.tsg[i].handle != 0 && g.objs.tsg[i].client == client {
            tsg_release(g, i);
        }
    }
    for i in 0..MAX_VAS {
        if g.objs.vas[i].handle != 0 && g.objs.vas[i].client == client {
            vas_release(g, i);
        }
    }
}

/// The GPU's GSP-RM session ends: all kernel-side object state goes.
#[inline(never)]
pub(crate) fn release_all(g: &mut Ga10xGpu) {
    for i in 0..MAX_CHAN {
        if g.objs.chan[i].handle != 0 {
            chan_release(g, i);
        }
    }
    for i in 0..MAX_TSG {
        if g.objs.tsg[i].handle != 0 {
            tsg_release(g, i);
        }
    }
    for i in 0..MAX_SHARE {
        if g.objs.share[i].handle != 0 {
            g.objs.share[i].handle = 0;
        }
    }
    for i in 0..MAX_VAS {
        if g.objs.vas[i].handle != 0 {
            vas_release(g, i);
        }
    }
    let fecs = g.gr_global_pa[9];
    g.sys.free(fecs, g.gr_global_size[9]);
    g.gr_global_pa[9] = 0;
}
