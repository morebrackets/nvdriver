//! Memory objects of the RM API: `NV01_MEMORY_LOCAL_USER` (0x40, video memory),
//! `NV01_MEMORY_SYSTEM` (0x3e), `NV50_MEMORY_VIRTUAL` (0x50a0) and
//! `NV01_MEMORY_SYSTEM_OS_DESCRIPTOR` (0x71), with the CPU-mapping escapes.
//!
//! CPU-side state only. Every rule was observed by executing the original (580.178.04) on a
//! GV100 object that carries the original's own framebuffer heap and physical memory
//! allocator (`tools/check_rmapi_memory_binary.py`, record
//! `target/rmapi/original-rmapi-memory.txt`, replayed without a mask by
//! `rmapi::memory_tests`); the structure follows the matching public source
//! (`video_mem.c`, `system_mem.c`, `virtual_mem.c`, `standard_mem.c`, `mem_mgr_gm107.c`,
//! `phys_mem_allocator`, `eheap_old.c`, `osapi.c`), distilled in
//! `analysis/closed-driver-580/rmapi-memory-constructor-spec.md`.
//!
//! | original | here |
//! |---|---|
//! | `stdmemValidateParams` | [`validate`] |
//! | `memmgrDeterminePageSize` (`_nv043861rm`) for a client request | [`page_size`] |
//! | `memmgrAllocDetermineAlignment_GM107` (`_nv043790rm`) | [`alignment`] |
//! | `vidmemConstruct` `_nv060578rm` -> `pmaAllocatePages` `_nv051433rm` | [`video`], [`first_fit`] |
//! | `sysmemConstruct` `_nv058782rm` | [`system`] |
//! | `virtmemConstruct` `_nv060585rm` -> `gvaspaceAlloc` -> `eheapAlloc` | [`virtual_memory`], [`heap_fit`] |
//! | `RmAllocOsDescriptor` (escape 0x27, class 0x71) | [`os_descriptor`] |
//! | `memMap`, `rm_create_mmap_context` `_nv054155rm` | [`map_rules`], [`Mapping`] |
//!
//! Where the original reaches the operating system or the GPU, this module stops at
//! [`OsMemory`]. What is not established is answered NOT_SUPPORTED and listed in the
//! implementation notes (section 10): explicitly non-contiguous video memory and the
//! non-contiguous fallback, CPU mappings of video memory (BAR1), requests with compression
//! or depth attributes.
use crate::rmapi::slab::{DefaultAlloc, DynVec, RmAlloc, Slab};
use crate::rmapi::status;
use nv_rs_abi::NvStatus;

pub const CLASS_VIDEO: u32 = 0x40;
pub const CLASS_SYSTEM: u32 = 0x3e;
pub const CLASS_VIRTUAL: u32 = 0x50a0;
pub const CLASS_OS_DESCRIPTOR: u32 = 0x71;
/// 0xc361 `VOLTA_USERMODE_A`: BAR0+0x810000 (64 KiB write-only doorbell region; `_nv059710rm`).
pub const CLASS_USERMODE: u32 = 0xc361;
/// 0x90e6 `GF100_SUBDEVICE_MASTER`: BAR0+0 (4 KiB read-only PMC page; `_nv029257rm`).
pub const CLASS_SUBDEVICE_MASTER: u32 = 0x90e6;
/// `NV_MEMORY_ALLOCATION_PARAMS`.
pub const PARAMS: usize = 128;
/// `NV_OS_DESC_MEMORY_ALLOCATION_PARAMS`.
pub const OS_DESCRIPTOR_PARAMS: usize = 40;
/// 0xd01 `NV0000_CTRL_CMD_CLIENT_GET_ADDR_SPACE_TYPE` (12 bytes: handle, flags, type).
pub const CMD_ADDR_SPACE_TYPE: u32 = 0xd01;
/// 0x90e60101 `NV90E6_CTRL_CMD_MASTER_GET_ERROR_INTR_OFFSET_MASK` (16 bytes; `_nv029304rm`).
pub const CMD_MASTER_ERROR_INTR: u32 = 0x90e6_0101;
pub const CMD_P2P_REGISTER_VIDMEM: u32 = 0x503c_0104;
pub const CMD_P2P_UNREGISTER_VIDMEM: u32 = 0x503c_0105;
/// 0x410110 `NV0041_CTRL_CMD_GET_SURFACE_INFO` (16 bytes + nested list; `_nv043653rm`).
pub const CMD_MEM_SURFACE_INFO: u32 = 0x0041_0110;
/// 0x410118 `NV0041_CTRL_CMD_GET_MEM_PAGE_SIZE` (8 bytes; `_nv043651rm`).
pub const CMD_MEM_PAGE_SIZE: u32 = 0x0041_0118;
pub const ADDR_SPACE_SYSMEM: u32 = 1;
pub const ADDR_SPACE_FBMEM: u32 = 2;
pub const ADDR_SPACE_REGMEM: u32 = 3;

pub const FLAG_GROWS_DOWN: u32 = 0x4;
pub const FLAG_HOST_PAGE: u32 = 0x8;
pub const FLAG_FIXED: u32 = 0x10;
pub const FLAG_ALIGNMENT_HINT: u32 = 0x80;
pub const FLAG_ALIGNMENT_FORCE: u32 = 0x100;
pub const FLAG_LAZY: u32 = 0x400;
pub const FLAG_REVERSE: u32 = 0x800;
pub const FLAG_MAP_NOT_REQUIRED: u32 = 0x8000;
pub const FLAG_USE_BEGIN_END: u32 = 0x2_0000;
pub const FLAG_TURBO_CIPHER: u32 = 0x4_0000;
pub const FLAG_VIRTUAL: u32 = 0x8_0000;
pub const FLAG_EXTERNALLY_MANAGED: u32 = 0x40_0000;
pub const FLAG_PROTECTED: u32 = 0x100_0000;
pub const FLAG_MAXIMIZE: u32 = 0x200_0000;
pub const FLAG_SPARSE: u32 = 0x400_0000;
pub const FLAG_KERNEL_PRIVILEGED: u32 = 0x800_0000;
pub const FLAG_PREFER_SYSMEM_PTES: u32 = 0x2000_0000;
pub const FLAG_WPR1: u32 = 0x4000_0000;
pub const FLAG_WPR2: u32 = 0x8000_0000;
/// Flags only a virtual allocation may carry (`NVOS32_ALLOC_FLAGS_VIRTUAL_ONLY` without the
/// two bits the prologue has already dealt with).
const VIRTUAL_ONLY: u32 =
    FLAG_LAZY | FLAG_EXTERNALLY_MANAGED | FLAG_SPARSE | FLAG_PREFER_SYSMEM_PTES;

const PAGE_4K: u64 = 0x1000;
const PAGE_64K: u64 = 0x1_0000;
const PAGE_2M: u64 = 0x20_0000;
const GIB4: u64 = 1 << 32;
/// Frame size of the physical memory allocator.
pub const FRAME: u64 = PAGE_64K;

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn quad(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put_quad(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// The fields of `NV_MEMORY_ALLOCATION_PARAMS` the constructors read or write. The other
/// fields (width, height, pitch, ctagOffset, tag, numaNode) stay as sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub owner: u32,
    pub kind: u32,
    pub flags: u32,
    pub attr: u32,
    pub attr2: u32,
    pub format: u32,
    pub compression: u32,
    pub zcull: u32,
    pub range_lo: u64,
    pub range_hi: u64,
    pub size: u64,
    pub alignment: u64,
    pub offset: u64,
    pub limit: u64,
    pub address: u64,
    pub space: u32,
    pub internal: u32,
}

impl Params {
    pub fn read(block: &[u8]) -> Self {
        Self {
            owner: word(block, 0),
            kind: word(block, 4),
            flags: word(block, 8),
            attr: word(block, 24),
            attr2: word(block, 28),
            format: word(block, 32),
            compression: word(block, 36),
            zcull: word(block, 40),
            range_lo: quad(block, 48),
            range_hi: quad(block, 56),
            size: quad(block, 64),
            alignment: quad(block, 72),
            offset: quad(block, 80),
            limit: quad(block, 88),
            address: quad(block, 96),
            space: word(block, 108),
            internal: word(block, 112),
        }
    }
    pub fn write(&self, block: &mut [u8]) {
        put(block, 8, self.flags);
        put(block, 24, self.attr);
        put(block, 28, self.attr2);
        put(block, 32, self.format);
        put(block, 36, self.compression);
        put(block, 40, self.zcull);
        put_quad(block, 48, self.range_lo);
        put_quad(block, 56, self.range_hi);
        put_quad(block, 64, self.size);
        put_quad(block, 72, self.alignment);
        put_quad(block, 80, self.offset);
        put_quad(block, 88, self.limit);
        put_quad(block, 96, self.address);
    }
    fn page_attr(&self) -> u32 {
        self.attr >> 23 & 3
    }
    fn location(&self) -> u32 {
        self.attr >> 25 & 3
    }
    fn physicality(&self) -> u32 {
        self.attr >> 27 & 3
    }
    pub fn coherency(&self) -> u32 {
        self.attr >> 29
    }
    fn set_physicality(&mut self, value: u32) {
        self.attr = self.attr & !(3 << 27) | value << 27;
    }
    fn set_location(&mut self, value: u32) {
        self.attr = self.attr & !(3 << 25) | value << 25;
    }
}

/// `stdmemValidateParams` for a caller below kernel privilege. The edits it makes before a
/// failing check stay in the block the caller gets back.
pub fn validate(params: &mut Params) -> Result<(), NvStatus> {
    if params.internal != 0 || params.size == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    params.flags = (params.flags | FLAG_MAP_NOT_REQUIRED) & !FLAG_MAXIMIZE;
    params.address = 0;
    if params.owner == 0
        || params.owner == u32::MAX
        || (0xdeaf_0000..=0xdeaf_0003).contains(&params.owner)
    {
        return Err(status::INVALID_OWNER);
    }
    // Page offlining off (attr2 bit 19) is for kernel callers.
    if params.attr2 & 0x8_0000 != 0 {
        return Err(status::INSUFFICIENT_PERMISSIONS);
    }
    // VIDEO, CURSOR and PRIMARY surfaces are isochronous.
    if matches!(params.kind, 3 | 5 | 8) {
        params.attr2 |= 0x4_0000;
    }
    if params.flags & FLAG_USE_BEGIN_END == 0 && (params.range_lo != 0 || params.range_hi != 0) {
        return Err(status::INVALID_ARGUMENT);
    }
    if params.flags & FLAG_TURBO_CIPHER != 0 && params.location() == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    // Sub-heap allocations (attr2 bit 27).
    if params.attr2 & 0x800_0000 != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if params.flags & FLAG_SPARSE != 0 && params.flags & FLAG_VIRTUAL != 0 {
        params.flags &= !FLAG_LAZY;
    }
    Ok(())
}

/// Where the memory of a request lives, as `memmgrAllocResources` classifies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Framebuffer,
    System,
    Virtual,
}

/// `memmgrDeterminePageSize` for an RM API client on a GV100 (2 MiB pages supported, big
/// page 64 KiB), with its write-back into the attributes. 0 means no usable page size.
pub fn page_size(space: Space, size: u64, format: u32, attr: &mut u32, attr2: &mut u32) -> u64 {
    let _ = format;
    let page = match *attr >> 23 & 3 {
        1 => PAGE_4K,
        2 => PAGE_64K,
        3 => match *attr2 >> 20 & 3 {
            0 | 1 => PAGE_2M,
            _ => return 0,
        },
        _ => match space {
            Space::System => PAGE_4K,
            _ if size >= PAGE_2M => PAGE_2M,
            _ => PAGE_64K,
        },
    };
    let field = match page {
        PAGE_4K => 1,
        PAGE_64K => 2,
        _ => 3,
    };
    *attr = *attr & !(3 << 23) | field << 23;
    if page == PAGE_2M {
        *attr2 = *attr2 & !(3 << 20) | 1 << 20;
    }
    page
}

/// `memmgrAllocDetermineAlignment_GM107`: rounds `size` up to the page of the attributes
/// and returns the alignment of the request (`requested` is 0x1000 unless the request has
/// one of the two alignment flags). Compression is not modelled (COMPR is NONE here).
pub fn alignment(size: &mut u64, requested: u64, flags: u32, attr: u32) -> Result<u64, NvStatus> {
    let page = match attr >> 23 & 3 {
        1 => PAGE_4K,
        2 => PAGE_64K,
        3 => PAGE_2M,
        _ => return Err(status::INVALID_ARGUMENT),
    };
    // A request with compression (COMPR, attr 13:12) is aligned to the compression page
    // (64 KiB) at least.
    let page = if attr >> 12 & 3 != 0 {
        page.max(PAGE_64K)
    } else {
        page
    };
    let rounded = |size: u64| size.wrapping_add(page - 1) & !(page - 1);
    let usable = requested != 0
        && ((requested > page - 1 && requested.is_multiple_of(page))
            || (requested <= page && page % requested == 0));
    if usable {
        *size = rounded(*size);
        return Ok(requested.max(page));
    }
    if requested != 0 && flags & FLAG_ALIGNMENT_FORCE != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    *size = rounded(*size);
    Ok(page)
}

fn requested_alignment(params: &Params) -> u64 {
    if params.flags & (FLAG_ALIGNMENT_HINT | FLAG_ALIGNMENT_FORCE) != 0 {
        params.alignment
    } else {
        PAGE_4K
    }
}

/// The attribute work of `memmgrAllocResources` and `memmgrAllocHal_GM107` for a request
/// without compression: type range, LOCATION and page-size write-back, alignment, the
/// GPU-cacheable default and the ZBC preference. Returns (page size, alignment).
fn resources(params: &mut Params, space: Space) -> Result<(u64, u64), NvStatus> {
    // A depth surface (type 1) needs a depth format, which a plain request has not.
    if params.kind > 17 || params.kind == 1 {
        return Err(status::INVALID_ARGUMENT);
    }
    match space {
        Space::Virtual => params.set_location(3),
        // PCI and ANY become PCI, or VIDMEM for what is allocated as framebuffer memory;
        // the third value (2) stays as sent.
        Space::System if matches!(params.location(), 1 | 3) => params.set_location(1),
        Space::Framebuffer if matches!(params.location(), 1 | 3) => params.set_location(0),
        _ => {}
    }
    let page = page_size(
        space,
        params.size,
        params.format,
        &mut params.attr,
        &mut params.attr2,
    );
    if page == 0 {
        return Err(status::INVALID_STATE);
    }
    let mut size = params.size;
    let align = alignment(
        &mut size,
        requested_alignment(params),
        params.flags,
        params.attr,
    )?;
    // A size that wraps when it is rounded up to the page.
    if size == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    params.size = size;
    // memmgrAllocHal_GM107. ZCULL (attr 11:10) REQUIRED and SHARED are refused.
    if params.attr >> 10 & 1 != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if params.attr2 >> 2 & 3 == 0 {
        let cacheable = if space == Space::System { 2 } else { 1 };
        params.attr2 |= cacheable << 2;
    }
    // No compression is set up for a plain request: COMPR (attr 13:12) comes back NONE.
    // System memory cannot be compressed at all: REQUIRED (1) is refused.
    if space == Space::System && params.attr >> 12 & 3 == 1 {
        return Err(status::NOT_SUPPORTED);
    }
    params.attr &= !(3 << 12);
    // ZBC: no preference for zero-bandwidth clears, unless the request keeps the surface
    // out of the ZBC reference count (attr2 bit 17).
    if params.attr2 & 0x2_0000 == 0 {
        params.attr2 = params.attr2 & !3 | 1;
    }
    // The page-table kind the original chooses: 0, or 0xfe with a format override
    // (attr bit 17).
    params.format = if params.attr & 0x2_0000 != 0 { 0xfe } else { 0 };
    params.zcull = 0;
    let align = if params.flags & FLAG_HOST_PAGE != 0 && space == Space::Framebuffer {
        align.max(PAGE_4K)
    } else {
        align
    };
    params.alignment = align;
    Ok((page, align))
}

/// One allocated range of an address heap, inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub base: u64,
    pub last: u64,
}

/// In-place O(N log N) heapsort of `Extent`s by `base` (zero recursion, zero extra stack,
/// zero `memcpy`/`memmove`).
fn sort_extents_by_base(extents: &mut [Extent]) {
    let n = extents.len();
    if n < 2 {
        return;
    }
    let sift_down = |a: &mut [Extent], mut root: usize, end: usize| loop {
        let left = root * 2 + 1;
        if left >= end {
            break;
        }
        let mut largest = root;
        if a[left].base > a[largest].base {
            largest = left;
        }
        let right = left + 1;
        if right < end && a[right].base > a[largest].base {
            largest = right;
        }
        if largest == root {
            break;
        }
        a.swap(root, largest);
        root = largest;
    };
    let mut start = n / 2;
    while start > 0 {
        start -= 1;
        sift_down(extents, start, n);
    }
    let mut end = n;
    while end > 1 {
        end -= 1;
        extents.swap(0, end);
        sift_down(extents, 0, end);
    }
}

/// In-place O(N) merge of adjacent/overlapping sorted `Extent`s. Returns the merged prefix length.
fn merge_sorted_extents(extents: &mut [Extent]) -> usize {
    if extents.is_empty() {
        return 0;
    }
    let mut write = 0usize;
    for read in 1..extents.len() {
        let next = extents[read];
        if next.base <= extents[write].last.saturating_add(1) {
            if next.last > extents[write].last {
                extents[write].last = next.last;
            }
        } else {
            write += 1;
            extents[write] = next;
        }
    }
    write + 1
}

/// One physical segment of a non-contiguous video allocation (`scatter_id != 0`), linked
/// in logical allocation order inside [`Table::scatter_segments`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScatterSegment {
    pub logical_offset: u64,
    pub extent: Extent,
    /// 1-based slot index of the next segment in logical order, or `0` for the last segment.
    pub next: u32,
}

fn free_scatter_chain<A: RmAlloc>(scatters: &mut Slab<ScatterSegment, 0, A>, mut scatter_id: u32) {
    let mut guard = scatters.len();
    while scatter_id != 0 && guard > 0 {
        guard -= 1;
        let idx = (scatter_id - 1) as usize;
        scatter_id = scatters
            .as_mut_slice()
            .get_mut(idx)
            .and_then(Option::take)
            .map_or(0, |seg| seg.next);
    }
}

/// In-place O(N log N) heapsort of `u32` IDs (zero recursion, zero extra stack,
/// zero `memcpy`/`memmove`).
fn sort_u32(ids: &mut [u32]) {
    let n = ids.len();
    if n < 2 {
        return;
    }
    let sift_down = |a: &mut [u32], mut root: usize, end: usize| loop {
        let left = root * 2 + 1;
        if left >= end {
            break;
        }
        let mut largest = root;
        if a[left] > a[largest] {
            largest = left;
        }
        let right = left + 1;
        if right < end && a[right] > a[largest] {
            largest = right;
        }
        if largest == root {
            break;
        }
        a.swap(root, largest);
        root = largest;
    };
    let mut start = n / 2;
    while start > 0 {
        start -= 1;
        sift_down(ids, start, n);
    }
    let mut end = n;
    while end > 1 {
        end -= 1;
        ids.swap(0, end);
        sift_down(ids, 0, end);
    }
}

fn collect_backing_extent_or_scatter<A: RmAlloc>(
    backing: Backing,
    extents: &mut DynVec<Extent, A>,
    scatter_ids: &mut DynVec<u32, A>,
) -> Result<(), NvStatus> {
    if let Backing::Video {
        offset,
        bytes,
        scatter_id,
        ..
    } = backing
    {
        if bytes == 0 {
            return Ok(());
        }
        if scatter_id == 0 {
            let ext = Extent {
                base: offset,
                last: offset.saturating_add(bytes - 1),
            };
            if !extents.try_push(ext) {
                return Err(status::INSUFFICIENT_RESOURCES);
            }
        } else if !scatter_ids.try_push(scatter_id) {
            return Err(status::INSUFFICIENT_RESOURCES);
        }
    }
    Ok(())
}

fn push_scatter_chain_extents<A: RmAlloc>(
    scatters: &Slab<ScatterSegment, 0, A>,
    scatter_id: u32,
    out: &mut DynVec<Extent, A>,
) -> Result<(), NvStatus> {
    let mut id = scatter_id;
    let mut guard = scatters.len();
    while id != 0 && guard > 0 {
        guard -= 1;
        let Some(seg) = scatters
            .as_slice()
            .get((id - 1) as usize)
            .and_then(|s| s.as_ref())
        else {
            break;
        };
        if !out.try_push(seg.extent) {
            return Err(status::INSUFFICIENT_RESOURCES);
        }
        id = seg.next;
    }
    Ok(())
}

/// Computes whole `frame_page`-aligned bytes available in `[low, high]`, plus the lowest
/// `frame_page`-aligned start address, without overflowing near `u64::MAX`.
fn aligned_free_span(low: u64, high: u64, frame_page: u64) -> Option<(u64, u64)> {
    let start = low.div_ceil(frame_page).checked_mul(frame_page)?;
    if high < start {
        return None;
    }
    let span_minus_one = high - start;
    let whole_pages =
        (span_minus_one / frame_page) + u64::from(span_minus_one % frame_page == frame_page - 1);
    if whole_pages == 0 {
        return None;
    }
    let avail = whole_pages.checked_mul(frame_page)?;
    Some((start, avail))
}

/// O(N) free-block walk over a pre-sorted (by `base`, non-overlapping) slice of `Extent`s.
fn free_blocks_sorted<R>(
    first: u64,
    last: u64,
    sorted: &[Extent],
    descending: bool,
    mut visit: impl FnMut(u64, u64) -> Option<R>,
) -> Option<R> {
    if !descending {
        let mut cursor = first;
        for &extent in sorted {
            if extent.last < cursor || extent.base > last {
                continue;
            }
            if extent.base > cursor {
                if let Some(result) = visit(cursor, extent.base - 1) {
                    return Some(result);
                }
            }
            if extent.last >= last {
                return None;
            }
            cursor = extent.last + 1;
        }
        return if cursor <= last {
            visit(cursor, last)
        } else {
            None
        };
    }
    let mut cursor = last;
    for &extent in sorted.iter().rev() {
        if extent.base > cursor || extent.last < first {
            continue;
        }
        if extent.last < cursor {
            if let Some(result) = visit(extent.last + 1, cursor) {
                return Some(result);
            }
        }
        if extent.base <= first {
            return None;
        }
        cursor = extent.base - 1;
    }
    if cursor >= first {
        visit(first, cursor)
    } else {
        None
    }
}

/// The free blocks of `[first, last]` once `used` is taken out, in ascending order, handed
/// to `visit` until it returns `Some`. `used` need not be sorted; it must not overlap.
fn free_blocks<R>(
    first: u64,
    last: u64,
    used: &dyn Fn(usize) -> Option<Extent>,
    descending: bool,
    mut visit: impl FnMut(u64, u64) -> Option<R>,
) -> Option<R> {
    // Ascending: walk from `first`, each time finding the lowest extent at or above the
    // cursor. Descending: the mirror image from `last`.
    if !descending {
        let mut cursor = first;
        loop {
            let mut next: Option<Extent> = None;
            let mut index = 0;
            while let Some(extent) = used(index) {
                index += 1;
                if extent.last >= cursor
                    && extent.base <= last
                    && next.is_none_or(|best| extent.base < best.base)
                {
                    next = Some(extent);
                }
            }
            match next {
                None => {
                    return if cursor <= last {
                        visit(cursor, last)
                    } else {
                        None
                    };
                }
                Some(extent) => {
                    if extent.base > cursor {
                        if let Some(result) = visit(cursor, extent.base - 1) {
                            return Some(result);
                        }
                    }
                    if extent.last >= last {
                        return None;
                    }
                    cursor = extent.last + 1;
                }
            }
        }
    }
    let mut cursor = last;
    loop {
        let mut next: Option<Extent> = None;
        let mut index = 0;
        while let Some(extent) = used(index) {
            index += 1;
            if extent.base <= cursor
                && extent.last >= first
                && next.is_none_or(|best| extent.last > best.last)
            {
                next = Some(extent);
            }
        }
        match next {
            None => {
                return if cursor >= first {
                    visit(first, cursor)
                } else {
                    None
                };
            }
            Some(extent) => {
                if extent.last < cursor {
                    if let Some(result) = visit(extent.last + 1, cursor) {
                        return Some(result);
                    }
                }
                if extent.base <= first {
                    return None;
                }
                cursor = extent.base - 1;
            }
        }
    }
}

/// `pmaRegmapScanContiguous`: the lowest address in `[first, last]`, a multiple of `align`,
/// at which `size` bytes are free.
pub fn first_fit(
    first: u64,
    last: u64,
    size: u64,
    align: u64,
    used: &dyn Fn(usize) -> Option<Extent>,
) -> Option<u64> {
    free_blocks(first, last, used, false, |low, high| {
        let start = low.checked_add(align - 1)? / align * align;
        let end = start.checked_add(size - 1)?;
        (end <= high).then_some(start)
    })
}

/// The scan with `PMA_ALLOCATE_REVERSE_ALLOC` (request flag FORCE_REVERSE_ALLOC): the
/// highest such address.
pub fn last_fit(
    first: u64,
    last: u64,
    size: u64,
    align: u64,
    used: &dyn Fn(usize) -> Option<Extent>,
) -> Option<u64> {
    free_blocks(first, last, used, true, |low, high| {
        let start = (high - low).checked_sub(size - 1)?.checked_add(low)? / align * align;
        (start >= low).then_some(start)
    })
}

/// Bytes of whole `page`-aligned pages that are free in `[first, last]`.
fn free_pages(first: u64, last: u64, page: u64, used: &dyn Fn(usize) -> Option<Extent>) -> u64 {
    let mut total = 0u64;
    free_blocks(first, last, used, false, |low, high| -> Option<()> {
        let start = low.div_ceil(page) * page;
        if high >= start {
            total += (high - start + 1) / page * page;
        }
        None
    });
    total
}

/// `eheapAlloc` as `gvaspaceAlloc` calls it: inside `[range_lo, range_hi]`, the lowest
/// fitting address of the ascending free blocks, or with `down` the highest fitting
/// address of the descending ones.
pub fn heap_fit(
    heap: Extent,
    range: Extent,
    size: u64,
    align: u64,
    down: bool,
    used: &dyn Fn(usize) -> Option<Extent>,
) -> Option<u64> {
    if size == 0 || align == 0 {
        return None;
    }
    free_blocks(heap.base, heap.last, used, down, |low, high| {
        if high < range.base || low > range.last {
            return None;
        }
        let (block_lo, block_hi) = (low.max(range.base), high.min(range.last));
        let start = if down {
            block_hi.wrapping_sub(size).wrapping_add(1) / align * align
        } else {
            block_lo.checked_add(align - 1)? / align * align
        };
        let end = start.checked_add(size - 1)?;
        (start >= low && end <= high && start >= range.base && end <= range.last).then_some(start)
    })
}

/// The region of the framebuffer the physical memory allocator manages: the original's
/// first framebuffer region below the internal heap (`memmgrPmaRegisterRegions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoRegion {
    pub base: u64,
    pub last: u64,
}

/// What a video memory request was granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Video {
    pub offset: u64,
    pub size: u64,
    pub page: u64,
    pub pte_kind: u8,
    /// `0` when physically contiguous at `offset..offset + size`; otherwise 1-based head
    /// slot index into [`Table::scatter_segments`].
    pub scatter_id: u32,
}

/// `vidmemConstruct` for a client on a GV100 with the allocator initialized. `used` lists
/// the ranges the allocator has handed out. On success the block holds the reply.
pub fn video(
    block: &mut [u8],
    region: &VideoRegion,
    used: &dyn Fn(usize) -> Option<Extent>,
) -> Result<Video, NvStatus> {
    let mut params = Params::read(block);
    let result = video_request::<DefaultAlloc>(&mut params, region, None, Some(used), None);
    if result.is_ok() {
        params.write(block);
    }
    result
}

/// Fast O(N) variant of [`video`] when the caller already has a sorted slice of used extents.
pub fn video_sorted(
    block: &mut [u8],
    region: &VideoRegion,
    sorted_used: &[Extent],
) -> Result<Video, NvStatus> {
    let mut params = Params::read(block);
    let result = video_request::<DefaultAlloc>(&mut params, region, Some(sorted_used), None, None);
    if result.is_ok() {
        params.write(block);
    }
    result
}

fn video_request<A: RmAlloc>(
    params: &mut Params,
    region: &VideoRegion,
    sorted_used: Option<&[Extent]>,
    used: Option<&dyn Fn(usize) -> Option<Extent>>,
    mut scatters: Option<&mut Slab<ScatterSegment, 0, A>>,
) -> Result<Video, NvStatus> {
    validate(params)?;
    if params.location() != 0 || params.flags & FLAG_VIRTUAL != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    // Protected memory needs the confidential-computing feature (attr2 26:25).
    if params.attr2 >> 25 & 3 == 1 {
        return Err(status::INVALID_ARGUMENT);
    }
    let fixed = params.flags & FLAG_FIXED != 0;
    // Outside the allocator: the scan-out carve-out, the two protected regions and a fixed
    // address the allocator does not manage. With scrub-on-free enabled the original
    // refuses those.
    let managed = !fixed
        || (params.offset >= region.base
            && params
                .offset
                .checked_add(params.size - 1)
                .is_some_and(|end| end <= region.last));
    if params.attr2 & 0x400 != 0 || params.flags & (FLAG_WPR1 | FLAG_WPR2) != 0 || !managed {
        return Err(status::INVALID_STATE);
    }
    // _vidmemPmaAllocate: DEFAULT(0), CONTIGUOUS(2), ALLOW_NONCONTIGUOUS(3) try contiguous
    // first; NONCONTIGUOUS(1) goes directly to discontiguous allocation.
    let req_physicality = params.physicality();
    let (mut attr, mut attr2) = (params.attr, params.attr2);
    let page = page_size(
        Space::Framebuffer,
        params.size,
        params.format,
        &mut attr,
        &mut attr2,
    );
    if page == 0 {
        return Err(status::INVALID_STATE);
    }
    let frame_page = page.max(FRAME);
    let mut size = params.size;
    let size_align = alignment(&mut size, requested_alignment(params), params.flags, attr)?;
    let (mut first, mut last) = (region.base, region.last);
    let mut bytes = size;
    if fixed {
        let step = size_align.max(frame_page);
        let begin = params.offset / step * step;
        let end = begin
            .checked_add(size)
            .and_then(|end| end.checked_add(step - 1))
            .ok_or(status::NO_MEMORY)?
            / step
            * step
            - 1;
        (first, last, bytes) = (begin, end, end - begin + 1);
    }
    if params.flags & FLAG_USE_BEGIN_END != 0 {
        let begin = params
            .range_lo
            .checked_add(frame_page - 1)
            .ok_or(status::INVALID_ARGUMENT)?
            / frame_page
            * frame_page;
        let end = (params.range_hi / frame_page * frame_page).saturating_sub(1);
        // The allocator wants both ends of a range on page boundaries.
        if begin > end || !(end + 1).is_multiple_of(frame_page) {
            return Err(status::INVALID_ARGUMENT);
        }
        (first, last) = (begin, end);
    }
    // PROTECTED asks for the allocator's protected region, which a GV100 does not have.
    if params.flags & FLAG_PROTECTED != 0 {
        return Err(status::NO_MEMORY);
    }
    let align = size_align.max(frame_page);
    // pmaAllocatePages takes powers of two only.
    if !align.is_power_of_two() {
        return Err(status::INVALID_ARGUMENT);
    }
    let pages = bytes.div_ceil(frame_page);
    // A size that wraps when it is rounded up to the page asks for nothing the allocator
    // can give.
    if pages == 0 || pages > u64::from(u32::MAX) {
        return Err(status::NO_MEMORY);
    }
    let bytes = pages * frame_page;
    let (first, last) = (first.max(region.base), last.min(region.last));
    let reverse = params.flags & FLAG_REVERSE != 0;
    let want_contig = req_physicality != 1;
    let placed = if !want_contig || first > last {
        None
    } else if let Some(sorted) = sorted_used {
        free_blocks_sorted(first, last, sorted, reverse, |low, high| {
            if reverse {
                let start = (high - low).checked_sub(bytes - 1)?.checked_add(low)? / align * align;
                (start >= low).then_some(start)
            } else {
                let start = low.checked_add(align - 1)? / align * align;
                let end = start.checked_add(bytes - 1)?;
                (end <= high).then_some(start)
            }
        })
    } else if let Some(used_fn) = used {
        if reverse {
            last_fit(first, last, bytes, align, used_fn)
        } else {
            first_fit(first, last, bytes, align, used_fn)
        }
    } else {
        None
    };

    let (offset, scatter_id, granted_physicality) = if let Some(offset) = placed {
        (offset, 0u32, 2u32)
    } else {
        // Contiguous failed or caller explicitly requested NONCONTIGUOUS(1).
        if want_contig && req_physicality != 3 {
            return Err(status::NO_MEMORY);
        }
        // pmaAllocatePages (5.1 step 5): discontiguous allocation rejects alignment > pageSize.
        if align > frame_page {
            return Err(status::INVALID_ARGUMENT);
        }
        let avail = if first > last {
            0
        } else if let Some(sorted) = sorted_used {
            let mut total = 0u64;
            free_blocks_sorted(first, last, sorted, false, |low, high| -> Option<()> {
                if let Some((_, span)) = aligned_free_span(low, high, frame_page) {
                    total = total.saturating_add(span);
                }
                None
            });
            total
        } else if let Some(used_fn) = used {
            free_pages(first, last, frame_page, used_fn)
        } else {
            0
        };
        if avail < bytes {
            return Err(status::NO_MEMORY);
        }
        let (Some(sorted), Some(scatters_ref)) = (sorted_used, scatters.as_deref_mut()) else {
            return Err(status::NOT_SUPPORTED);
        };
        let mut remaining = bytes;
        let mut logical_off = 0u64;
        let mut first_base = 0u64;
        let mut head_id = 0u32;
        let mut tail_idx: Option<usize> = None;
        let mut next_slot_hint = 0usize;
        let mut alloc_err: Option<NvStatus> = None;
        free_blocks_sorted(first, last, sorted, reverse, |low, high| -> Option<()> {
            let (start_min, span) = aligned_free_span(low, high, frame_page)?;
            let take = span.min(remaining);
            let seg_base = if reverse {
                start_min + (span - take)
            } else {
                start_min
            };
            let seg_ext = Extent {
                base: seg_base,
                last: seg_base + (take - 1),
            };
            if logical_off == 0 {
                first_base = seg_base;
                if take == remaining {
                    // Single contiguous segment satisfies NONCONTIGUOUS(1): no scatter chain needed.
                    remaining = 0;
                    return Some(());
                }
            }
            let Some(slot_idx) = scatters_ref.alloc_slot_from(next_slot_hint) else {
                alloc_err = Some(status::INSUFFICIENT_RESOURCES);
                return Some(());
            };
            next_slot_hint = slot_idx + 1;
            let Some(slot_id) = u32::try_from(slot_idx + 1).ok() else {
                alloc_err = Some(status::INSUFFICIENT_RESOURCES);
                return Some(());
            };
            scatters_ref[slot_idx] = Some(ScatterSegment {
                logical_offset: logical_off,
                extent: seg_ext,
                next: 0,
            });
            if let Some(prev) = tail_idx {
                if let Some(prev_seg) = scatters_ref[prev].as_mut() {
                    prev_seg.next = slot_id;
                }
            } else {
                head_id = slot_id;
            }
            tail_idx = Some(slot_idx);
            logical_off += take;
            remaining -= take;
            (remaining == 0).then_some(())
        });
        if let Some(err) = alloc_err {
            free_scatter_chain(scatters_ref, head_id);
            return Err(err);
        }
        if remaining != 0 {
            free_scatter_chain(scatters_ref, head_id);
            return Err(status::NO_MEMORY);
        }
        (first_base, head_id, 1u32)
    };

    params.set_physicality(granted_physicality);
    // memmgrAllocResources and vidmemAllocResources; release scatter segments on any failure.
    let finalize = (|| -> Result<u64, NvStatus> {
        let (page, _) = resources(params, Space::Framebuffer)?;
        if params.flags & VIRTUAL_ONLY != 0 || params.attr2 & 0x40 != 0 || params.space != 0 {
            return Err(status::INVALID_ARGUMENT);
        }
        // Localized memory (attr2 30:29) does not exist on a GV100.
        if params.attr2 >> 29 & 3 != 0 {
            return Err(status::INVALID_ARGUMENT);
        }
        if fixed {
            // The part of a fixed offset below the alignment comes off the size. This is
            // NvU64 arithmetic in the original: when that part exceeds the page-rounded size
            // (an alignment hint larger than the page) it wraps rather than trapping.
            params.size = params.size.wrapping_sub(params.offset % params.alignment);
        }
        // SMMU_ON_GPU ENABLE (attr2 9:8) is refused at the very end.
        if params.attr2 >> 8 & 3 == 2 {
            return Err(status::NOT_SUPPORTED);
        }
        Ok(page)
    })();
    let page = match finalize {
        Ok(page) => page,
        Err(err) => {
            if scatter_id != 0 {
                if let Some(scatters_ref) = scatters {
                    free_scatter_chain(scatters_ref, scatter_id);
                }
            }
            return Err(err);
        }
    };
    params.offset = offset;
    params.limit = params.size.wrapping_sub(1);
    Ok(Video {
        offset,
        size: bytes,
        page,
        pte_kind: params.format as u8,
        scatter_id,
    })
}

/// What a system memory request asks of the operating system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct System {
    pub size: u64,
    /// Granule the pages are allocated in: 4 KiB, or 64 KiB or 2 MiB when the request
    /// names a big or huge page size.
    pub page: u64,
    pub contiguous: bool,
    /// `NV_MEMORY_*` cache type of the pages: 0 cached, 1 uncached, 2 write-combined.
    pub cache: u32,
    /// The GPU may cache the pages (attr2 GPU_CACHEABLE YES): releasing them flushes.
    pub gpu_cacheable: bool,
    /// A notifier (type 13): the object gets a kernel mapping when it is made.
    pub kernel_mapping: bool,
    /// NUMA node the pages must come from (attr2 bit 7 with the request's node), else -1.
    pub node: i32,
    /// What the original answers after it has allocated the pages, which it then gives
    /// back: a display surface without a display engine, or SMMU mapping on the GPU.
    pub refused: Option<NvStatus>,
}

/// `sysmemConstruct` up to the page allocation. On success the block holds the reply.
pub fn system(block: &mut [u8]) -> Result<System, NvStatus> {
    let mut params = Params::read(block);
    validate(&mut params)?;
    if params.location() == 0 || params.flags & FLAG_VIRTUAL != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let contiguous = params.physicality() == 2;
    // A PROTECTED request is classified as framebuffer memory for its attributes (page
    // size, cacheability, LOCATION), although its pages still come from the system.
    let space = if params.flags & FLAG_PROTECTED != 0 {
        Space::Framebuffer
    } else {
        Space::System
    };
    let (page, _) = resources(&mut params, space)?;
    if params.flags & (VIRTUAL_ONLY | FLAG_FIXED) != 0
        || params.attr2 & 0x40 != 0
        || params.space != 0
    {
        return Err(status::INVALID_ARGUMENT);
    }
    params.set_physicality(if contiguous { 2 } else { 1 });
    params.offset = 0;
    params.limit = params.size - 1;
    // memSetSysmemCacheAttrib: NV_MEMORY_CACHED is 0, UNCACHED 1, WRITECOMBINED 2.
    let cache = match params.coherency() {
        0 => 1,
        2 => 2,
        _ => 0,
    };
    let request = System {
        size: params.size,
        page,
        contiguous,
        cache,
        gpu_cacheable: params.attr2 >> 2 & 3 == 1,
        kernel_mapping: params.kind == 13,
        node: if params.attr2 & 0x80 != 0 {
            word(block, 120) as i32
        } else {
            -1
        },
        refused: if params.attr2 & 0x1_0000 != 0 {
            Some(status::INVALID_STATE)
        } else if params.attr2 >> 8 & 3 == 2 {
            Some(status::NOT_SUPPORTED)
        } else {
            None
        },
    };
    params.write(block);
    Ok(request)
}

/// An address space a virtual memory request allocates in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    pub start: u64,
    pub limit: u64,
    pub externally_owned: bool,
}

/// `virtmemConstruct` for a caller below kernel privilege in the address space `heap`,
/// whose reservations `used` lists. On success the block holds the reply and the range is
/// returned; on failure the block holds what the original had already rewritten.
pub fn virtual_memory(
    block: &mut [u8],
    heap: &Heap,
    used: &dyn Fn(usize) -> Option<Extent>,
) -> Result<Option<Extent>, NvStatus> {
    let mut params = Params::read(block);
    let result = virtual_request(&mut params, heap, None, Some(used));
    if result.is_ok() {
        params.write(block);
    }
    result
}

/// Fast O(N) variant of [`virtual_memory`] when the caller already has a sorted slice of used extents.
pub fn virtual_memory_sorted(
    block: &mut [u8],
    heap: &Heap,
    sorted_used: &[Extent],
) -> Result<Option<Extent>, NvStatus> {
    let mut params = Params::read(block);
    let result = virtual_request(&mut params, heap, Some(sorted_used), None);
    if result.is_ok() {
        params.write(block);
    }
    result
}

/// The checks of `virtmemConstruct` in front of the address-space lookup.
pub fn virtual_prologue(block: &[u8]) -> Result<(), NvStatus> {
    let mut params = Params::read(block);
    validate(&mut params)?;
    if params.flags & FLAG_VIRTUAL == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(())
}

/// Whether a (validated) request has page-table memory reserved for its range when it is
/// allocated: it is neither lazy nor externally managed. The original reserves it after
/// the range has been taken from the address heap (`gvaspaceAlloc`), and when the
/// reservation fails it answers INSUFFICIENT_RESOURCES and leaves the range allocated.
pub fn virtual_reserves(block: &[u8]) -> bool {
    let mut params = Params::read(block);
    let _ = validate(&mut params);
    params.flags & (FLAG_LAZY | FLAG_EXTERNALLY_MANAGED) == 0
}

fn virtual_request(
    params: &mut Params,
    heap: &Heap,
    sorted_used: Option<&[Extent]>,
    used: Option<&dyn Fn(usize) -> Option<Extent>>,
) -> Result<Option<Extent>, NvStatus> {
    validate(params)?;
    if params.flags & FLAG_VIRTUAL == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let default_page = params.page_attr() == 0;
    let request_page = params.page_attr();
    let (page, align) = resources(params, Space::Virtual)?;
    if params.flags & FLAG_KERNEL_PRIVILEGED != 0 {
        return Err(status::INSUFFICIENT_PERMISSIONS);
    }
    let fixed = params.flags & FLAG_FIXED != 0;
    let mut offset = params.offset;
    let mut size = params.size;
    if fixed {
        // The part of the offset below the alignment comes off the size.
        let pad = offset % align;
        offset -= pad;
        size = size.wrapping_sub(pad);
    }
    // gvaspaceApplyDefaultAlignment: the largest page the range may be mapped with.
    let largest = match request_page {
        1 => PAGE_4K,
        2 => PAGE_64K,
        3 => PAGE_2M,
        _ if page == PAGE_2M => PAGE_2M,
        _ => PAGE_64K,
    };
    let size = size.wrapping_add(largest - 1) & !(largest - 1);
    let align = if params.flags & FLAG_ALIGNMENT_FORCE == 0 {
        align.max(largest).max(PAGE_64K)
    } else {
        align
    };
    // vaspaceFillAllocParams.
    if fixed {
        params.range_lo = offset;
        params.range_hi = offset.wrapping_add(size).wrapping_sub(1);
    } else if params.flags & FLAG_USE_BEGIN_END == 0 {
        params.range_lo = heap.start;
        params.range_hi = heap.limit;
    }
    if params.attr2 & 0x40 != 0 {
        params.range_hi = params.range_hi.min(GIB4 - 1);
    } else if !fixed
        && params.flags & FLAG_USE_BEGIN_END == 0
        && (params.range_hi - params.range_lo)
            .wrapping_add(1)
            .wrapping_sub(size)
            > GIB4
    {
        params.range_lo = params.range_lo.max(GIB4);
    }
    // A range smaller than the request: `vaspaceFillAllocParams` fails, and the original
    // drops that failure. The object is made without a range; the reply shows the
    // attributes and the alignment, and offset 0.
    if params
        .range_hi
        .wrapping_sub(params.range_lo)
        .wrapping_add(1)
        < size
    {
        params.alignment = align;
        if default_page {
            params.attr &= !(3 << 23);
        }
        params.set_physicality(2);
        params.offset = 0;
        params.limit = params.size - 1;
        return Ok(None);
    }
    let range = Extent {
        base: params.range_lo.max(heap.start),
        last: params.range_hi.min(heap.limit),
    };
    let placed = if heap.externally_owned
        || params.range_hi < params.range_lo
        || range.last < range.base
        || size > range.last - range.base + 1
    {
        None
    } else if let Some(sorted) = sorted_used {
        let down = params.flags & FLAG_GROWS_DOWN != 0;
        if size == 0 || align == 0 {
            None
        } else {
            free_blocks_sorted(heap.start, heap.limit, sorted, down, |low, high| {
                if high < range.base || low > range.last {
                    return None;
                }
                let (block_lo, block_hi) = (low.max(range.base), high.min(range.last));
                let start = if down {
                    block_hi.wrapping_sub(size).wrapping_add(1) / align * align
                } else {
                    block_lo.checked_add(align - 1)? / align * align
                };
                let end = start.checked_add(size - 1)?;
                (start >= low && end <= high && start >= range.base && end <= range.last)
                    .then_some(start)
            })
        }
    } else if let Some(used_fn) = used {
        heap_fit(
            Extent {
                base: heap.start,
                last: heap.limit,
            },
            range,
            size,
            align,
            params.flags & FLAG_GROWS_DOWN != 0,
            used_fn,
        )
    } else {
        None
    };
    let Some(address) = placed else {
        return Err(status::INSUFFICIENT_RESOURCES);
    };
    params.alignment = align;
    if default_page {
        params.attr &= !(3 << 23);
    }
    params.set_physicality(2);
    params.offset = address;
    params.size = size;
    params.limit = size - 1;
    Ok(Some(Extent {
        base: address,
        last: address + (size - 1),
    }))
}

/// What `NV_ESC_RM_ALLOC_MEMORY` with class 0x71 asks: the user range to pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsDescriptor {
    pub address: u64,
    pub pages: u64,
    /// `os_lock_user_pages` flag: the pages are pinned for writing.
    pub writable: bool,
    pub gpu_cacheable: bool,
    /// MEMORY_PROTECTION UNPROTECTED (flags 26:25 = 2).
    pub unprotected: bool,
    /// The NVOS02 flags pass the checks that follow the pinning for user pages (cached and
    /// non-contiguous); otherwise the request ends INVALID_FLAGS after it.
    pub pages_accepted: bool,
    /// A zero limit: INVALID_PARAM_STRUCT after the pinning.
    pub empty: bool,
}

/// `RmAllocOsDescriptor` and `RmCreateOsDescriptor`: the checks in front of the page
/// pinning, from the NVOS02 flags, the user address and the limit.
pub fn os_descriptor(flags: u32, address: u64, limit: u64) -> Result<OsDescriptor, NvStatus> {
    let (physicality, location, coherency) =
        (flags >> 4 & 0xf, flags >> 8 & 0xf, flags >> 12 & 0xf);
    if location != 0 || flags >> 30 != 1 {
        return Err(status::INVALID_FLAGS);
    }
    if !matches!(coherency, 0 | 1 | 5) {
        return Err(status::INVALID_FLAGS);
    }
    if address & (PAGE_4K - 1) != 0 {
        return Err(status::NOT_SUPPORTED);
    }
    if limit == u64::MAX {
        return Err(status::INVALID_LIMIT);
    }
    Ok(OsDescriptor {
        address,
        pages: 1 + limit / PAGE_4K,
        writable: flags & 0x20_0000 == 0,
        gpu_cacheable: flags & 0x4_0000 != 0,
        unprotected: flags >> 25 & 3 == 2,
        pages_accepted: coherency != 0 && physicality != 0,
        empty: limit == 0,
    })
}

/// A page allocation, a pinned user range or a kernel mapping the operating system made.
pub type OsToken = u64;

/// `nv_usermap_access_params_t` and the other arguments of
/// `nv_add_mapping_context_to_file` for a system memory mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingContext {
    /// The descriptor of the file the mapping will be made through.
    pub descriptor: i32,
    /// `NV_PROTECT_*` (3 read and write).
    pub protection: u32,
    pub pages: OsToken,
    /// First page of the allocation the mapping covers.
    pub page_index: u64,
    /// The address `NV_ESC_RM_MAP_MEMORY` returned.
    pub address: u64,
    pub size: u64,
    /// The request's offset, rounded down to a page.
    pub offset: u64,
    /// The pages covered: base address and length.
    pub area_base: u64,
    pub area_size: u64,
    /// `NVOS33_FLAGS_CACHING_TYPE` of the request after the dispatcher (6 default).
    pub caching: u32,
}

/// The operating-system side of memory objects: the functions of the open kernel interface
/// layer the original calls on these paths, plus the two hardware operations of this slice.
pub trait OsMemory {
    /// `nv_alloc_pages` of `count` 4 KiB pages in granules of `page` bytes (zeroed,
    /// encrypted as the host is; `node` is a NUMA node or -1).
    fn alloc_pages(
        &mut self,
        gpu: u32,
        count: u64,
        page: u64,
        contiguous: bool,
        cache: u32,
        node: i32,
    ) -> Result<OsToken, NvStatus>;
    /// `nv_free_pages`.
    fn free_pages(&mut self, gpu: u32, pages: OsToken, count: u64, contiguous: bool, cache: u32);
    /// `nv_alloc_kernel_mapping` of `size` bytes from the start of the allocation.
    fn kernel_map(&mut self, gpu: u32, pages: OsToken, size: u64) -> Result<(), NvStatus>;
    /// `nv_free_kernel_mapping`.
    fn kernel_unmap(&mut self, gpu: u32, pages: OsToken);
    /// `nv_alloc_user_mapping`: the address `NV_ESC_RM_MAP_MEMORY` returns (in the open
    /// layer the physical address of the page plus the offset).
    fn user_map(
        &mut self,
        pages: OsToken,
        page_index: u64,
        page_offset: u32,
        size: u64,
        protection: u32,
    ) -> Result<u64, NvStatus>;
    /// `nv_free_user_mapping`.
    fn user_unmap(&mut self, pages: OsToken, address: u64);
    /// `os_match_mmap_offset`: the page of the allocation at this address.
    fn match_offset(&mut self, pages: OsToken, address: u64) -> Option<u64>;
    /// `nv_add_mapping_context_to_file` on the control node's state.
    fn add_context(&mut self, context: &MappingContext) -> NvStatus;
    /// `os_lock_user_pages`.
    fn lock_user_pages(
        &mut self,
        address: u64,
        count: u64,
        writable: bool,
    ) -> Result<OsToken, NvStatus>;
    /// `os_unlock_user_pages`.
    fn unlock_user_pages(&mut self, lock: OsToken, count: u64, writable: bool);
    /// `os_lookup_user_io_memory`, asked when the pinning answers INVALID_ADDRESS.
    fn lookup_user_io(&mut self, address: u64, count: u64) -> NvStatus;
    /// `nv_register_user_pages` for a pinned range; `unprotected` asks for memory that
    /// is not encrypted (NVOS02 MEMORY_PROTECTION UNPROTECTED).
    fn register_user_pages(
        &mut self,
        gpu: u32,
        lock: OsToken,
        count: u64,
        unprotected: bool,
    ) -> Result<OsToken, NvStatus>;
    /// `nv_unregister_user_pages`.
    fn unregister_user_pages(&mut self, gpu: u32, pages: OsToken, count: u64);
    /// Page-table memory for the range `[base, base + size)` of an address space, for a
    /// reservation that is neither lazy nor externally managed (`mmuWalkReserveEntries`,
    /// from the memory manager's page-level pools, which are framebuffer memory).
    fn reserve_page_tables(&mut self, gpu: u32, base: u64, size: u64) -> NvStatus;
    /// Hardware: the three cache operations the original issues when GPU-cacheable system
    /// memory is released (BAR0 0x70000, 0x70010 and 0x70004 each written 1 and polled).
    fn flush_gpu_cache(&mut self, gpu: u32);
    /// Resolves a POSIX file descriptor in the calling process to the `owner` token of the
    /// `/dev/nvidiactl` file it refers to, or `None` if invalid or not a control node file.
    fn ctl_fd_owner(&self, _fd: i32) -> Option<u64> {
        None
    }
    /// Hardware: a CPU mapping of video memory through BAR1 (`kbusMapFbAperture`); the
    /// address `NV_ESC_RM_MAP_MEMORY` returns.
    fn map_video(
        &mut self,
        gpu: u32,
        offset: u64,
        length: u64,
        descriptor: i32,
    ) -> Result<u64, NvStatus>;
    /// Hardware: the end of such a mapping.
    fn unmap_video(&mut self, gpu: u32, address: u64);
    /// Hardware: a CPU mapping of a BAR0 register window (`0xc361` usermode doorbell or
    /// `0x90e6` PMC page); returns the physical address (`BAR0 + offset`) and attaches an
    /// IO mapping context to `descriptor` (the device-node file).
    fn map_register(
        &mut self,
        _gpu: u32,
        _offset: u64,
        _length: u64,
        _write_only: bool,
        _descriptor: i32,
    ) -> Result<u64, NvStatus> {
        Err(status::NOT_SUPPORTED)
    }
    /// Hardware: the end of a BAR0 register-window mapping.
    fn unmap_register(&mut self, _gpu: u32, _address: u64) {}
    /// Stores `bytes` at byte `offset` of a page allocation through its kernel mapping
    /// (`memdescGetKernelMapping`, else `memmgrMemBeginTransfer`/`EndTransfer`): how the
    /// channel code writes a notification record into a client's notifier (0xc36f0108,
    /// `kchannelUpdateNotifierMem_IMPL`). A provider without that access answers
    /// NOT_SUPPORTED, which is the default.
    fn kernel_write(
        &mut self,
        _gpu: u32,
        _pages: OsToken,
        _offset: u64,
        _bytes: &[u8],
    ) -> NvStatus {
        status::NOT_SUPPORTED
    }
}

/// No operating-system side: page allocation and pinning are unavailable.
pub struct NoOs;
impl OsMemory for NoOs {
    fn alloc_pages(
        &mut self,
        _: u32,
        _: u64,
        _: u64,
        _: bool,
        _: u32,
        _: i32,
    ) -> Result<OsToken, NvStatus> {
        Err(status::NOT_SUPPORTED)
    }
    fn free_pages(&mut self, _: u32, _: OsToken, _: u64, _: bool, _: u32) {}
    fn kernel_map(&mut self, _: u32, _: OsToken, _: u64) -> Result<(), NvStatus> {
        Err(status::NOT_SUPPORTED)
    }
    fn kernel_unmap(&mut self, _: u32, _: OsToken) {}
    fn user_map(&mut self, _: OsToken, _: u64, _: u32, _: u64, _: u32) -> Result<u64, NvStatus> {
        Err(status::NOT_SUPPORTED)
    }
    fn user_unmap(&mut self, _: OsToken, _: u64) {}
    fn match_offset(&mut self, _: OsToken, _: u64) -> Option<u64> {
        None
    }
    fn add_context(&mut self, _: &MappingContext) -> NvStatus {
        status::NOT_SUPPORTED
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
        status::NOT_SUPPORTED
    }
    fn flush_gpu_cache(&mut self, _: u32) {}
    fn map_video(&mut self, _: u32, _: u64, _: u64, _: i32) -> Result<u64, NvStatus> {
        Err(status::NOT_SUPPORTED)
    }
    fn unmap_video(&mut self, _: u32, _: u64) {}
}

/// What a memory object holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Frames of the physical memory allocator.
    Video {
        offset: u64,
        bytes: u64,
        page: u64,
        pte_kind: u8,
        /// `0` when physically contiguous at `offset..offset + bytes`; otherwise 1-based
        /// head slot index into [`Table::scatter_segments`].
        scatter_id: u32,
    },
    /// A BAR0 register window (`0xc361` VOLTA_USERMODE_A or `0x90e6` GF100_SUBDEVICE_MASTER).
    Register {
        offset: u64,
        bytes: u64,
        write_only: bool,
    },
    /// Pages of the operating system.
    System {
        pages: OsToken,
        contiguous: bool,
        cache: u32,
        gpu_cacheable: bool,
        kernel_mapped: bool,
    },
    /// A range of an address space (the 0x90f1 object `space`); no range when the
    /// original made the object without one.
    Virtual { space: u32, range: Option<Extent> },
    /// Pinned user pages.
    UserPages {
        lock: OsToken,
        pages: OsToken,
        writable: bool,
    },
}

/// One memory object (the resource server holds its handle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    pub client: u32,
    pub handle: u32,
    pub gpu: u32,
    /// Bytes of the object (`Memory::Length`).
    pub size: u64,
    pub backing: Backing,
    /// The ThirdPartyP2P object the video memory is registered with (0x503c0104).
    pub p2p: u32,
    /// True when created via `NV_ESC_RM_DUP_OBJECT`; freeing does not release backing storage.
    pub duped: bool,
}

/// How a video memory object counts in `NV2080_CTRL_GPU_PID_INFO_VIDEO_MEMORY_USAGE_DATA`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoShare {
    /// The only object on its memory: `memPrivate`.
    Private,
    /// Shared, and this object allocated it (`isMemDescOwner`): `memSharedOwned`.
    Owned,
    /// Shared, and this object is a duplicate: `memSharedDuped`.
    Duped,
}

/// One CPU mapping `NV_ESC_RM_MAP_MEMORY` made (the resource server's `RsCpuMapping`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub client: u32,
    pub memory: u32,
    /// The address the request returned; `NV_ESC_RM_UNMAP_MEMORY` names the mapping by it.
    pub address: u64,
    pub video: bool,
}

pub const OBJECTS: usize = 2560;
pub const MAPPINGS: usize = 3072;

/// The memory objects and CPU mappings of a node.
pub struct Table<A: RmAlloc = DefaultAlloc> {
    pub objects: Slab<Object, 0, A>,
    pub mappings: Slab<Mapping, 0, A>,
    /// Backings currently pinned by in-flight FD export slots (prevents premature release
    /// when the exporting handle is freed before the peer imports the FD).
    export_pins: Slab<(u32, Backing), 0, A>,
    /// Physical segment chains for non-contiguous video allocations (`scatter_id != 0`).
    scatter_segments: Slab<ScatterSegment, 0, A>,
    scratch: DynVec<Extent, A>,
    scatter_id_scratch: DynVec<u32, A>,
}

impl<A: RmAlloc> Default for Table<A> {
    fn default() -> Self {
        Self::new()
    }
}

/// Canonical identity check for whether two memory objects share the same underlying
/// OS pages, pinned user range, or GPU VRAM extent.
pub fn backing_shares_resource(gpu_a: u32, a: Backing, gpu_b: u32, b: Backing) -> bool {
    match (a, b) {
        (Backing::System { pages: pa, .. }, Backing::System { pages: pb, .. }) => {
            pa != 0 && pa == pb
        }
        (Backing::UserPages { lock: la, .. }, Backing::UserPages { lock: lb, .. }) => {
            la != 0 && la == lb
        }
        (
            Backing::Video {
                offset: oa,
                bytes: ba,
                scatter_id: sa,
                ..
            },
            Backing::Video {
                offset: ob,
                bytes: bb,
                scatter_id: sb,
                ..
            },
        ) => gpu_a == gpu_b && ba != 0 && oa == ob && ba == bb && sa == sb,
        _ => false,
    }
}

impl<A: RmAlloc> Table<A> {
    pub const fn new() -> Self {
        Self {
            objects: Slab::new(),
            mappings: Slab::new(),
            export_pins: Slab::new(),
            scatter_segments: Slab::new(),
            scratch: DynVec::new(),
            scatter_id_scratch: DynVec::new(),
        }
    }

    /// Releases the scatter segment chain owned by `scatter_id` (no-op if `0`).
    pub fn free_scatter_id(&mut self, scatter_id: u32) {
        if scatter_id != 0 {
            free_scatter_chain(&mut self.scatter_segments, scatter_id);
        }
    }

    /// Releases the scatter segment chain of a video backing when its last reference drops.
    pub fn release_video_scatter(&mut self, backing: Backing) {
        if let Backing::Video { scatter_id, .. } = backing {
            self.free_scatter_id(scatter_id);
        }
    }

    /// Number of currently live scatter segment slots (for leak checks in tests).
    #[cfg(test)]
    pub fn scatter_segment_count(&self) -> usize {
        self.scatter_segments.iter().flatten().count()
    }

    /// Resolves `byte_off` within a `Backing::Video` object to `(phys_addr, seg_avail)`,
    /// where `seg_avail` is the remaining contiguous bytes from `phys_addr` in that segment.
    pub fn video_phys_at(&self, object: &Object, byte_off: u64) -> Option<(u64, u64)> {
        let Backing::Video {
            offset,
            bytes,
            scatter_id,
            ..
        } = object.backing
        else {
            return None;
        };
        let rem = bytes.checked_sub(byte_off)?;
        if rem == 0 {
            return None;
        }
        if scatter_id == 0 {
            return Some((offset.checked_add(byte_off)?, rem));
        }
        let mut id = scatter_id;
        let mut guard = self.scatter_segments.len();
        while id != 0 && guard > 0 {
            guard -= 1;
            let seg = self
                .scatter_segments
                .as_slice()
                .get((id - 1) as usize)
                .and_then(|s| s.as_ref())?;
            let seg_len = seg
                .extent
                .last
                .checked_sub(seg.extent.base)?
                .checked_add(1)?;
            if byte_off >= seg.logical_offset {
                let within = byte_off - seg.logical_offset;
                if within < seg_len {
                    let phys = seg.extent.base.checked_add(within)?;
                    let avail = (seg_len - within).min(rem);
                    return Some((phys, avail));
                }
            }
            id = seg.next;
        }
        None
    }

    /// Visits every physical sub-range of `object` overlapping `[start_off, start_off + length)`
    /// in a single O(S) pass over the scatter chain, passing `(delta_from_start, phys_addr, chunk_len)`.
    pub fn visit_video_range(
        &self,
        object: &Object,
        start_off: u64,
        length: u64,
        mut visit: impl FnMut(u64, u64, u64) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        if length == 0 {
            return Ok(());
        }
        let Backing::Video {
            offset,
            bytes,
            scatter_id,
            ..
        } = object.backing
        else {
            return Err(status::INVALID_ARGUMENT);
        };
        let req_end = start_off.checked_add(length).ok_or(status::INVALID_BASE)?;
        if req_end > bytes {
            return Err(status::INVALID_BASE);
        }
        if scatter_id == 0 {
            let phys = offset.checked_add(start_off).ok_or(status::INVALID_BASE)?;
            return visit(0, phys, length);
        }
        let mut cur_off = start_off;
        let mut id = scatter_id;
        let mut guard = self.scatter_segments.len();
        while id != 0 && cur_off < req_end && guard > 0 {
            guard -= 1;
            let Some(seg) = self
                .scatter_segments
                .as_slice()
                .get((id - 1) as usize)
                .and_then(|s| s.as_ref())
            else {
                return Err(status::INVALID_STATE);
            };
            let seg_len = seg
                .extent
                .last
                .checked_sub(seg.extent.base)
                .and_then(|d| d.checked_add(1))
                .ok_or(status::INVALID_STATE)?;
            let seg_end = seg
                .logical_offset
                .checked_add(seg_len)
                .ok_or(status::INVALID_STATE)?;
            if cur_off >= seg.logical_offset && cur_off < seg_end {
                let within = cur_off - seg.logical_offset;
                let phys = seg
                    .extent
                    .base
                    .checked_add(within)
                    .ok_or(status::INVALID_STATE)?;
                let chunk = (seg_end - cur_off).min(req_end - cur_off);
                visit(cur_off - start_off, phys, chunk)?;
                cur_off += chunk;
            }
            id = seg.next;
        }
        if cur_off != req_end {
            return Err(status::INVALID_BASE);
        }
        Ok(())
    }

    /// Visits every physical extent of a video allocation in logical order.
    pub fn visit_video_extents(
        &self,
        offset: u64,
        bytes: u64,
        scatter_id: u32,
        mut visit: impl FnMut(Extent) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        if bytes == 0 {
            return Ok(());
        }
        if scatter_id == 0 {
            return visit(Extent {
                base: offset,
                last: offset.saturating_add(bytes - 1),
            });
        }
        let mut id = scatter_id;
        let mut guard = self.scatter_segments.len();
        while id != 0 && guard > 0 {
            guard -= 1;
            let Some(seg) = self
                .scatter_segments
                .as_slice()
                .get((id - 1) as usize)
                .and_then(|s| s.as_ref())
            else {
                return Err(status::INVALID_STATE);
            };
            visit(seg.extent)?;
            id = seg.next;
        }
        Ok(())
    }

    /// Pins a backing referenced by an FD export slot so freeing the source handle does not
    /// release OS pages / VRAM / user-page locks before a peer imports it.
    pub fn pin_export(&mut self, gpu: u32, backing: Backing) -> bool {
        let Some(idx) = self.export_pins.alloc_slot() else {
            return false;
        };
        self.export_pins[idx] = Some((gpu, backing));
        true
    }

    /// Releases one export-slot pin for `(gpu, backing)`.
    pub fn unpin_export(&mut self, gpu: u32, backing: Backing) {
        if let Some(slot) = self
            .export_pins
            .iter_mut()
            .find(|s| s.is_some_and(|(g, b)| backing_shares_resource(g, b, gpu, backing)))
        {
            *slot = None;
        }
    }
    /// Collects all occupied video extents on `gpu` into `self.scratch`, walking each distinct
    /// `scatter_id` chain at most once across both `self.objects` and `self.export_pins`.
    fn collect_video_extents(&mut self, gpu: u32) -> Result<(), NvStatus> {
        self.scratch.clear();
        self.scatter_id_scratch.clear();
        for object in self.objects.iter().flatten() {
            if object.gpu == gpu {
                collect_backing_extent_or_scatter(
                    object.backing,
                    &mut self.scratch,
                    &mut self.scatter_id_scratch,
                )?;
            }
        }
        for &(pin_gpu, pin_backing) in self.export_pins.iter().flatten() {
            if pin_gpu == gpu {
                collect_backing_extent_or_scatter(
                    pin_backing,
                    &mut self.scratch,
                    &mut self.scatter_id_scratch,
                )?;
            }
        }
        sort_u32(self.scatter_id_scratch.as_mut_slice());
        let mut prev_id = 0u32;
        for &id in self.scatter_id_scratch.as_slice() {
            if id != prev_id {
                prev_id = id;
                push_scatter_chain_extents(&self.scatter_segments, id, &mut self.scratch)?;
            }
        }
        Ok(())
    }
    /// Allocates a video-memory extent (or scatter chain for non-contiguous requests) in
    /// O(N log N) using `self.scratch`.
    pub fn video_alloc(
        &mut self,
        gpu: u32,
        block: &mut [u8],
        region: &VideoRegion,
    ) -> Result<Video, NvStatus> {
        self.collect_video_extents(gpu)?;
        sort_extents_by_base(self.scratch.as_mut_slice());
        let used_len = merge_sorted_extents(self.scratch.as_mut_slice());
        let mut params = Params::read(block);
        let result = video_request(
            &mut params,
            region,
            Some(&self.scratch.as_slice()[..used_len]),
            None,
            Some(&mut self.scatter_segments),
        );
        if result.is_ok() {
            params.write(block);
        }
        result
    }
    /// Allocates a virtual-memory extent in O(N log N) using `self.scratch`.
    pub fn virtual_alloc(
        &mut self,
        client: u32,
        space: u32,
        block: &mut [u8],
        heap: &Heap,
    ) -> Result<Option<Extent>, NvStatus> {
        self.virtual_alloc_reserved(client, space, block, heap, None)
    }
    /// Allocates a virtual-memory extent in O(N log N) while excluding an optional reserved
    /// range (such as GSP-RM's split-VAS server-managed `[0x1_0000_0000, 0x1_2000_0000)`).
    pub fn virtual_alloc_reserved(
        &mut self,
        client: u32,
        space: u32,
        block: &mut [u8],
        heap: &Heap,
        reserved: Option<Extent>,
    ) -> Result<Option<Extent>, NvStatus> {
        self.scratch.clear();
        if let Some(res) = reserved {
            if !self.scratch.try_push(res) {
                return Err(status::INSUFFICIENT_RESOURCES);
            }
        }
        for object in self.objects.iter().flatten() {
            if let Backing::Virtual {
                space: owner,
                range: Some(ext),
            } = object.backing
            {
                if object.client == client && owner == space && !self.scratch.try_push(ext) {
                    return Err(status::INSUFFICIENT_RESOURCES);
                }
            }
        }
        sort_extents_by_base(self.scratch.as_mut_slice());
        virtual_memory_sorted(block, heap, self.scratch.as_slice())
    }
    pub fn find(&self, client: u32, handle: u32) -> Option<Object> {
        self.objects
            .iter()
            .flatten()
            .find(|object| object.client == client && object.handle == handle)
            .copied()
    }
    pub fn find_mut(&mut self, client: u32, handle: u32) -> Option<&mut Object> {
        self.objects
            .iter_mut()
            .flatten()
            .find(|object| object.client == client && object.handle == handle)
    }
    pub fn insert(&mut self, object: Object) -> Result<(), NvStatus> {
        self.objects
            .insert(object)
            .ok_or(status::INSUFFICIENT_RESOURCES)?;
        Ok(())
    }
    pub fn has_room(&self) -> bool {
        self.objects.has_room()
    }
    pub fn remove(&mut self, client: u32, handle: u32) -> Option<Object> {
        self.objects
            .iter_mut()
            .find(|slot| {
                slot.is_some_and(|object| object.client == client && object.handle == handle)
            })
            .and_then(Option::take)
    }
    /// Returns `true` if any remaining live memory handle or FD export slot still references
    /// the same OS system-page token, pinned user range or GPU VRAM region, preventing UAF
    /// when an original handle is freed before its `NV_ESC_RM_DUP_OBJECT` / FD-imported alias.
    pub fn has_backing_ref(&self, gpu: u32, backing: Backing) -> bool {
        self.objects
            .iter()
            .flatten()
            .any(|obj| backing_shares_resource(obj.gpu, obj.backing, gpu, backing))
            || self
                .export_pins
                .iter()
                .flatten()
                .any(|&(g, b)| backing_shares_resource(g, b, gpu, backing))
    }
    /// Forgets the ranges of the address space `space` that no object holds (a space
    /// that is being destroyed).
    pub fn drop_orphans(&mut self, client: u32, space: u32) {
        for slot in self.objects.iter_mut() {
            if slot.is_some_and(|object| {
                object.client == client
                    && object.handle == 0
                    && matches!(object.backing, Backing::Virtual { space: owner, .. } if owner == space)
            }) {
                *slot = None;
            }
        }
    }
    /// Forgets the video memory range at `offset` that no object holds any more (the
    /// frames a channel kept for its USERD after their object was freed).
    pub fn drop_video_orphan(&mut self, gpu: u32, offset: u64) {
        let mut released_scatter = 0u32;
        for slot in self.objects.iter_mut() {
            if let Some(object) = *slot {
                if object.gpu == gpu && object.handle == 0 {
                    if let Backing::Video {
                        offset: base,
                        scatter_id,
                        ..
                    } = object.backing
                    {
                        if base == offset {
                            *slot = None;
                            if scatter_id != 0 {
                                released_scatter = scatter_id;
                            }
                        }
                    }
                }
            }
        }
        if released_scatter != 0 {
            self.free_scatter_id(released_scatter);
        }
    }
    /// Total distinct bytes of video memory currently allocated on `gpu` in O(N log N)
    /// using `self.scratch` (merging duplicate/overlapping physical ranges so duped or
    /// IPC-aliased handles are counted once).
    pub fn video_allocated_bytes(&mut self, gpu: u32) -> Result<u64, NvStatus> {
        self.collect_video_extents(gpu)?;
        sort_extents_by_base(self.scratch.as_mut_slice());
        let mut total = 0u64;
        let mut current: Option<Extent> = None;
        for &ext in self.scratch.as_slice() {
            match &mut current {
                Some(cur) if ext.base <= cur.last => {
                    if ext.last > cur.last {
                        cur.last = ext.last;
                    }
                }
                Some(cur) => {
                    total =
                        total.saturating_add(cur.last.saturating_sub(cur.base).saturating_add(1));
                    *cur = ext;
                }
                None => current = Some(ext),
            }
        }
        if let Some(cur) = current {
            total = total.saturating_add(cur.last.saturating_sub(cur.base).saturating_add(1));
        }
        Ok(total)
    }
    /// Calls `each(client, bytes, share)` for every video memory object on `gpu`: what
    /// `_gpuCollectMemInfo` adds up for `NV2080_CTRL_CMD_GPU_GET_PID_INFO`. `bytes` is the
    /// object's length (`Memory::Length`). An object is shared when another object holds the
    /// same memory (`pMemDesc->DupCount != 1`); found in O(N log N) using `self.scratch`.
    pub fn video_usage(
        &mut self,
        gpu: u32,
        mut each: impl FnMut(u32, u64, VideoShare),
    ) -> Result<(), NvStatus> {
        self.scratch.clear();
        for object in self.objects.iter().flatten() {
            if let Backing::Video { offset, bytes, .. } = object.backing {
                if object.gpu == gpu && bytes != 0 {
                    let ext = Extent {
                        base: offset,
                        last: offset.saturating_add(bytes - 1),
                    };
                    if !self.scratch.try_push(ext) {
                        return Err(status::INSUFFICIENT_RESOURCES);
                    }
                }
            }
        }
        sort_extents_by_base(self.scratch.as_mut_slice());
        let sorted = self.scratch.as_slice();
        for object in self.objects.iter().flatten() {
            let Backing::Video { offset, bytes, .. } = object.backing else {
                continue;
            };
            if object.gpu != gpu || bytes == 0 {
                continue;
            }
            let last = offset.saturating_add(bytes - 1);
            let first = sorted.partition_point(|e| e.base < offset);
            let holders = sorted[first..]
                .iter()
                .take_while(|e| e.base == offset)
                .filter(|e| e.last == last)
                .count();
            let share = if holders <= 1 {
                VideoShare::Private
            } else if object.duped {
                VideoShare::Duped
            } else {
                VideoShare::Owned
            };
            each(object.client, object.size, share);
        }
        Ok(())
    }
    /// Returns `(allocated_bytes, largest_free_bytes)` within `region` on `gpu` in
    /// O(N log N) using `self.scratch`, merging duplicate/overlapping physical ranges
    /// so duped or IPC-aliased handles are counted once.
    pub fn video_heap_stats(&mut self, gpu: u32, region: Extent) -> Result<(u64, u64), NvStatus> {
        if region.base > region.last {
            return Ok((0, 0));
        }
        self.collect_video_extents(gpu)?;
        sort_extents_by_base(self.scratch.as_mut_slice());
        let mut cursor = region.base;
        let mut used = 0u64;
        let mut largest_free = 0u64;
        let mut exhausted = false;
        for &ext in self.scratch.as_slice() {
            if ext.last < cursor {
                continue;
            }
            if ext.base > region.last {
                break;
            }
            if ext.base > cursor {
                let gap = ext.base - cursor;
                if gap > largest_free {
                    largest_free = gap;
                }
                cursor = ext.base;
            }
            let end = ext.last.min(region.last);
            used = used.saturating_add(end.saturating_sub(cursor).saturating_add(1));
            if end == region.last {
                exhausted = true;
                break;
            }
            cursor = end + 1;
        }
        if !exhausted && cursor <= region.last {
            let gap = region.last.saturating_sub(cursor).saturating_add(1);
            if gap > largest_free {
                largest_free = gap;
            }
        }
        Ok((used, largest_free))
    }
    /// The `index`-th physical range the allocator of `gpu` has handed out (expanding
    /// non-contiguous scatter allocations into their constituent physical extents).
    pub fn video_extent(&self, gpu: u32, mut index: usize) -> Option<Extent> {
        for object in self.objects.iter().flatten() {
            if object.gpu != gpu {
                continue;
            }
            let Backing::Video {
                offset,
                bytes,
                scatter_id,
                ..
            } = object.backing
            else {
                continue;
            };
            if bytes == 0 {
                continue;
            }
            if scatter_id == 0 {
                if index == 0 {
                    return Some(Extent {
                        base: offset,
                        last: offset + (bytes - 1),
                    });
                }
                index -= 1;
            } else {
                let mut id = scatter_id;
                let mut guard = self.scatter_segments.len();
                while id != 0 && guard > 0 {
                    guard -= 1;
                    let seg = self
                        .scatter_segments
                        .as_slice()
                        .get((id - 1) as usize)
                        .and_then(|s| s.as_ref())?;
                    if index == 0 {
                        return Some(seg.extent);
                    }
                    index -= 1;
                    id = seg.next;
                }
            }
        }
        None
    }
    /// The `index`-th reservation in the address space `space` of `client`.
    pub fn virtual_extent(&self, client: u32, space: u32, index: usize) -> Option<Extent> {
        self.objects
            .iter()
            .flatten()
            .filter_map(|object| match object.backing {
                Backing::Virtual {
                    space: owner,
                    range,
                } if object.client == client && owner == space => range,
                _ => None,
            })
            .nth(index)
    }
    /// A virtual memory object that lives in the address space `space`: the one with the
    /// highest handle (the original destroys them in that order when the space goes;
    /// observed with generated handles).
    pub fn in_space(&self, client: u32, space: u32) -> Option<u32> {
        self.objects
            .iter()
            .flatten()
            .filter(|object| {
                object.client == client
                    && object.handle != 0
                    && matches!(object.backing, Backing::Virtual { space: owner, .. } if owner == space)
            })
            .map(|object| object.handle)
            .max()
    }
    pub fn add_mapping(&mut self, mapping: Mapping) -> Result<(), NvStatus> {
        self.mappings
            .insert(mapping)
            .ok_or(status::INSUFFICIENT_RESOURCES)?;
        Ok(())
    }
    pub fn mapping_room(&self) -> bool {
        self.mappings.has_room()
    }
    /// Removes the first mapping of the object at this address.
    pub fn take_mapping(&mut self, client: u32, memory: u32, address: u64) -> Option<Mapping> {
        self.mappings
            .iter_mut()
            .find(|slot| {
                slot.is_some_and(|mapping| {
                    mapping.client == client
                        && mapping.memory == memory
                        && mapping.address == address
                })
            })
            .and_then(Option::take)
    }
    pub fn mapping_mut(&mut self, client: u32, memory: u32, address: u64) -> Option<&mut Mapping> {
        self.mappings.iter_mut().flatten().find(|mapping| {
            mapping.client == client && mapping.memory == memory && mapping.address == address
        })
    }
    /// Removes the mappings of an object that is going away, handing each to `ended`.
    pub fn drop_mappings(&mut self, client: u32, memory: u32, mut ended: impl FnMut(&Mapping)) {
        for slot in self.mappings.iter_mut() {
            if let Some(mapping) = slot {
                if mapping.client == client && mapping.memory == memory {
                    ended(mapping);
                    *slot = None;
                }
            }
        }
    }
}

/// Releases what an object holds, in the order the original calls the operating system.
pub fn release(object: &Object, os: &mut dyn OsMemory) {
    match object.backing {
        Backing::Video { .. } | Backing::Virtual { .. } | Backing::Register { .. } => {}
        Backing::System {
            pages,
            contiguous,
            cache,
            gpu_cacheable,
            kernel_mapped,
        } => {
            if kernel_mapped {
                os.kernel_unmap(object.gpu, pages);
            }
            if gpu_cacheable {
                os.flush_gpu_cache(object.gpu);
            }
            os.free_pages(object.gpu, pages, object.size / PAGE_4K, contiguous, cache);
        }
        Backing::UserPages {
            lock,
            pages,
            writable,
        } => {
            os.unregister_user_pages(object.gpu, pages, object.size / PAGE_4K);
            os.unlock_user_pages(lock, object.size / PAGE_4K, writable);
        }
    }
}

/// What `NV_ESC_RM_MAP_MEMORY` checks of its flags (NVOS33) for a caller below kernel
/// privilege, and the flags it returns before the mapping kind is added. The dispatcher
/// has already forced the caching type to the default (6). Rules were observed one flag
/// bit at a time; combinations of refused bits are not established.
pub fn map_flags(flags: u32) -> Result<u32, NvStatus> {
    let flags = flags & 0xfc7f_ffff | 0x300_0000;
    // PERSISTENT (4), the kernel memory space (14) and OS_DESCRIPTOR (22) are not for
    // user callers; access 3 does not exist.
    if flags & 3 == 3 || flags & (0x10 | 0x4000 | 0x40_0000) != 0 {
        return Err(status::INVALID_FLAGS);
    }
    // SKIP_SIZE_CHECK (8).
    if flags & 0x100 != 0 {
        return Err(status::INSUFFICIENT_PERMISSIONS);
    }
    Ok(flags)
}

/// The flags of a request the dispatcher has normalized, as a failing request returns them.
pub fn map_flags_sent(flags: u32) -> u32 {
    flags & 0xfc7f_ffff | 0x300_0000
}

/// Offset and length of a mapping against the object: an offset at or past the end is
/// INVALID_BASE, an empty range or one past the end INVALID_LIMIT.
pub fn map_range(size: u64, offset: u64, length: u64) -> Result<(), NvStatus> {
    if offset >= size {
        return Err(status::INVALID_BASE);
    }
    if length == 0 || length > size - offset {
        return Err(status::INVALID_LIMIT);
    }
    Ok(())
}

/// `NV_PROTECT_*` of the user mapping from the access field of the flags.
pub fn map_protection(flags: u32) -> u32 {
    match flags & 3 {
        1 => 1,
        2 => 2,
        _ => 3,
    }
}

/// The mapping kind field (16:15) of a system memory mapping: REFLECTED alone is refused;
/// the result is DIRECT.
pub fn map_direct(flags: u32) -> Result<u32, NvStatus> {
    if flags >> 15 & 3 == 2 {
        return Err(status::NOT_SUPPORTED);
    }
    Ok(flags & !(3 << 15) | 1 << 15)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    fn none(_: usize) -> Option<Extent> {
        None
    }

    #[test]
    fn user_pages_backing_refs_share_the_lock_token() {
        let shared = Backing::UserPages {
            lock: 0x1234,
            pages: 0x5678,
            writable: true,
        };
        let object = |handle| Object {
            client: 1,
            handle,
            gpu: 2,
            size: PAGE_4K,
            backing: shared,
            p2p: 0,
            duped: false,
        };
        let mut table: Table = Table::new();
        table.insert(object(10)).unwrap();
        table.insert(object(11)).unwrap();

        let removed = table.remove(1, 10).unwrap();
        assert!(table.has_backing_ref(removed.gpu, removed.backing));
        assert!(!table.has_backing_ref(
            removed.gpu,
            Backing::UserPages {
                lock: 0x9abc,
                pages: 0x5678,
                writable: true,
            }
        ));
        assert!(!table.has_backing_ref(
            removed.gpu,
            Backing::System {
                pages: 0x1234,
                contiguous: false,
                cache: 0,
                gpu_cacheable: false,
                kernel_mapped: false,
            }
        ));
    }

    #[test]
    fn workload_video_request() {
        // The first video memory request of the captured CUDA run.
        let mut block = [0u8; PARAMS];
        put(&mut block, 0, 0xc1d0_0001);
        put(&mut block, 8, 0x1_c101);
        put(&mut block, 24, 0x1800_0000);
        put_quad(&mut block, 64, 0x28_0000);
        put_quad(&mut block, 72, 0x20_0000);
        let region = VideoRegion {
            base: 0,
            last: 0x7_eef5_ffff,
        };
        let held = |index: usize| {
            (index == 0).then_some(Extent {
                base: 0,
                last: 0x3f_ffff,
            })
        };
        let granted = video(&mut block, &region, &held).unwrap();
        assert_eq!(
            (granted.offset, granted.size, granted.page),
            (0x40_0000, 0x40_0000, PAGE_2M)
        );
        let reply = Params::read(&block);
        assert_eq!((reply.attr, reply.attr2), (0x1180_0000, 0x10_0005));
        assert_eq!(
            (reply.size, reply.alignment, reply.offset, reply.limit),
            (0x40_0000, 0x20_0000, 0x40_0000, 0x3f_ffff)
        );
    }

    #[test]
    fn fixed_video_offset_below_alignment_larger_than_size_does_not_trap() {
        // A fixed 4 KiB request with a 2 MiB alignment hint at an offset 128 KiB into a
        // 2 MiB block: the part of the offset below the alignment (128 KiB) is larger than
        // the page-rounded size (64 KiB). The original's NvU64 arithmetic wraps; it must
        // not be an overflow trap (a kernel oops in the module build).
        let mut block = [0u8; PARAMS];
        put(&mut block, 0, 0xc1d0_0001);
        put(&mut block, 8, FLAG_FIXED | FLAG_ALIGNMENT_HINT);
        put_quad(&mut block, 64, 0x1000);
        put_quad(&mut block, 72, 0x20_0000);
        put_quad(&mut block, 80, 0x42_0000);
        let region = VideoRegion {
            base: 0,
            last: 0x7_eef5_ffff,
        };
        let granted = video(&mut block, &region, &none).unwrap();
        assert_eq!(granted.offset, 0x40_0000);
        let reply = Params::read(&block);
        assert_eq!(reply.alignment, 0x20_0000);
        assert_eq!(reply.size, 0x1_0000u64.wrapping_sub(0x2_0000));
        assert_eq!(reply.limit, reply.size.wrapping_sub(1));
    }

    #[test]
    fn first_fit_skips_holes_that_are_too_small() {
        let used = [
            Extent {
                base: 0x20_0000,
                last: 0x20_ffff,
            },
            Extent {
                base: 0,
                last: 0xffff,
            },
        ];
        let list = |index: usize| used.get(index).copied();
        assert_eq!(
            first_fit(0, 0xff_ffff, 0x1_0000, 0x1_0000, &list),
            Some(0x1_0000)
        );
        assert_eq!(
            first_fit(0, 0xff_ffff, 0x20_0000, 0x20_0000, &list),
            Some(0x40_0000)
        );
        assert_eq!(first_fit(0, 0xff_ffff, 0x100_0000, 0x1_0000, &list), None);
        assert_eq!(
            first_fit(0, 0xff_ffff, 0x100_0000, 0x1_0000, &none),
            Some(0)
        );
    }

    #[test]
    fn heap_grows_down_from_the_top() {
        let heap = Extent {
            base: 0x500_0000,
            last: (1 << 49) - 1,
        };
        let range = Extent {
            base: GIB4,
            last: (1 << 49) - 1,
        };
        assert_eq!(
            heap_fit(heap, range, 0x100_0000, 0x20_0000, true, &none),
            Some(0x1_ffff_ff00_0000)
        );
        assert_eq!(
            heap_fit(heap, range, 0x100_0000, 0x20_0000, false, &none),
            Some(GIB4)
        );
    }

    #[test]
    fn os_descriptor_flags() {
        assert!(os_descriptor(0x4000_1010, 0x7f00_0020_0000, 0x1f_ffff).is_ok());
        assert_eq!(
            os_descriptor(0x1010, 0x7f00_0020_0000, 0x1f_ffff),
            Err(status::INVALID_FLAGS)
        );
        assert_eq!(
            os_descriptor(0x4000_1010, 0x7f00_0020_0001, 0x1f_ffff),
            Err(status::NOT_SUPPORTED)
        );
        assert_eq!(
            os_descriptor(0x4000_1010, 0x7f00_0020_0000, u64::MAX),
            Err(status::INVALID_LIMIT)
        );
    }

    #[test]
    fn video_allocated_bytes_and_heap_stats_dedup_aliases_and_find_largest_gap() {
        let region = Extent {
            base: 0x1000_0000,
            last: 0x3fff_ffff,
        };
        let mut table: Table = Table::new();
        assert_eq!(table.video_heap_stats(7, region), Ok((0, 0x3000_0000)));

        let mid = Backing::Video {
            offset: 0x2000_0000,
            bytes: 0x1000_0000,
            page: PAGE_4K,
            pte_kind: 0,
            scatter_id: 0,
        };
        table
            .insert(Object {
                client: 1,
                handle: 1,
                gpu: 7,
                size: 0x1000_0000,
                backing: mid,
                p2p: 0,
                duped: false,
            })
            .unwrap();
        table
            .insert(Object {
                client: 2,
                handle: 2,
                gpu: 7,
                size: 0x1000_0000,
                backing: mid,
                p2p: 0,
                duped: true,
            })
            .unwrap();
        assert_eq!(table.video_allocated_bytes(7), Ok(0x1000_0000));
        assert_eq!(
            table.video_heap_stats(7, region),
            Ok((0x1000_0000, 0x1000_0000))
        );
        table
            .insert(Object {
                client: 1,
                handle: 3,
                gpu: 7,
                size: 0x0400_0000,
                backing: Backing::Video {
                    offset: 0x1000_0000,
                    bytes: 0x0400_0000,
                    page: PAGE_4K,
                    pte_kind: 0,
                    scatter_id: 0,
                },
                p2p: 0,
                duped: false,
            })
            .unwrap();
        assert_eq!(table.video_allocated_bytes(7), Ok(0x1400_0000));
        assert_eq!(
            table.video_heap_stats(7, region),
            Ok((0x1400_0000, 0x1000_0000))
        );
    }

    fn make_video_block(size: u64, physicality: u32, flags: u32, align: u64) -> [u8; PARAMS] {
        let mut block = [0u8; PARAMS];
        put(&mut block, 0, 0xc1d0_0001);
        put(&mut block, 8, flags);
        put(&mut block, 24, physicality << 27);
        put_quad(&mut block, 64, size);
        put_quad(&mut block, 72, align);
        block
    }

    #[test]
    fn allow_noncontiguous_fallback_spans_holes_and_cleans_up() {
        // 16 MiB VRAM region split by a 4 MiB blocker at [4 MiB, 8 MiB):
        // Hole 0: [0, 4 MiB) (4 MiB), Hole 1: [8 MiB, 16 MiB) (8 MiB).
        let region = VideoRegion {
            base: 0,
            last: 0x00ff_ffff,
        };
        let mut table: Table = Table::new();
        table
            .insert(Object {
                client: 1,
                handle: 1,
                gpu: 7,
                size: 0x0040_0000,
                backing: Backing::Video {
                    offset: 0x0040_0000,
                    bytes: 0x0040_0000,
                    page: PAGE_2M,
                    pte_kind: 0,
                    scatter_id: 0,
                },
                p2p: 0,
                duped: false,
            })
            .unwrap();

        // Contiguous-only 10 MiB fails with NO_MEMORY.
        let mut contig_blk = make_video_block(0x00a0_0000, 2, 0, 0);
        assert_eq!(
            table.video_alloc(7, &mut contig_blk, &region),
            Err(status::NO_MEMORY)
        );
        assert_eq!(table.scatter_segment_count(), 0);

        // ALLOW_NONCONTIGUOUS with alignment > frame_page (4 MiB > 2 MiB) fails with INVALID_ARGUMENT.
        let mut bad_align = make_video_block(0x00a0_0000, 3, FLAG_ALIGNMENT_FORCE, 0x0040_0000);
        assert_eq!(
            table.video_alloc(7, &mut bad_align, &region),
            Err(status::INVALID_ARGUMENT)
        );
        assert_eq!(table.scatter_segment_count(), 0);

        // ALLOW_NONCONTIGUOUS 10 MiB succeeds across Hole 0 (4 MiB) + Hole 1 (6 MiB).
        let mut scatter_blk = make_video_block(0x00a0_0000, 3, 0, 0);
        let granted = table.video_alloc(7, &mut scatter_blk, &region).unwrap();
        assert_eq!(granted.offset, 0);
        assert_eq!(granted.size, 0x00a0_0000);
        assert_eq!(granted.page, PAGE_2M);
        assert_ne!(granted.scatter_id, 0);
        assert_eq!(table.scatter_segment_count(), 2);

        let reply = Params::read(&scatter_blk);
        assert_eq!(reply.physicality(), 1); // NONCONTIGUOUS
        assert_eq!(reply.offset, 0);
        assert_eq!(reply.limit, 0x00a0_0000 - 1);

        let scatter_obj = Object {
            client: 1,
            handle: 2,
            gpu: 7,
            size: granted.size,
            backing: Backing::Video {
                offset: granted.offset,
                bytes: granted.size,
                page: granted.page,
                pte_kind: granted.pte_kind,
                scatter_id: granted.scatter_id,
            },
            p2p: 0,
            duped: false,
        };
        table.insert(scatter_obj).unwrap();

        // Physical lookup across both segments:
        assert_eq!(table.video_phys_at(&scatter_obj, 0), Some((0, 0x0040_0000)));
        assert_eq!(
            table.video_phys_at(&scatter_obj, 0x0020_0000),
            Some((0x0020_0000, 0x0020_0000))
        );
        assert_eq!(
            table.video_phys_at(&scatter_obj, 0x0040_0000),
            Some((0x0080_0000, 0x0060_0000))
        );
        assert_eq!(
            table.video_phys_at(&scatter_obj, 0x0080_0000),
            Some((0x00c0_0000, 0x0020_0000))
        );
        assert_eq!(table.video_phys_at(&scatter_obj, 0x00a0_0000), None);

        // Single-pass visit_video_range across both segments (partial sub-range straddling boundary):
        let mut visited = [(0u64, 0u64, 0u64); 4];
        let mut count = 0usize;
        table
            .visit_video_range(&scatter_obj, 0x0020_0000, 0x0060_0000, |d, p, l| {
                visited[count] = (d, p, l);
                count += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            &visited[..count],
            &[
                (0, 0x0020_0000, 0x0020_0000),
                (0x0020_0000, 0x0080_0000, 0x0040_0000),
            ]
        );

        // Heap stats & allocated bytes reflect all 14 MiB used, 2 MiB remaining at [14 MiB, 16 MiB).
        assert_eq!(table.video_allocated_bytes(7), Ok(0x00e0_0000));
        assert_eq!(
            table.video_heap_stats(
                7,
                Extent {
                    base: region.base,
                    last: region.last
                }
            ),
            Ok((0x00e0_0000, 0x0020_0000))
        );

        // Next 2 MiB allocation lands at 0x00e0_0000 without overlapping any scatter segment.
        let mut tail_blk = make_video_block(0x0020_0000, 3, 0, 0);
        let tail = table.video_alloc(7, &mut tail_blk, &region).unwrap();
        assert_eq!(tail.offset, 0x00e0_0000);
        assert_eq!(tail.scatter_id, 0);
        assert_eq!(Params::read(&tail_blk).physicality(), 2); // CONTIGUOUS

        // Duped alias keeps scatter alive until both original and alias are removed.
        let mut dup_obj = scatter_obj;
        dup_obj.client = 2;
        dup_obj.handle = 99;
        dup_obj.duped = true;
        table.insert(dup_obj).unwrap();
        assert_eq!(table.video_allocated_bytes(7), Ok(0x00e0_0000));

        let removed_orig = table.remove(1, 2).unwrap();
        assert!(table.has_backing_ref(removed_orig.gpu, removed_orig.backing));
        assert_eq!(table.scatter_segment_count(), 2);

        let removed_dup = table.remove(2, 99).unwrap();
        assert!(!table.has_backing_ref(removed_dup.gpu, removed_dup.backing));
        table.release_video_scatter(removed_dup.backing);
        assert_eq!(table.scatter_segment_count(), 0);
        assert_eq!(table.video_allocated_bytes(7), Ok(0x0040_0000));
    }

    #[test]
    fn explicit_noncontiguous_and_reverse_and_post_alloc_failure_cleanup() {
        let region = VideoRegion {
            base: 0,
            last: 0x00bf_ffff, // 12 MiB
        };
        let mut table: Table = Table::new();
        // Blocker in the middle [4 MiB, 8 MiB).
        table
            .insert(Object {
                client: 1,
                handle: 1,
                gpu: 3,
                size: 0x0040_0000,
                backing: Backing::Video {
                    offset: 0x0040_0000,
                    bytes: 0x0040_0000,
                    page: PAGE_2M,
                    pte_kind: 0,
                    scatter_id: 0,
                },
                p2p: 0,
                duped: false,
            })
            .unwrap();

        // Explicit NONCONTIGUOUS(1) that fits in a single hole: succeeds with scatter_id=0 and physicality=1.
        let mut single_nc = make_video_block(0x0020_0000, 1, 0, 0);
        let g1 = table.video_alloc(3, &mut single_nc, &region).unwrap();
        assert_eq!(g1.offset, 0);
        assert_eq!(g1.scatter_id, 0);
        assert_eq!(Params::read(&single_nc).physicality(), 1);
        assert_eq!(table.scatter_segment_count(), 0);

        // Reverse non-contiguous 6 MiB takes [8 MiB, 12 MiB) first, then [2 MiB, 4 MiB).
        let mut rev_blk = make_video_block(0x0060_0000, 3, FLAG_REVERSE, 0);
        let g2 = table.video_alloc(3, &mut rev_blk, &region).unwrap();
        assert_eq!(g2.offset, 0x0080_0000);
        assert_ne!(g2.scatter_id, 0);
        assert_eq!(table.scatter_segment_count(), 2);
        let rev_obj = Object {
            client: 1,
            handle: 2,
            gpu: 3,
            size: g2.size,
            backing: Backing::Video {
                offset: g2.offset,
                bytes: g2.size,
                page: g2.page,
                pte_kind: g2.pte_kind,
                scatter_id: g2.scatter_id,
            },
            p2p: 0,
            duped: false,
        };
        assert_eq!(
            table.video_phys_at(&rev_obj, 0),
            Some((0x0080_0000, 0x0040_0000))
        );
        assert_eq!(
            table.video_phys_at(&rev_obj, 0x0040_0000),
            Some((0x0020_0000, 0x0020_0000))
        );
        table.free_scatter_id(g2.scatter_id);
        assert_eq!(table.scatter_segment_count(), 0);

        // Post-placement failure (e.g. VIRTUAL_ONLY flag LAZY) must release scatter slots.
        let mut fail_blk = make_video_block(0x0060_0000, 3, FLAG_LAZY, 0);
        assert_eq!(
            table.video_alloc(3, &mut fail_blk, &region),
            Err(status::INVALID_ARGUMENT)
        );
        assert_eq!(table.scatter_segment_count(), 0);

        // Fixed NONCONTIGUOUS request with DEFAULT (64 KiB) pages: 64 KiB - 8 KiB does not underflow.
        let mut fixed_default = make_video_block(0x1000, 1, FLAG_FIXED | FLAG_ALIGNMENT_HINT, 0);
        put_quad(&mut fixed_default, 72, 0x1_0000);
        put_quad(&mut fixed_default, 80, 0x2000);
        let g_default = table
            .video_alloc(3, &mut fixed_default, &region)
            .expect("fixed default-page alignment adjustment must succeed");
        assert_eq!(g_default.scatter_id, 0);
        assert_eq!(table.scatter_segment_count(), 0);
        let reply_default = Params::read(&fixed_default);
        assert_eq!(reply_default.size, 0x1_0000u64 - 0x2000);
        assert_eq!(reply_default.limit, reply_default.size - 1);

        // Explicit 4 KiB page fixed NONCONTIGUOUS request where (offset % alignment) > size
        // (0x2000 > 0x1000): must wrap in NvU64 arithmetic (matching the original driver)
        // without trapping or leaking scatter slots.
        let mut fixed_underflow = make_video_block(0x1000, 1, FLAG_FIXED | FLAG_ALIGNMENT_HINT, 0);
        put(&mut fixed_underflow, 24, (1 << 27) | (1 << 23)); // NONCONTIGUOUS | PAGE_SIZE=4K
        put_quad(&mut fixed_underflow, 72, 0x1_0000);
        put_quad(&mut fixed_underflow, 80, 0x2000);
        let g_fixed = table
            .video_alloc(3, &mut fixed_underflow, &region)
            .expect("fixed 4K wrapping alignment adjustment must not trap");
        assert_eq!(g_fixed.page, PAGE_4K);
        assert_eq!(g_fixed.scatter_id, 0);
        assert_eq!(table.scatter_segment_count(), 0);
        let reply = Params::read(&fixed_underflow);
        assert_eq!(reply.size, 0x1000u64.wrapping_sub(0x2000));
        assert_eq!(reply.limit, reply.size.wrapping_sub(1));
    }

    #[test]
    fn scatter_chains_are_deduplicated_across_aliases_and_export_pins() {
        let region = VideoRegion {
            base: 0,
            last: 0x00ff_ffff, // 16 MiB
        };
        let mut table: Table = Table::new();
        // Blocker at [4 MiB, 8 MiB) splits VRAM into [0, 4 MiB) and [8 MiB, 16 MiB).
        table
            .insert(Object {
                client: 1,
                handle: 1,
                gpu: 5,
                size: 0x0040_0000,
                backing: Backing::Video {
                    offset: 0x0040_0000,
                    bytes: 0x0040_0000,
                    page: PAGE_2M,
                    pte_kind: 0,
                    scatter_id: 0,
                },
                p2p: 0,
                duped: false,
            })
            .unwrap();

        // Allocate a 10 MiB scattered object across both holes (2 segments).
        let mut blk = make_video_block(0x00a0_0000, 3, 0, 0);
        let granted = table.video_alloc(5, &mut blk, &region).unwrap();
        assert_ne!(granted.scatter_id, 0);
        let backing = Backing::Video {
            offset: granted.offset,
            bytes: granted.size,
            page: granted.page,
            pte_kind: granted.pte_kind,
            scatter_id: granted.scatter_id,
        };
        let obj = Object {
            client: 1,
            handle: 2,
            gpu: 5,
            size: granted.size,
            backing,
            p2p: 0,
            duped: false,
        };
        table.insert(obj).unwrap();
        // Add a duped handle and two export pins referencing the exact same scatter_id.
        table
            .insert(Object {
                client: 2,
                handle: 3,
                duped: true,
                ..obj
            })
            .unwrap();
        assert!(table.pin_export(5, backing));
        assert!(table.pin_export(5, backing));

        // Each distinct scatter chain must only be walked once (1 contiguous blocker + 2 scatter segments = 3).
        table.collect_video_extents(5).unwrap();
        assert_eq!(table.scratch.as_slice().len(), 3);
        assert_eq!(table.video_allocated_bytes(5), Ok(0x00e0_0000));
        assert_eq!(
            table.video_heap_stats(
                5,
                Extent {
                    base: region.base,
                    last: region.last
                }
            ),
            Ok((0x00e0_0000, 0x0020_0000))
        );

        // Drop both live objects so the scatter chain is held ONLY by export pins.
        assert!(table.remove(1, 2).is_some());
        assert!(table.remove(2, 3).is_some());
        assert!(table.has_backing_ref(5, backing));
        table.collect_video_extents(5).unwrap();
        assert_eq!(table.scratch.as_slice().len(), 3);
        assert_eq!(table.video_allocated_bytes(5), Ok(0x00e0_0000));

        // Next 2 MiB allocation must still avoid the export-pinned scatter extents and land at 14 MiB.
        let mut tail_blk = make_video_block(0x0020_0000, 3, 0, 0);
        let tail = table.video_alloc(5, &mut tail_blk, &region).unwrap();
        assert_eq!(tail.offset, 0x00e0_0000);

        // Unpin both export pins and release the scatter chain.
        table.unpin_export(5, backing);
        assert!(table.has_backing_ref(5, backing));
        table.unpin_export(5, backing);
        assert!(!table.has_backing_ref(5, backing));
        table.release_video_scatter(backing);
        assert_eq!(table.scatter_segment_count(), 0);
        assert_eq!(table.video_allocated_bytes(5), Ok(0x0040_0000));
    }

    #[test]
    fn virtual_alloc_reserved_skips_gsp_split_vas_range() {
        let mut table: Table = Table::new();
        let heap = Heap {
            start: 0x0500_0000,
            limit: (1u64 << 49) - 1,
            externally_owned: false,
        };
        let reserved = Extent {
            base: 0x1_0000_0000,
            last: 0x1_1fff_ffff,
        };
        let mut block = [0u8; PARAMS];
        // Request 1 MiB inside [0x1_0000_0000, 0x1_4000_0000]: must be placed
        // past GSP-RM's split-VAS window [0x1_0000_0000, 0x1_1fff_ffff].
        put(&mut block, 0, 1); // owner
        put(&mut block, 8, FLAG_VIRTUAL | FLAG_USE_BEGIN_END);
        put_quad(&mut block, 48, 0x1_0000_0000); // range_lo
        put_quad(&mut block, 56, 0x1_4000_0000); // range_hi
        put_quad(&mut block, 64, 0x0010_0000); // size = 1 MiB
        put_quad(&mut block, 72, 0x0001_0000); // align = 64 KiB
        let ext = table
            .virtual_alloc_reserved(1, 0, &mut block, &heap, Some(reserved))
            .unwrap()
            .expect("allocation should succeed past reserved window");
        assert!(
            ext.base > reserved.last,
            "got base {:#x}, expected > {:#x}",
            ext.base,
            reserved.last
        );
    }

    #[test]
    fn video_usage_tells_private_owned_and_duplicated_objects_apart() {
        let video = |offset: u64, bytes: u64| Backing::Video {
            offset,
            bytes,
            page: PAGE_4K,
            pte_kind: 0,
            scatter_id: 0,
        };
        let object = |client: u32, handle: u32, gpu: u32, backing: Backing, duped: bool| Object {
            client,
            handle,
            gpu,
            size: match backing {
                Backing::Video { bytes, .. } => bytes,
                _ => 0x1000,
            },
            backing,
            p2p: 0,
            duped,
        };
        let mut table: Table = Table::new();
        let shared = video(0x2000_0000, 0x0100_0000);
        for o in [
            // client 1: one object of its own, and the owner of a shared one
            object(1, 1, 7, video(0x1000_0000, 0x0400_0000), false),
            object(1, 2, 7, shared, false),
            // client 2: a duplicate of it, and an object that starts at the same offset but is shorter
            object(2, 3, 7, shared, true),
            object(2, 4, 7, video(0x2000_0000, 0x0010_0000), false),
            // another GPU, and memory that is not video memory: not reported
            object(3, 5, 8, video(0x1000_0000, 0x0400_0000), false),
            object(
                1,
                6,
                7,
                Backing::Virtual {
                    space: 9,
                    range: None,
                },
                false,
            ),
        ] {
            table.insert(o).unwrap();
        }
        let mut seen = std::vec::Vec::new();
        table
            .video_usage(7, |client, bytes, share| seen.push((client, bytes, share)))
            .unwrap();
        seen.sort_by_key(|&(client, bytes, _)| (client, bytes));
        assert_eq!(
            seen,
            [
                (1, 0x0100_0000, VideoShare::Owned),
                (1, 0x0400_0000, VideoShare::Private),
                (2, 0x0010_0000, VideoShare::Private),
                (2, 0x0100_0000, VideoShare::Duped),
            ]
        );
        // the owner frees its handle: the duplicate is then the only holder
        table.remove(1, 2).unwrap();
        let mut seen = std::vec::Vec::new();
        table
            .video_usage(7, |client, bytes, share| seen.push((client, bytes, share)))
            .unwrap();
        assert!(seen.contains(&(2, 0x0100_0000, VideoShare::Private)));
    }
}
