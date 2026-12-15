//! Kernel FFI for `/dev/nvidia-rs-uvm` (`kernel-open/nvidia/uvm_node.c`),
//! wrapping `nv_rs_core::uvm::va_space::KernelFile` and a 5-level GV100 sysmem
//! GPU page-table walker (`SysmemPageTree`).
use crate::kernel_vec::KernelVec;
use crate::rmapi_node;
#[cfg(not(nv_rs_edu_guest))]
use crate::rmapi_node::pci_dma_retained_on_exit as gpu_dma_retained;
use core::ffi::{c_char, c_void};
use core::{mem, ptr, slice};
use nv_rs_abi::NvStatus;
use nv_rs_core::rmapi::channel::PageDir;
use nv_rs_core::uvm::gpu_ops::Unavailable;
use nv_rs_core::uvm::ioctl::{self, MappingAttributes};
use nv_rs_core::uvm::pde0_split::{self, Pde0Entry, Write2m, Write4k};
use nv_rs_core::uvm::range_cursor::RangeCursor;
use nv_rs_core::uvm::replayable_faults::{CoalescedFault, FaultMapResult, FaultPageMapper};
use nv_rs_core::uvm::status;
use nv_rs_core::uvm::va_space::{
    Backend, ChannelInfo, ChannelResource, ChannelStop, Environment, ExternalHostMapFailure,
    GpuProperties, KernelFile, Protection, QuarantineOutcome, RmUserObject, TreeHold, Vma,
    FILE_CHANNELS, FILE_RANGES,
};
use nv_rs_core::uvm::{mmu_v2, mmu_v3};

unsafe extern "C" {
    fn nv_rs_uvm_dev_get(gpu_id: u32) -> *mut c_void;
    fn nv_rs_uvm_dev_put(dev_ptr: *mut c_void);
    fn nv_rs_uvm_alloc_pt_page_for_dev(
        dev_ptr: *mut c_void,
        dma_out: *mut u64,
        cpu_out: *mut *mut c_void,
        coherent_out: *mut bool,
    ) -> i32;
    fn nv_rs_uvm_free_pt_page_for_dev(
        dev_ptr: *mut c_void,
        cpu_ptr: *mut c_void,
        dma_addr: u64,
        coherent: bool,
    );
    fn nv_rs_uvm_alloc_pt_page(phys_out: *mut u64, cpu_out: *mut *mut c_void) -> i32;
    fn nv_rs_uvm_free_pt_page(cpu_ptr: *mut c_void);
    fn nv_rs_uvm_cpu_to_dma(gpu_id: u32, cpu_ptr: *mut c_void) -> u64;
    fn nv_rs_uvm_fault_poll_start();
    fn nv_rs_uvm_schedule_deferred_drain();
    fn nv_rs_uvm_write64_for_dev(
        dev_ptr: *mut c_void,
        cpu_ptr: *mut c_void,
        dma_addr: u64,
        coherent: bool,
        offset: u32,
        val: u64,
    );
    fn nv_rs_uvm_write64_batch_for_dev(
        dev_ptr: *mut c_void,
        cpu_ptr: *mut c_void,
        dma_addr: u64,
        coherent: bool,
        first_offset: u32,
        vals: *const u64,
        count: u32,
    );
    fn nv_rs_uvm_zero64_batch_for_dev(
        dev_ptr: *mut c_void,
        cpu_ptr: *mut c_void,
        dma_addr: u64,
        coherent: bool,
        first_offset: u32,
        count: u32,
    );
    fn nv_rs_uvm_write32(cpu_ptr: *mut c_void, offset: u32, val: u32);
    fn nv_rs_uvm_insert_page(vma: *mut c_void, addr: u64, cpu_ptr: *mut c_void) -> i32;
    fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void;
    fn nv_rs_uvm_kvfree(ptr: *mut c_void);
    fn nv_rs_uvm_cond_resched();
    fn nv_rs_rmapi_os_page_dma_batch(
        gpu_id: u32,
        token: u64,
        start_page: u64,
        count: u64,
        dmas_out: *mut u64,
    ) -> u32;
    fn nv_rs_uvm_pt_location_vid() -> bool;
    fn nv_rs_uvm_eager_budget_bytes() -> u64;
    fn nv_rs_rmapi_node_trylock() -> i32;
    fn nv_rs_rmapi_node_unlock();
}

const MAX_RANGES: usize = FILE_RANGES;
const MAX_CHANNELS: usize = FILE_CHANNELS;
/// Stock `nvidia-uvm` (`uvm_mmap`) imposes no 256 MiB per-mapping cap (#1523).
/// Bound only by `ManagedRange::pages` (`u32`), `eager_pages_admit_now`, and OOM rollback.
const MAX_MANAGED_PAGES: u64 = u32::MAX as u64;
const PAGE_4K: u64 = mmu_v2::PAGE_4K;
const PAGE_2M: u64 = mmu_v2::PAGE_2M;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HugeMapResult {
    Mapped,
    HasSubtable,
    NoMemory,
}

pub type UvmFile = KernelFile<MAX_RANGES, MAX_CHANNELS>;

static EMPTY: UvmFile = UvmFile::new();

const EINVAL: i32 = -22;
const ENOSYS: i32 = -38;
const EOPNOTSUPP: i32 = -95;

#[derive(Clone, Copy)]
struct PtPage {
    phys: u64,
    cpu: *mut c_void,
    /// For a directory (levels 0-3): the index in `pages` of the table under each of its
    /// [`SysmemPageTree::child_slots`] slots, 0 for none (index 0 is the root, never a child).
    /// Stock's `uvm_page_directory_t::entries[]` (580.178.04 uvm_mmu.h:166-169), allocated
    /// zeroed with the directory as `allocate_directory` does (uvm_mmu.c:513-535). Null for a
    /// page table (level 4): stock keeps no `entries[]` at the PTE depth either (:528-529).
    children: *mut u32,
    /// For PDE0 (`level == 3`): 512-bit bitmap (`[u64; 8]`) of slots whose split published a
    /// 4 KiB table while the second TLB invalidate did not complete. Null for other levels.
    pending_split: *mut u64,
    level: u8,
    coherent: bool,
    /// Not 0: in the GPU's kernel-side video memory (`phys` is its FB address, `cpu` null), stock's default page-table
    /// location ([`mmu_v2::uvm_pt_in_vidmem`]), and the generation of the allocator it came from.
    vid_gen: u32,
}

impl PtPage {
    fn vid(&self) -> bool {
        self.vid_gen != 0
    }
}

/// True while an entry that holds the RM API node's lock runs ([`with_rmapi_lock`]: ioctl, fault service, file
/// release, the deferred drain, module cleanup), under `nv_rs_uvm_lock`. Only then is GA10x state read: a table comes
/// from or goes back to the kernel-side video memory, whose allocator that lock guards, and a write checks the
/// allocator's generation. `.mmap` and `vm_ops->close` hold only `nv_rs_uvm_lock` (mmap_lock -> uvm order): their new
/// tables are in system memory and they write video memory tables through the tree's [`VidArea::window`] alone. PCI
/// retirement holds only `nv_rs_uvm_lock` and leaves video memory tables.
static mut RMAPI_LOCK_HELD: bool = false;

/// `f` as an entry that holds the RM API node's lock ([`RMAPI_LOCK_HELD`]).
///
/// # Safety
/// The caller holds `nv_rs_rmapi_node_lock` and then `nv_rs_uvm_lock`.
unsafe fn with_rmapi_lock<T>(f: impl FnOnce() -> T) -> T {
    let held = unsafe { ptr::replace(ptr::addr_of_mut!(RMAPI_LOCK_HELD), true) };
    let result = f();
    unsafe { *ptr::addr_of_mut!(RMAPI_LOCK_HELD) = held };
    result
}

fn rmapi_lock_held() -> bool {
    unsafe { *ptr::addr_of!(RMAPI_LOCK_HELD) }
}

#[cfg(all(not(nv_rs_edu_guest), not(test)))]
use crate::gsp_route as vid_mem;
#[cfg(all(not(nv_rs_edu_guest), test))]
use tests::fake_vid_mem as vid_mem;

#[cfg(not(nv_rs_edu_guest))]
use vid_mem::PtWindow;
#[cfg(nv_rs_edu_guest)]
type PtWindow = ();

/// The kernel-side video memory a tree's tables are in: the generation of the allocator they came from and the BAR1
/// window the tree reads and writes them through. Dropped, under `nv_rs_uvm_lock`, before that allocator goes
/// ([`nv_rs_uvm_vid_area_lost`]).
#[derive(Clone, Copy)]
struct VidArea {
    generation: u32,
    window: PtWindow,
}

#[cfg(not(nv_rs_edu_guest))]
fn vid_pt_alloc(gpu_id: u32) -> Option<(u64, u32, PtWindow)> {
    if !rmapi_lock_held() {
        return None;
    }
    vid_mem::uvm_pt_alloc(gpu_id, unsafe { !nv_rs_uvm_pt_location_vid() })
}
#[cfg(nv_rs_edu_guest)]
fn vid_pt_alloc(_gpu_id: u32) -> Option<(u64, u32, PtWindow)> {
    None
}

/// The generation of `gpu_id`'s kernel-side video memory allocator now. The caller holds the RM API lock.
#[cfg(not(nv_rs_edu_guest))]
fn vid_generation(gpu_id: u32) -> Option<u32> {
    vid_mem::uvm_pt_generation(gpu_id)
}
#[cfg(nv_rs_edu_guest)]
fn vid_generation(_gpu_id: u32) -> Option<u32> {
    None
}

/// Set once a video memory table was left allocated ([`vid_pt_free`]).
#[cfg(not(nv_rs_edu_guest))]
static VID_PT_LEFT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Returns a table of [`vid_pt_alloc`], but only under the RM API lock and only to the allocator it came from: after
/// the GPU's allocator was torn down and made again, the address belongs to the new one, so the table is left.
#[cfg(not(nv_rs_edu_guest))]
fn vid_pt_free(gpu_id: u32, pa: u64, generation: u32) {
    let locked = rmapi_lock_held();
    if locked && vid_generation(gpu_id) == Some(generation) {
        vid_mem::uvm_pt_free(gpu_id, pa);
    } else if !VID_PT_LEFT.swap(true, core::sync::atomic::Ordering::Relaxed) {
        crate::ga10x_gsp::error(
            ptr::null_mut(),
            b"UVM page table left in video memory (gpu, table, generation, RM API lock)\0",
            u64::from(gpu_id),
            pa,
            u64::from(generation),
            u64::from(locked),
        );
    }
}
#[cfg(nv_rs_edu_guest)]
fn vid_pt_free(_gpu_id: u32, _pa: u64, _generation: u32) {}

#[cfg(not(nv_rs_edu_guest))]
fn vid_pt_wr64(window: &PtWindow, pa: u64, v: u64) -> bool {
    vid_mem::uvm_pt_wr64(window, pa, v)
}
#[cfg(nv_rs_edu_guest)]
fn vid_pt_wr64(_window: &PtWindow, _pa: u64, _v: u64) -> bool {
    false
}

/// One entry of a video-memory table through the tree's BAR1 window ([`vid_pt_wr64`]). `None`: the window does not
/// reach `pa`, or the read failed. The `nv_rs_edu_guest` build has no window.
#[cfg(not(nv_rs_edu_guest))]
fn vid_pt_rd64(window: &PtWindow, pa: u64) -> Option<u64> {
    vid_mem::uvm_pt_rd64(window, pa)
}
#[cfg(nv_rs_edu_guest)]
fn vid_pt_rd64(_window: &PtWindow, _pa: u64) -> Option<u64> {
    None
}

/// Page-table writes that did not reach their table; logged rate-limited ([`mmu_v2::rate_limited_note`]).
static PT_WRITE_FAILURES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn pt_write_failed(gpu_id: u32, phys: u64, offset: u32) {
    let failures = PT_WRITE_FAILURES.fetch_add(1, core::sync::atomic::Ordering::Relaxed).wrapping_add(1);
    #[cfg(not(nv_rs_edu_guest))]
    if mmu_v2::rate_limited_note(failures) {
        crate::ga10x_gsp::error(
            ptr::null_mut(),
            b"UVM page table write dropped (gpu, table, offset, failures)\0",
            u64::from(gpu_id),
            phys,
            u64::from(offset),
            u64::from(failures),
        );
    }
    #[cfg(nv_rs_edu_guest)]
    let _ = (gpu_id, phys, offset, failures);
}

/// Frees a directory's child array ([`PtPage::children`]); null is a no-op.
fn free_children(children: *mut u32) {
    if !children.is_null() {
        unsafe { nv_rs_uvm_kvfree(children.cast()) };
    }
}

/// The pages of the 2 MiB window of PDE0 entry `slot` of directory `p0` that [`pde0_split::unmap_4k`] recorded while
/// the entry held a valid 2 MiB PTE: bit `i % 64` of `pages[i / 64]` for page `i`. `p0 == u32::MAX` is a free record.
#[derive(Clone, Copy)]
struct UnmappedPages {
    p0: u32,
    slot: u16,
    pages: [u64; 8],
}

/// Dynamically scaled 5-level GV100 sysmem GPU page-table tree (PDE3 -> PDE2 -> PDE1 -> PDE0 -> 4K PTE). In MMU format
/// version 3 (`v3`) a PDE4 page is the root.
struct SysmemPageTree {
    active: bool,
    v3: bool,
    gsp_backed: bool,
    globals_mapped: bool,
    hold: TreeHold,
    token: u64,
    rm_space_id: u64,
    owner: usize,
    gpu_id: u32,
    /// The GPU is run by GSP-RM ([`crate::gsp_route::ga10x_gpu`] when the tree was made): its leaf PTEs take
    /// [`crate::gsp_route::ga10x_kind`].
    ga10x_leaf: bool,
    /// Where the tree's video memory tables are; `None`: it has none, or lost them.
    vid: Option<VidArea>,
    /// The GPU's kernel-side video memory went with tables of this tree in it ([`nv_rs_uvm_vid_area_lost`]): those
    /// tables are neither written nor freed again, and the tree maps nothing more.
    vid_lost: bool,
    dev: *mut c_void,
    root_phys: u64,
    /// Every table of the tree, the root first. A table stays until [`Self::destroy`], so a
    /// directory's child index ([`PtPage::children`]) never goes stale.
    pages: KernelVec<PtPage>,
    semaphore_pools: KernelVec<Option<SemaphoreMapping>>,
    /// The windows held by a valid 2 MiB PTE that have unmapped pages ([`Pde0Entry::set_unmapped`]).
    unmapped: KernelVec<UnmappedPages>,
    /// A record could not be stored (no memory): no 2 MiB PTE of this tree is split until `destroy`.
    unmapped_lost: bool,
    /// True once at least one PDE0 slot has a pending split invalidation bit set.
    has_pending_splits: bool,
    /// An external-map rollback TLB invalidate failed: block further GPU use until an invalidate succeeds.
    tlb_rollback_pending: bool,
    /// Quarantine detached the RM/GSP-RM page directory (`UNSET` confirmed): require a confirmed
    /// `set_page_directory` rebind (or VA space replacement) even after TLB invalidation succeeds.
    pdb_detached: bool,
    /// Quarantine attempted `UNSET` after channel stop, but RM/GSP-RM has not yet confirmed it.
    quarantine_unset_pending: bool,
    /// Per-closed-file retirement identity assigned in `release_file` so deferred managed-backing
    /// frees remain scoped to the closed file's own trees rather than every `KEPT_OWNER` tree.
    closed_owner: u16,
    /// Scratch flag set during `drain_deferred_tlb_and_frees` when this tree's flush failed.
    drain_flush_failed: bool,
}

impl SysmemPageTree {
    const fn new() -> Self {
        Self {
            active: false,
            v3: false,
            gsp_backed: false,
            globals_mapped: false,
            hold: TreeHold::Normal,
            token: 0,
            rm_space_id: 0,
            owner: 0,
            gpu_id: 0,
            ga10x_leaf: false,
            vid: None,
            vid_lost: false,
            dev: ptr::null_mut(),
            root_phys: 0,
            pages: KernelVec::new(),
            semaphore_pools: KernelVec::new(),
            unmapped: KernelVec::new(),
            unmapped_lost: false,
            has_pending_splits: false,
            tlb_rollback_pending: false,
            pdb_detached: false,
            quarantine_unset_pending: false,
            closed_owner: 0,
            drain_flush_failed: false,
        }
    }

    /// A zeroed table at `level`, and for a directory its zeroed child array, allocated
    /// before the table enters `pages`; on any failure both go again.
    fn alloc_page(&mut self, level: u8) -> Option<usize> {
        // the index of every table fits its parent's u32 child slot
        if self.pages.len() >= u32::MAX as usize {
            return None;
        }
        let slots = self.child_slots(level);
        let children = if slots == 0 {
            ptr::null_mut()
        } else {
            let children =
                unsafe { nv_rs_uvm_kvzalloc(slots * mem::size_of::<u32>()) }.cast::<u32>();
            if children.is_null() {
                return None;
            }
            children
        };
        let pending_split = if level == 3 {
            let p = unsafe { nv_rs_uvm_kvzalloc(8 * mem::size_of::<u64>()) }.cast::<u64>();
            if p.is_null() {
                free_children(children);
                return None;
            }
            p
        } else {
            ptr::null_mut()
        };
        let mut page = PtPage {
            phys: 0,
            cpu: ptr::null_mut(),
            children,
            pending_split,
            level,
            coherent: false,
            vid_gen: 0,
        };
        let mut vid = None;
        if let Some((pa, generation, window)) = vid_pt_alloc(self.gpu_id) {
            page.phys = pa;
            page.vid_gen = generation;
            vid = Some(VidArea { generation, window });
        } else if unsafe {
            nv_rs_uvm_alloc_pt_page_for_dev(
                self.dev,
                &mut page.phys,
                &mut page.cpu,
                &mut page.coherent,
            )
        } != 0
        {
            free_children(pending_split.cast());
            free_children(children);
            return None;
        }
        let Some(idx) = self.pages.push(page) else {
            self.free_table(&page);
            free_children(pending_split.cast());
            free_children(children);
            return None;
        };
        if vid.is_some() {
            self.vid = vid;
        }
        Some(idx)
    }

    /// The memory of one table (not its child array).
    fn free_table(&self, page: &PtPage) {
        if page.vid() {
            vid_pt_free(self.gpu_id, page.phys, page.vid_gen);
        } else if !page.cpu.is_null() {
            unsafe { nv_rs_uvm_free_pt_page_for_dev(self.dev, page.cpu, page.phys, page.coherent) };
        }
    }

    fn root_vid(&self) -> bool {
        self.pages.as_slice().first().is_some_and(PtPage::vid)
    }

    fn init(&mut self, token: u64, gpu_id: u32, rm_space_id: u64) -> bool {
        self.dev = unsafe { nv_rs_uvm_dev_get(gpu_id) };
        self.v3 = v3_tables(gpu_id);
        self.gpu_id = gpu_id;
        self.ga10x_leaf = ga10x_leaf(gpu_id);
        self.vid = None;
        self.vid_lost = false;
        if let Some(root) = self.alloc_page(0) {
            self.token = token;
            self.rm_space_id = rm_space_id;
            self.gsp_backed = crate::ga10x::is_ga10x(gpu_id);
            self.owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
            self.root_phys = self.pages.as_slice()[root].phys;
            self.active = true;
            true
        } else {
            if !self.dev.is_null() {
                unsafe { nv_rs_uvm_dev_put(self.dev) };
                self.dev = ptr::null_mut();
            }
            self.gpu_id = 0;
            false
        }
    }

    /// The PDE3 page for `va`: the root in version 2, and in version 3 the child of the PDE4 root that VA bit 56 picks.
    fn pde3(&self, va: u64) -> Option<usize> {
        if self.v3 {
            self.find_child(0, mmu_v3::va_indices_4k(va).0)
        } else {
            Some(0)
        }
    }

    /// [`Self::pde3`], made if it is not there yet.
    fn pde3_or_alloc(&mut self, va: u64) -> Option<usize> {
        if self.v3 {
            self.find_or_alloc_child(0, mmu_v3::va_indices_4k(va).0, 0)
        } else {
            Some(0)
        }
    }

    /// [`mmu_v2::dir_child_slots`], with the 512 entries a version 3 PDE3 has. The PDE4 root is made as level 0 too.
    fn child_slots(&self, level: u8) -> usize {
        if self.v3 && level == 0 {
            512
        } else {
            mmu_v2::dir_child_slots(level)
        }
    }

    /// `(pde3, pde2, pde1, pde0, pte4k)`: PDE3 has 4 entries in version 2 and 512 in version 3.
    fn indices(&self, va: u64) -> (u16, u16, u16, u16, u16) {
        let (_, i3, i2, i1, i0, ip) = mmu_v3::va_indices_4k(va);
        (if self.v3 { i3 } else { i3 & 3 }, i2, i1, i0, ip)
    }

    fn pde(&self, phys: u64, vid: bool) -> u64 {
        if self.v3 {
            mmu_v3::make_single_pde(Some((phys, vid)), false)
        } else {
            mmu_v2::make_single_pde(phys, vid)
        }
    }

    /// Frees one table's DMA page and child/pending arrays.
    fn release_page(&self, page: &PtPage) {
        self.free_table(page);
        free_children(page.pending_split.cast());
        free_children(page.children);
    }

    /// Frees table `idx` when it is the last one [`Self::alloc_page`] added and nothing links it: a split whose first
    /// invalidate did not complete ([`pde0_split::write_4k`]). Any other table stays until [`Self::destroy`], so a
    /// directory's child index never goes stale.
    fn release_last_page(&mut self, idx: usize) {
        if idx.checked_add(1) != Some(self.pages.len()) {
            return;
        }
        if let Some(page) = self.pages.pop() {
            let was_vid = page.vid();
            self.release_page(&page);
            if was_vid && !self.pages.iter().any(|p| p.vid()) {
                self.vid = None;
            }
        }
    }

    fn destroy(&mut self, pools: &mut SemaphorePoolTable) {
        let dev = self.dev;
        #[cfg(not(nv_rs_edu_guest))]
        if self.active {
            let vid = self.pages.iter().filter(|page| page.vid()).count();
            crate::ga10x_gsp::note(
                ptr::null_mut(),
                b"UVM page tables at teardown (gpu, root, video, system)\0",
                u64::from(self.gpu_id),
                self.root_phys,
                vid as u64,
                (self.pages.len() - vid) as u64,
            );
        }
        for page in self.pages.iter() {
            self.release_page(page);
        }
        self.pages.clear_and_free();
        for mapping in self.semaphore_pools.iter().flatten() {
            let pool = &mut pools.pools.as_mut_slice()[mapping.pool];
            pool.tree_refs -= 1;
            pool.free_if_unmapped();
        }
        self.semaphore_pools.clear_and_free();
        self.unmapped.clear_and_free();
        self.unmapped_lost = false;
        self.has_pending_splits = false;
        self.tlb_rollback_pending = false;
        self.pdb_detached = false;
        self.quarantine_unset_pending = false;
        if !dev.is_null() {
            unsafe { nv_rs_uvm_dev_put(dev) };
            self.dev = ptr::null_mut();
        }
        self.token = 0;
        self.rm_space_id = 0;
        self.gsp_backed = false;
        self.gpu_id = 0;
        self.ga10x_leaf = false;
        self.vid = None;
        self.vid_lost = false;
        self.root_phys = 0;
        self.active = false;
        self.globals_mapped = false;
        self.hold = TreeHold::Normal;
    }

    fn semaphore_mapping_index(&self, pool: usize) -> Option<usize> {
        self.semaphore_pools
            .iter()
            .position(|slot| slot.is_some_and(|mapping| mapping.pool == pool))
    }

    fn semaphore_pool_slot(&mut self, pool: usize) -> Option<usize> {
        self.semaphore_mapping_index(pool).or_else(|| {
            self.semaphore_pools
                .iter()
                .position(Option::is_none)
                .or_else(|| self.semaphore_pools.push(None))
        })
    }

    fn reference_semaphore_pool(&mut self, slot: usize, pool_idx: usize, pool: &mut SemPool) {
        let mapping = &mut self.semaphore_pools.as_mut_slice()[slot];
        if mapping.is_none() {
            *mapping = Some(SemaphoreMapping {
                pool: pool_idx,
                ptes_cleared: false,
            });
            pool.tree_refs += 1;
        }
    }

    fn unmap_semaphore_pool(
        &mut self,
        pool_idx: usize,
        pool: &mut SemPool,
        invalidate: impl FnOnce(u32, u64) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        if self.hold.keeps_memory() || gpu_dma_retained(self.gpu_id) {
            return Ok(());
        }
        let Some(slot) = self.semaphore_mapping_index(pool_idx) else {
            return Ok(());
        };
        if self.semaphore_pools.as_slice()[slot].is_some_and(|mapping| !mapping.ptes_cleared) {
            for offset in 0..pool.pages.len() as u64 {
                self.unmap_page_4k(pool.base + offset * PAGE_4K);
            }
            self.semaphore_pools.as_mut_slice()[slot] = Some(SemaphoreMapping {
                pool: pool_idx,
                ptes_cleared: true,
            });
        }
        invalidate(self.gpu_id, self.root_phys)?;
        self.semaphore_pools.as_mut_slice()[slot] = None;
        pool.tree_refs -= 1;
        Ok(())
    }

    fn finish_va_space_removal(
        &mut self,
        st: NvStatus,
        pools: &mut SemaphorePoolTable,
        root_in_use: impl FnOnce(u64, u32, u64, bool) -> bool,
        invalidate: impl FnOnce(u32, u64) -> Result<(), NvStatus>,
    ) {
        self.quarantine_unset_pending = false;
        if st != status::OK {
            self.hold = TreeHold::PendingUnset;
            return;
        }
        self.token = 0;
        if gpu_dma_retained(self.gpu_id) {
            self.hold = TreeHold::Kept;
        } else if root_in_use(self.rm_space_id, self.gpu_id, self.root_phys, !self.root_vid()) {
            self.hold = TreeHold::PendingRootRetirement;
        } else if invalidate(self.gpu_id, self.root_phys).is_err() {
            self.hold = TreeHold::PendingInvalidation;
        } else {
            self.destroy(pools);
        }
    }

    fn retry_failed_removal(
        &mut self,
        pools: &mut SemaphorePoolTable,
        current: impl FnOnce(u64) -> Option<(u64, Option<PageDir>)>,
        unset: impl FnOnce(u64) -> NvStatus,
        root_in_use: impl FnOnce(u64, u32, u64, bool) -> bool,
        invalidate: impl FnOnce(u32, u64) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        if self.hold == TreeHold::PendingUnset {
            if gpu_dma_retained(self.gpu_id) {
                return Err(status::BUSY_RETRY);
            }
            if current(self.token).is_some_and(|(id, root)| {
                id == self.rm_space_id
                    && root.is_none_or(|root| {
                        root.sysmem != self.root_vid() && root.address == self.root_phys
                    })
            }) {
                let result = unset(self.token);
                if result != status::OK {
                    return Err(result);
                }
                self.hold = TreeHold::PendingRootRetirement;
            } else if self.gsp_backed {
                return Err(status::BUSY_RETRY);
            }
        }
        if matches!(
            self.hold,
            TreeHold::PendingUnset | TreeHold::PendingRootRetirement
        ) {
            if root_in_use(self.rm_space_id, self.gpu_id, self.root_phys, !self.root_vid()) {
                return Err(status::BUSY_RETRY);
            }
            self.hold = TreeHold::PendingInvalidation;
        }
        self.retry_detached_invalidation(pools, invalidate)
    }

    fn retry_detached_invalidation(
        &mut self,
        pools: &mut SemaphorePoolTable,
        invalidate: impl FnOnce(u32, u64) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        if gpu_dma_retained(self.gpu_id) {
            return Err(status::BUSY_RETRY);
        }
        invalidate(self.gpu_id, self.root_phys)?;
        self.destroy(pools);
        Ok(())
    }

    fn close_owner(
        &mut self,
        pools: &mut SemaphorePoolTable,
        invalidate: impl FnOnce(u32, u64) -> Result<(), NvStatus>,
    ) -> bool {
        if self.hold == TreeHold::PendingInvalidation
            && self.retry_detached_invalidation(pools, invalidate).is_ok()
        {
            return false;
        }
        if self.hold.takes_new_mappings() {
            self.token = 0;
            self.hold = TreeHold::Kept;
            self.quarantine_unset_pending = false;
        }
        self.owner = KEPT_OWNER;
        self.removal_pending()
    }

    fn removal_pending(&self) -> bool {
        matches!(
            self.hold,
            TreeHold::PendingUnset
                | TreeHold::PendingRootRetirement
                | TreeHold::PendingInvalidation
        )
    }

    /// The child-index array of directory `dir`; empty for a page table or an index past the
    /// tree.
    fn children(&self, dir: usize) -> &[u32] {
        match self.pages.as_slice().get(dir) {
            // `alloc_page` gave a directory `child_slots(level)` zeroed entries, kept until
            // `destroy`
            Some(page) if !page.children.is_null() => unsafe {
                slice::from_raw_parts(page.children, self.child_slots(page.level))
            },
            _ => &[],
        }
    }

    /// [`Self::children`], writable.
    fn children_mut(&mut self, dir: usize) -> &mut [u32] {
        match self.pages.as_slice().get(dir) {
            // as in `children`; `&mut self` keeps any other view of the array out
            Some(page) if !page.children.is_null() => unsafe {
                slice::from_raw_parts_mut(page.children, self.child_slots(page.level))
            },
            _ => &mut [],
        }
    }

    /// The table under `slot` of directory `parent`: one read of its child array, as stock's
    /// walk reads `dir->entries[index]` (580.178.04 try_get_ptes, uvm_mmu.c:1444).
    fn find_child(&self, parent: usize, slot: u16) -> Option<usize> {
        mmu_v2::dir_child(self.children(parent), slot, self.pages.len())
    }

    /// One entry of table `page_idx`. False: not written (no such table, an offset past it, or a video memory table
    /// from another allocator than the tree's live [`VidArea`], or one its BAR1 window does not reach); logged,
    /// rate-limited ([`pt_write_failed`]). Under the RM API lock the allocator's generation now is checked too.
    fn write64(&self, page_idx: usize, offset: u32, val: u64) -> bool {
        let Some(page) = self.pages.as_slice().get(page_idx) else {
            pt_write_failed(self.gpu_id, 0, offset);
            return false;
        };
        if page.vid() {
            let written = offset <= 0x1000 - 8
                && self.vid.is_some_and(|area| {
                    area.generation == page.vid_gen
                        && (!rmapi_lock_held() || vid_generation(self.gpu_id) == Some(page.vid_gen))
                        && vid_pt_wr64(&area.window, page.phys + u64::from(offset), val)
                });
            if !written {
                pt_write_failed(self.gpu_id, page.phys, offset);
            }
            return written;
        }
        unsafe {
            nv_rs_uvm_write64_for_dev(self.dev, page.cpu, page.phys, page.coherent, offset, val)
        };
        true
    }

    fn write64_batch(&self, page_idx: usize, first_offset: u32, vals: &[u64]) -> bool {
        if vals.is_empty() {
            return true;
        }
        let Some(page) = self.pages.as_slice().get(page_idx) else {
            return false;
        };
        if page.vid() {
            let mut ok = true;
            for (i, &v) in vals.iter().enumerate() {
                ok &= self.write64(page_idx, first_offset + (i as u32) * 8, v);
            }
            return ok;
        }
        unsafe {
            nv_rs_uvm_write64_batch_for_dev(
                self.dev,
                page.cpu,
                page.phys,
                page.coherent,
                first_offset,
                vals.as_ptr(),
                vals.len() as u32,
            )
        };
        true
    }

    fn zero64_batch(&self, page_idx: usize, first_offset: u32, count: u32) -> bool {
        if count == 0 {
            return true;
        }
        let Some(page) = self.pages.as_slice().get(page_idx) else {
            return false;
        };
        if page.vid() {
            let mut ok = true;
            for i in 0..count {
                ok &= self.write64(page_idx, first_offset + i * 8, 0);
            }
            return ok;
        }
        unsafe {
            nv_rs_uvm_zero64_batch_for_dev(
                self.dev,
                page.cpu,
                page.phys,
                page.coherent,
                first_offset,
                count,
            )
        };
        true
    }

    /// The 8 bytes at `offset` of table `page_idx`, as [`Self::write64`] last stored them.
    ///
    /// `None`: no such table, `offset` is past it or not 8-byte aligned, or a video-memory table whose BAR1 window
    /// did not return the bytes ([`vid_pt_rd64`]). A video-memory table has a null `cpu` pointer. `None` is not an
    /// empty entry: a caller that cannot read must not treat the slot as clear.
    fn read64(&self, page_idx: usize, offset: u32) -> Option<u64> {
        let page = self.pages.as_slice().get(page_idx)?;
        if offset > 4096 - 8 || offset % 8 != 0 {
            return None;
        }
        if page.vid() {
            // Same reachability as `write64`: the tree's live window, and, under the RM API lock, the allocator
            // that handed the table out.
            let area = self.vid?;
            if area.generation != page.vid_gen
                || (rmapi_lock_held() && vid_generation(self.gpu_id) != Some(page.vid_gen))
            {
                return None;
            }
            return vid_pt_rd64(&area.window, page.phys + u64::from(offset));
        }
        // `cpu` is the table's 4 KiB kernel mapping. The GPU only reads a table: a streaming page is mapped
        // DMA_TO_DEVICE and a page swiotlb could bounce is coherent instead (uvm_node.c
        // nv_rs_uvm_alloc_pt_page_for_dev), so the CPU copy holds the last `write64`, which stores it with
        // WRITE_ONCE.
        if page.cpu.is_null() {
            return None;
        }
        Some(unsafe { ptr::read_volatile(page.cpu.cast::<u8>().add(offset as usize).cast::<u64>()) })
    }

    /// The table under `slot` of directory `parent` at `level` 0-3, allocated and pointed at if missing. A PDE0
    /// entry's 4 KiB table (level 4) is pointed at by [`pde0_split::write_4k`] through [`Pde0Slot`].
    fn find_or_alloc_child(&mut self, parent: usize, slot: u16, level: u8) -> Option<usize> {
        if let Some(i) = self.find_child(parent, slot) {
            return Some(i);
        }
        // no table for a slot the directory does not have
        if usize::from(slot) >= self.children(parent).len() {
            return None;
        }
        let child = self.alloc_page(level)?;
        // the array is the parent's own allocation, which the push of the child into `pages`
        // did not move; `alloc_page` keeps every index below u32::MAX and the root is 0, so
        // this records it (uvm_mmu.c:1465). Were it refused, the table would stay unlinked in
        // `pages` until `destroy`.
        if !mmu_v2::set_dir_child(self.children_mut(parent), slot, child) {
            return None;
        }
        let index = child;
        let child = self.pages.as_slice()[index];
        let pde = self.pde(child.phys, child.vid());
        let linked = if level == 4 {
            // PDE0 entries are 16 bytes: low 8 B has IS_PDE (bit 0 = 0 for PDE),
            // upper 8 B points to the 4K PTE table (the small half is laid out as a single PDE).
            // Clear low 8 B in case a 2M PTE previously lived in this slot.
            let slot_off = u32::from(slot) * 16;
            self.write64(parent, slot_off, 0) && self.write64(parent, slot_off + 8, pde)
        } else {
            self.write64(parent, u32::from(slot) * 8, pde)
        };
        if !linked {
            // Unlinked again, so the next walk does not take a table the GPU cannot reach; it stays in `pages`
            // until `destroy`.
            self.children_mut(parent)[usize::from(slot)] = 0;
            return None;
        }
        Some(index)
    }

    /// Writes a 2 MiB huge-page PTE directly into PDE0 (depth 3, 16-byte slot:
    /// low 64 bits = PTE with VALID=1/IS_PDE=0, high 64 bits = 0), matching
    /// `uvm_pascal_mmu.c` `page_table_depth_pascal(UVM_PAGE_SIZE_2M) == 3`.
    fn write_pte_2m(&mut self, va: u64, pte: u64) -> HugeMapResult {
        if !self.active || self.vid_lost {
            return HugeMapResult::NoMemory;
        }
        let (i3, i2, i1, i0, _) = self.indices(va);
        let Some(p3) = self.pde3_or_alloc(va) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p2) = self.find_or_alloc_child(p3, i3, 1) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p1) = self.find_or_alloc_child(p2, i2, 2) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p0) = self.find_or_alloc_child(p1, i1, 3) else {
            return HugeMapResult::NoMemory;
        };
        #[cfg(not(nv_rs_edu_guest))]
        let pte = if self.ga10x_leaf { crate::gsp_route::ga10x_kind(pte, self.v3) } else { pte };
        let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Unavailable);
        match pde0_split::write_2m(&mut entry, pte) {
            Write2m::HasTable => HugeMapResult::HasSubtable,
            Write2m::Written if entry.landed => HugeMapResult::Mapped,
            Write2m::Written => HugeMapResult::NoMemory,
        }
    }

    /// The PDE0 directory of `va`, if the tree has it.
    fn find_dir0(&self, va: u64) -> Option<usize> {
        let (i3, i2, i1, _, _) = self.indices(va);
        let p2 = self.find_child(self.pde3(va)?, i3)?;
        let p1 = self.find_child(p2, i2)?;
        self.find_child(p1, i1)
    }

    /// The record of unmapped pages of PDE0 entry `slot` of directory `p0`, if any.
    fn unmapped_record(&self, p0: usize, slot: u16) -> Option<usize> {
        if self.unmapped.is_empty() {
            return None;
        }
        self.unmapped
            .iter()
            .position(|r| r.p0 as usize == p0 && r.slot == slot)
    }

    fn write_pte_4k(&mut self, va: u64, pte: u64) -> bool {
        if !self.active || self.vid_lost {
            return false;
        }
        #[cfg(not(nv_rs_edu_guest))]
        let pte = if self.ga10x_leaf { crate::gsp_route::ga10x_kind(pte, self.v3) } else { pte };
        self.write_pte_4k_in(va, pte, SplitTlb::Locked)
    }

    /// Writes the 4 KiB PTE of `va`. Under a valid 2 MiB PTE the window is split first ([`pde0_split::write_4k`]),
    /// with the TLB invalidates `tlb` allows; when it allows none, or one does not complete, the PTE is not written,
    /// every page of the window keeps its translation, and the result is `false`.
    fn write_pte_4k_in(&mut self, va: u64, pte: u64, tlb: SplitTlb) -> bool {
        if !self.active || self.vid_lost {
            return false;
        }
        let (i3, i2, i1, i0, ip) = self.indices(va);
        let Some(p3) = self.pde3_or_alloc(va) else {
            return false;
        };
        let Some(p2) = self.find_or_alloc_child(p3, i3, 1) else {
            return false;
        };
        let Some(p1) = self.find_or_alloc_child(p2, i2, 2) else {
            return false;
        };
        let Some(p0) = self.find_or_alloc_child(p1, i1, 3) else {
            return false;
        };
        let mut entry = Pde0Slot::new(self, p0, i0, tlb);
        matches!(
            pde0_split::write_4k(&mut entry, ip, pte),
            Write4k::Written | Write4k::Split
        ) && entry.landed
    }

    /// Writes `ptes` (already converted via `ga10x_kind` if applicable) into contiguous 4 KiB
    /// PTE slots starting at `va`, all within the same 2 MiB PDE0 window.
    ///
    /// Fast paths batch all writes into ONE [`Self::write64_batch`] call:
    /// - Existing 4 KiB table with no pending split invalidate.
    /// - Empty PDE0 slot: allocates a fresh 4 KiB table, writes `ptes` before publishing the PDE.
    ///
    /// Slow path (valid 2 MiB PTE needing split, or pending split invalidate): delegates page 0 to
    /// [`pde0_split::write_4k`] so split/invalidate/rollback invariants stay in one place, then
    /// batches `ptes[1..]` into the resulting 4 KiB table. On failure returns `false` with 0 PTEs
    /// of `ptes` published.
    #[inline(never)]
    fn write_pte_4k_batch_converted(&mut self, va: u64, ptes: &[u64]) -> bool {
        if ptes.is_empty() {
            return true;
        }
        if !self.active || self.vid_lost {
            return false;
        }
        let (i3, i2, i1, i0, ip) = self.indices(va);
        let start_ip = usize::from(ip);
        if ptes.len() > 512 - start_ip {
            return false;
        }
        let Some(p3) = self.pde3_or_alloc(va) else {
            return false;
        };
        let Some(p2) = self.find_or_alloc_child(p3, i3, 1) else {
            return false;
        };
        let Some(p1) = self.find_or_alloc_child(p2, i2, 2) else {
            return false;
        };
        let Some(p0) = self.find_or_alloc_child(p1, i1, 3) else {
            return false;
        };

        if let Some(table) = self.find_child(p0, i0) {
            if !self.pending_split_slot(p0, i0) {
                return self.write64_batch(table, (start_ip as u32) * 8, ptes);
            }
        } else if let Some(low) = self.read64(p0, u32::from(i0) * 16)
            && (low & mmu_v2::PTE_VALID_TRUE) == 0
        {
            if usize::from(i0) >= self.children(p0).len() {
                return false;
            }
            let Some(table) = self.alloc_page(4) else {
                return false;
            };
            if !self.write64_batch(table, (start_ip as u32) * 8, ptes) {
                self.release_last_page(table);
                return false;
            }
            let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Unavailable);
            entry.write_pde(table);
            return entry.landed;
        }

        let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Locked);
        if !matches!(
            pde0_split::write_4k(&mut entry, ip, ptes[0]),
            Write4k::Written | Write4k::Split
        ) || !entry.landed
        {
            return false;
        }
        if ptes.len() > 1 {
            let Some(table) = self.find_child(p0, i0) else {
                return false;
            };
            return self.write64_batch(table, ((start_ip + 1) as u32) * 8, &ptes[1..]);
        }
        true
    }

    fn map_page_4k_kind(
        &mut self,
        va: u64,
        phys: u64,
        is_video: bool,
        prot: Protection,
        cached: bool,
        kind: u64,
    ) -> bool {
        self.write_pte_4k(
            va,
            mmu_v2::make_pte_4k_kind(phys, is_video, prot, cached, kind),
        )
    }

    fn map_page_4k(
        &mut self,
        va: u64,
        phys: u64,
        is_video: bool,
        prot: Protection,
        cached: bool,
    ) -> bool {
        self.map_page_4k_kind(va, phys, is_video, prot, cached, mmu_v2::PTE_KIND_PITCH)
    }

    /// [`Self::map_page_4k`] of system memory from a caller that cannot call `flush_gpu_tlb` directly ([`SplitTlb`]).
    fn map_page_4k_in(
        &mut self,
        va: u64,
        phys: u64,
        prot: Protection,
        cached: bool,
        tlb: SplitTlb,
    ) -> bool {
        let pte = mmu_v2::make_pte_4k_kind(phys, false, prot, cached, mmu_v2::PTE_KIND_PITCH);
        #[cfg(not(nv_rs_edu_guest))]
        let pte = if self.ga10x_leaf { crate::gsp_route::ga10x_kind(pte, self.v3) } else { pte };
        self.write_pte_4k_in(va, pte, tlb)
    }

    fn map_sked_reflected_4k(&mut self, va: u64) -> bool {
        self.write_pte_4k(va, mmu_v2::make_sked_reflected_pte())
    }

    /// Unmaps the 4 KiB page of `va` ([`pde0_split::unmap_4k_now`]): its PTE is written to 0; under a valid 2 MiB PTE
    /// the window is split first, so the page is unmapped once the caller flushes the TLB.
    fn unmap_page_4k(&mut self, va: u64) {
        if !self.active {
            return;
        }
        let (_, _, _, i0, ip) = self.indices(va);
        if let Some(p0) = self.find_dir0(va) {
            let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Unavailable);
            pde0_split::unmap_4k_now(&mut entry, ip);
        }
    }

    fn unmap_range(&mut self, base: u64, length: u64) {
        if !self.active {
            return;
        }
        let mut cur = 0u64;
        while cur < length {
            let va = base.wrapping_add(cur);
            if (va & (PAGE_2M - 1)) == 0 && (length - cur) >= PAGE_2M {
                let (_, _, _, i0, _) = self.indices(va);
                if let Some(p0) = self.find_dir0(va) {
                    if let Some(table) = self.find_child(p0, i0) {
                        self.zero64_batch(table, 0, 512);
                    } else {
                        let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Unavailable);
                        pde0_split::unmap_2m(&mut entry);
                    }
                }
                cur += PAGE_2M;
            } else {
                let (_, _, _, i0, ip) = self.indices(va);
                let page_in_pt = u64::from(ip);
                let remain_in_window = 512 - page_in_pt;
                let remain_pages = (length - cur).div_ceil(PAGE_4K);
                let n = remain_pages.min(remain_in_window);
                if let Some(p0) = self.find_dir0(va) {
                    if let Some(table) = self.find_child(p0, i0) {
                        self.zero64_batch(table, (page_in_pt as u32) * 8, n as u32);
                    } else if self
                        .read64(p0, u32::from(i0) * 16)
                        .is_some_and(|v| (v & mmu_v2::PTE_VALID_TRUE) != 0)
                    {
                        let mut entry = Pde0Slot::new(self, p0, i0, SplitTlb::Unavailable);
                        for k in 0..n {
                            pde0_split::unmap_4k(&mut entry, ip + k as u16);
                        }
                    }
                }
                cur = cur.saturating_add(n * PAGE_4K);
            }
        }
    }

    fn pending_split_slot(&self, p0: usize, slot: u16) -> bool {
        let Some(page) = self.pages.as_slice().get(p0) else {
            return false;
        };
        if page.pending_split.is_null() || slot >= 512 {
            return false;
        }
        let word = unsafe { *page.pending_split.add(usize::from(slot / 64)) };
        (word >> (slot % 64)) & 1 != 0
    }

    fn set_pending_split_slot(&mut self, p0: usize, slot: u16, pending: bool) {
        let Some(page) = self.pages.as_slice().get(p0) else {
            return;
        };
        if page.pending_split.is_null() || slot >= 512 {
            return;
        }
        unsafe {
            let word_ptr = page.pending_split.add(usize::from(slot / 64));
            let mask = 1u64 << (slot % 64);
            if pending {
                *word_ptr |= mask;
                self.has_pending_splits = true;
            } else {
                *word_ptr &= !mask;
            }
        }
    }

    fn clear_all_pending_splits(&mut self) {
        if !self.has_pending_splits {
            return;
        }
        for page in self.pages.iter() {
            if !page.pending_split.is_null() {
                for w in 0..8 {
                    unsafe { *page.pending_split.add(w) = 0 };
                }
            }
        }
        self.has_pending_splits = false;
    }

    fn is_quarantined(&self) -> bool {
        self.tlb_rollback_pending || self.pdb_detached || self.quarantine_unset_pending
    }

    fn flush_tlb_checked(&mut self) -> Result<(), NvStatus> {
        let res = unsafe { rmapi_node::flush_gpu_tlb_checked(self.gpu_id, self.root_phys) };
        if res.is_ok() {
            self.clear_all_pending_splits();
            self.tlb_rollback_pending = false;
        }
        res
    }

    fn ensure_tlb_clean(&mut self) -> Result<(), NvStatus> {
        if !self.tlb_rollback_pending {
            return Ok(());
        }
        self.flush_tlb_checked()
    }

    fn ensure_ready(&mut self) -> Result<(), NvStatus> {
        self.ensure_tlb_clean()?;
        if self.pdb_detached || self.quarantine_unset_pending {
            return Err(status::INVALID_STATE);
        }
        Ok(())
    }
}

/// Where a 2 MiB PTE split ([`pde0_split::write_4k`]) gets its two TLB invalidates (`flush_gpu_tlb_completed`, which
/// needs `nv_rs_rmapi_lock`) in the caller's context.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitTlb {
    /// The caller holds `nv_rs_rmapi_lock`: every UVM ioctl (uvm_node.c takes it before the UVM lock).
    Locked,
    /// `.mmap` runs under `mmap_lock` with only the UVM lock (uvm_node.c lock order: rmapi, then UVM): the split
    /// only tries `nv_rs_rmapi_lock`, as `flush_gpu_tlb_trylock` does, and does not run without it.
    TryLock,
    /// The replayable-fault mapper runs inside `rmapi_node::service_replayable_faults`, which holds the engines'
    /// state that `flush_gpu_tlb` takes: no split.
    Unavailable,
}

/// PDE0 entry `slot` of directory `p0` of `tree`, as [`pde0_split`] writes it. Every write goes through
/// [`SysmemPageTree::write64`], which syncs the streaming-DMA page around the store (`nv_rs_uvm_write64_for_dev`).
struct Pde0Slot<'a> {
    tree: &'a mut SysmemPageTree,
    p0: usize,
    slot: u16,
    /// Only [`pde0_split::write_4k`] splits; `write_2m`, `unmap_4k` and `unmap_2m` never call `begin_split`.
    tlb: SplitTlb,
    /// `begin_split` took `nv_rs_rmapi_lock` ([`SplitTlb::TryLock`]).
    locked: bool,
    /// Every `write64` of this entry landed. A video-memory store that did not is not a mapping.
    landed: bool,
}

impl<'a> Pde0Slot<'a> {
    fn new(tree: &'a mut SysmemPageTree, p0: usize, slot: u16, tlb: SplitTlb) -> Self {
        Self {
            tree,
            p0,
            slot,
            tlb,
            locked: false,
            landed: true,
        }
    }

    /// Byte offset of the entry in its 4 KiB directory page: PDE0 entries are 16 bytes.
    fn offset(&self) -> u32 {
        u32::from(self.slot) * 16
    }
}

impl Pde0Entry for Pde0Slot<'_> {
    type Table = usize;

    fn v3(&self) -> bool {
        self.tree.v3
    }

    fn table(&self) -> Option<usize> {
        self.tree.find_child(self.p0, self.slot)
    }

    fn low(&self) -> Option<u64> {
        self.tree.read64(self.p0, self.offset())
    }

    fn unmapped(&self) -> [u64; 8] {
        self.tree
            .unmapped_record(self.p0, self.slot)
            .map_or([0; 8], |r| self.tree.unmapped.as_slice()[r].pages)
    }

    fn unmapped_known(&self) -> bool {
        !self.tree.unmapped_lost
    }

    fn set_unmapped(&mut self, index: u16) -> bool {
        let record = match self.tree.unmapped_record(self.p0, self.slot) {
            Some(r) => Some(r),
            None => match self.tree.unmapped.iter().position(|r| r.p0 == u32::MAX) {
                Some(free) => Some(free),
                None => self.tree.unmapped.push(UnmappedPages {
                    p0: u32::MAX,
                    slot: 0,
                    pages: [0; 8],
                }),
            },
        };
        let Some(record) = record else {
            self.tree.unmapped_lost = true;
            return false;
        };
        let r = &mut self.tree.unmapped.as_mut_slice()[record];
        r.p0 = self.p0 as u32;
        r.slot = self.slot;
        r.pages[usize::from(index / 64)] |= 1 << (index % 64);
        true
    }

    fn forget_unmapped(&mut self) {
        if let Some(record) = self.tree.unmapped_record(self.p0, self.slot) {
            let r = &mut self.tree.unmapped.as_mut_slice()[record];
            r.p0 = u32::MAX;
            r.pages = [0; 8];
        }
    }

    fn write_2m(&mut self, pte: u64) {
        let off = self.offset();
        self.landed &= self.tree.write64_batch(self.p0, off, &[pte, 0]);
    }

    fn alloc_table(&mut self) -> Option<usize> {
        // outside the tree until `write_pde` records it in the PDE0 directory's child array
        self.tree.alloc_page(4)
    }

    fn free_table(&mut self, table: usize) {
        // `write_4k` frees the table it allocated before anything else was allocated, and before `write_pde`
        self.tree.release_last_page(table);
    }

    fn write_pte(&mut self, table: usize, index: u16, pte: u64) {
        self.landed &= self.tree.write64(table, u32::from(index) * 8, pte);
    }

    fn clear(&mut self) {
        let off = self.offset();
        self.landed &= self.tree.zero64_batch(self.p0, off, 2);
    }

    fn write_pde(&mut self, table: usize) {
        // the PDE0 directory's child array has an entry for every slot and `alloc_page` keeps every index below
        // u32::MAX, so this records the table (uvm_mmu.c:1465); were it refused, the entry would point at a table
        // `find_child` does not see, so nothing is written
        if !mmu_v2::set_dir_child(self.tree.children_mut(self.p0), self.slot, table) {
            self.landed = false;
            return;
        }
        // the small half is laid out as a single PDE of the tree's format, in the table's aperture
        let page = self.tree.pages.as_slice()[table];
        let pde = self.tree.pde(page.phys, page.vid());
        let off = self.offset();
        let linked = self.tree.write64_batch(self.p0, off, &[0, pde]);
        self.landed &= linked;
        if !linked {
            self.tree.children_mut(self.p0)[usize::from(self.slot)] = 0;
        }
    }

    fn begin_split(&mut self) -> bool {
        match self.tlb {
            SplitTlb::Locked => true,
            SplitTlb::TryLock => {
                self.locked = unsafe { nv_rs_rmapi_node_trylock() } != 0;
                self.locked
            }
            SplitTlb::Unavailable => false,
        }
    }

    fn invalidate(&mut self) -> bool {
        // `begin_split` holds `nv_rs_rmapi_lock` for the split (taken by the caller, or tried here).
        // Host tests have no GPU TLB; `tests::SPLIT_TLB_OK` stands in for one completed invalidate.
        let ok = {
            #[cfg(test)]
            if let Some(ok) = tests::SPLIT_TLB_OK.with(core::cell::Cell::get) {
                ok
            } else {
                unsafe { rmapi_node::flush_gpu_tlb_completed(self.tree.gpu_id, self.tree.root_phys) }
            }
            #[cfg(not(test))]
            unsafe {
                rmapi_node::flush_gpu_tlb_completed(self.tree.gpu_id, self.tree.root_phys)
            }
        };
        if ok {
            self.tree.clear_all_pending_splits();
            self.tree.tlb_rollback_pending = false;
        }
        ok
    }

    fn pending_invalidate(&self) -> bool {
        self.tree.pending_split_slot(self.p0, self.slot)
    }

    fn set_pending_invalidate(&mut self, pending: bool) {
        self.tree
            .set_pending_split_slot(self.p0, self.slot, pending);
    }

    fn end_split(&mut self) {
        if self.locked {
            self.locked = false;
            unsafe { nv_rs_rmapi_node_unlock() };
        }
    }

    fn stores_ok(&self) -> bool {
        self.landed
    }
}

#[cfg(not(nv_rs_edu_guest))]
fn ga10x_leaf(gpu_id: u32) -> bool {
    crate::gsp_route::ga10x_gpu(gpu_id)
}
#[cfg(nv_rs_edu_guest)]
fn ga10x_leaf(_gpu_id: u32) -> bool {
    false
}

#[cfg(not(nv_rs_edu_guest))]
fn v3_tables(gpu_id: u32) -> bool {
    crate::gsp_route::mmu_v3(gpu_id)
}
#[cfg(nv_rs_edu_guest)]
fn v3_tables(_gpu_id: u32) -> bool {
    false
}

static mut PAGE_TREES: KernelVec<SysmemPageTree> = KernelVec::new();
static mut PENDING_TREE_RETRY_CURSOR: usize = 0;
const PENDING_TREE_RETRY_BATCH: usize = 8;

/// Owner of a kept page tree or semaphore pool once its file is gone (`nv_rs_uvm_file_release`): no file has this
/// address, so nothing a later file does finds or reuses them.
const KEPT_OWNER: usize = usize::MAX;

#[cfg(nv_rs_edu_guest)]
fn gpu_dma_retained(_gpu_id: u32) -> bool {
    false
}

/// A tree that a mapping made for every GPU VA space of `owner` at once goes into, and its rollback comes out of: not a
/// kept one, which the GPU may still walk as it was kept (`TreeHold::takes_new_mappings`), and not one that lost its
/// video memory, which maps nothing more and would fail the mapping for the owner's other GPUs.
fn takes_owner_mappings(tree: &SysmemPageTree, owner: usize) -> bool {
    tree.active && tree.owner == owner && tree.hold.takes_new_mappings() && !tree.vid_lost
}

fn find_tree_mut(token: u64) -> Option<&'static mut SysmemPageTree> {
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    trees
        .iter_mut()
        .find(|t| t.active && t.token == token && t.hold.takes_new_mappings())
}

fn find_tree(token: u64) -> Option<&'static SysmemPageTree> {
    let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
    trees
        .iter()
        .find(|t| t.active && t.token == token && t.hold.takes_new_mappings())
}

fn find_tree_by_client_and_gpu_mut(
    client: u32,
    gpu_id: u32,
) -> Option<&'static mut SysmemPageTree> {
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    let matches_client = |tree: &SysmemPageTree| {
        tree.active && tree.hold.takes_new_mappings() && (tree.token >> 32) as u32 == client
    };
    if let Some(pos) = trees
        .iter()
        .position(|t| matches_client(t) && t.gpu_id == gpu_id)
    {
        return Some(&mut trees.as_mut_slice()[pos]);
    }
    trees.iter_mut().find(|t| matches_client(t))
}

/// UVM peer mapping into a GA10x pair's BAR1 window: system-memory-aperture PTEs to the owner's BAR1 bus address,
/// uncached, without atomics (PCIe), pitch kind; 2 MiB PTEs where the VA, the bus address and the length allow (as
/// nvdriver's own video-memory path and NVIDIA's UVM for external memory), 4 KiB at the edges. With 4 KiB tables for
/// 20 GiB of peer memory the V100's stores into it ran at a quarter of the speed.
/// Maps a contiguous peer BAR1 span into `tree`. On error returns `(written_bytes, status)` so
/// the caller can unmap any published prefix through checked rollback and TLB invalidation.
#[cfg(not(nv_rs_edu_guest))]
#[inline(never)]
fn map_peer_bar1(
    tree: &mut SysmemPageTree,
    base: u64,
    bus: u64,
    length: u64,
    prot: Protection,
) -> Result<(), (u64, NvStatus)> {
    let p = if matches!(prot, Protection::ReadWriteAtomic) {
        Protection::ReadWrite
    } else {
        prot
    };
    let mut cur = 0u64;
    while cur < length {
        if (base + cur) & (PAGE_2M - 1) == 0
            && (bus + cur) & (PAGE_2M - 1) == 0
            && length - cur >= PAGE_2M
        {
            // Peer BAR1 is PCIe MMIO: use SYSTEM_NON_COHERENT_MEMORY (aperture=3) so SM reads
            // do not issue coherent snoops that stall/return 0xFFFFFFFF (#522).
            let pte = mmu_v2::make_pte_sys_non_coherent_4k_kind(
                bus + cur,
                p,
                false,
                mmu_v2::PTE_KIND_PITCH,
            );
            match tree.write_pte_2m(base + cur, pte) {
                HugeMapResult::Mapped => {
                    cur += PAGE_2M;
                    continue;
                }
                HugeMapResult::NoMemory => return Err((cur, status::NO_MEMORY)),
                HugeMapResult::HasSubtable => {}
            }
        }
        let pte =
            mmu_v2::make_pte_sys_non_coherent_4k_kind(bus + cur, p, false, mmu_v2::PTE_KIND_PITCH);
        if !tree.write_pte_4k(base + cur, pte) {
            return Err((cur, status::NO_MEMORY));
        }
        cur += PAGE_4K;
    }
    Ok(())
}

/// Maps all 4 KiB pages of the 3 global GR circular buffers into `tree`.
/// On OOM, unmaps every page mapped during this attempt and returns `false` so
/// the caller can fail the bind while leaving `tree.globals_mapped = false` for retry.
#[inline(never)]
fn map_global_ctx_buffers(tree: &mut SysmemPageTree, globals: &[(u64, u64, u64); 3]) -> bool {
    for (buf_idx, &(va, phys, size)) in globals.iter().enumerate() {
        if va != 0 && phys != 0 && size != 0 {
            let pages = size / PAGE_4K;
            for i in 0..pages {
                if !tree.map_page_4k(
                    va + i * PAGE_4K,
                    phys + i * PAGE_4K,
                    true,
                    Protection::ReadWriteAtomic,
                    true,
                ) {
                    for j in 0..i {
                        tree.unmap_page_4k(va + j * PAGE_4K);
                    }
                    for &(prev_va, prev_phys, prev_size) in &globals[..buf_idx] {
                        if prev_va != 0 && prev_phys != 0 && prev_size != 0 {
                            for j in 0..(prev_size / PAGE_4K) {
                                tree.unmap_page_4k(prev_va + j * PAGE_4K);
                            }
                        }
                    }
                    return false;
                }
            }
        }
    }
    true
}

fn alloc_tree(
    token: u64,
    gpu_id: u32,
) -> Result<nv_rs_core::uvm::va_space::CreatedGpuVaSpace, NvStatus> {
    let client = (token >> 32) as u32;
    let handle = token as u32;
    let rm_space_id = unsafe { rmapi_node::uvm_rm_space_id(client, handle) };
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    if let Some(tree) = trees.iter_mut().find(|t| t.active && t.token == token) {
        if tree.hold.takes_new_mappings() {
            return Ok(nv_rs_core::uvm::va_space::CreatedGpuVaSpace::Borrowed);
        }
        let pools = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        retry_tree_removal(tree, pools)?;
    }
    let pos = if let Some(pos) = trees.iter().position(|t| !t.active) {
        pos
    } else {
        trees
            .push_zeroed_with(|slot| unsafe {
                let p = slot.as_mut_ptr();
                ptr::write(ptr::addr_of_mut!((*p).hold), TreeHold::Normal);
                ptr::write(ptr::addr_of_mut!((*p).vid), None);
            })
            .ok_or(status::NO_MEMORY)?
    };
    trees.as_mut_slice()[pos]
        .init(token, gpu_id, rm_space_id)
        .then_some(nv_rs_core::uvm::va_space::CreatedGpuVaSpace::New(token))
        .ok_or(status::NO_MEMORY)
}

/// Whether RM still holds the root (`sysmem`: in system memory) as the page directory of a handle of space `id` or
/// of a channel on `gpu`.
fn rm_root_in_use(id: u64, gpu: u32, root: u64, sysmem: bool) -> bool {
    unsafe { rmapi_node::uvm_root_in_use(id, gpu, root, sysmem) }
}

fn retry_tree_removal(
    tree: &mut SysmemPageTree,
    pools: &mut SemaphorePoolTable,
) -> Result<(), NvStatus> {
    let gsp_backed = tree.gsp_backed;
    tree.retry_failed_removal(
        pools,
        |token| {
            let client = (token >> 32) as u32;
            let handle = token as u32;
            unsafe {
                let id = rmapi_node::uvm_rm_space_id(client, handle);
                let root = rmapi_node::vaspace_page_directory(client, handle);
                (root.is_some() || (id != 0 && gsp_backed)).then_some((id, root))
            }
        },
        |token| unsafe {
            rmapi_node::set_vaspace_page_directory(
                (token >> 32) as u32,
                token as u32,
                None,
                gsp_backed,
            )
        },
        rm_root_in_use,
        invalidate_semaphore_tlb,
    )
}

#[derive(Clone, Copy)]
struct SemaphoreMapping {
    pool: usize,
    ptes_cleared: bool,
}

struct SemPool {
    owner: usize,
    base: u64,
    tree_refs: usize,
    pages: KernelVec<*mut c_void>,
}

impl SemPool {
    const fn empty() -> Self {
        Self {
            owner: 0,
            base: 0,
            tree_refs: 0,
            pages: KernelVec::new(),
        }
    }

    fn free_pages(&mut self) {
        for &cpu in self.pages.iter() {
            unsafe { nv_rs_uvm_free_pt_page(cpu) };
        }
        self.pages.clear_and_free();
        self.owner = 0;
    }

    fn free_if_unmapped(&mut self) {
        if self.owner == KEPT_OWNER && self.tree_refs == 0 {
            self.free_pages();
        }
    }
}

struct SemaphorePoolTable {
    pools: KernelVec<SemPool>,
}

impl SemaphorePoolTable {
    const fn new() -> Self {
        Self {
            pools: KernelVec::new(),
        }
    }

    fn find_pool(&self, owner: usize, base: u64) -> Option<usize> {
        self.pools
            .iter()
            .position(|p| !p.pages.is_empty() && p.owner == owner && p.base == base)
    }

    fn alloc(&mut self, owner: usize, base: u64, length: u64) -> NvStatus {
        let count = (length / PAGE_4K) as usize;
        if count == 0 || count > u32::MAX as usize {
            return status::INVALID_ARGUMENT;
        }
        let Some(index) = self
            .pools
            .iter()
            .position(|p| p.pages.is_empty())
            .or_else(|| self.pools.push(SemPool::empty()))
        else {
            return status::NO_MEMORY;
        };
        let pool = &mut self.pools.as_mut_slice()[index];
        if !pool.pages.reserve(count) {
            return status::NO_MEMORY;
        }
        for _ in 0..count {
            let mut phys = 0u64;
            let mut cpu = ptr::null_mut();
            if unsafe { nv_rs_uvm_alloc_pt_page(&mut phys, &mut cpu) } != 0 {
                pool.free_pages();
                return status::NO_MEMORY;
            }
            let _ = pool.pages.push(cpu);
        }
        pool.owner = owner;
        pool.base = base;
        status::OK
    }

    fn release_pool(
        &mut self,
        index: usize,
        trees: &mut [SysmemPageTree],
        invalidate: impl Fn(u32, u64) -> Result<(), NvStatus>,
    ) -> Result<(), NvStatus> {
        let owner = self.pools.as_slice()[index].owner;
        let mut result = Ok(());
        for tree in trees
            .iter_mut()
            .filter(|tree| tree.active && tree.owner == owner)
        {
            let unmap = match tree.hold {
                TreeHold::PendingInvalidation if tree.semaphore_mapping_index(index).is_some() => {
                    tree.retry_detached_invalidation(self, &invalidate)
                }
                _ => tree.unmap_semaphore_pool(
                    index,
                    &mut self.pools.as_mut_slice()[index],
                    &invalidate,
                ),
            };
            if let Err(error) = unmap {
                result = Err(error);
            }
        }
        result?;
        let pool = &mut self.pools.as_mut_slice()[index];
        pool.owner = KEPT_OWNER;
        pool.free_if_unmapped();
        Ok(())
    }

    fn release_file_pools(&mut self, owner: usize) {
        for pool in self.pools.iter_mut().filter(|pool| pool.owner == owner) {
            pool.owner = KEPT_OWNER;
            pool.free_if_unmapped();
        }
    }
}

fn invalidate_semaphore_tlb(gpu_id: u32, root_phys: u64) -> Result<(), NvStatus> {
    unsafe { rmapi_node::flush_gpu_tlb_checked(gpu_id, root_phys) }
}

static mut SEM_POOLS: SemaphorePoolTable = SemaphorePoolTable::new();
static mut CURRENT_MMAP_VMA: *mut c_void = ptr::null_mut();
static mut CURRENT_UVM_FILE: usize = 0;

/// Writes up to `count` contiguous 4 KiB VRAM (local or peer) PTEs within a single 2 MiB PDE0
/// window using 64-entry DMA-batched `write64_batch` calls. Returns the exact number of 4 KiB
/// pages published (for rollback accounting on failure).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn map_vram_4k_run(
    tree: &mut SysmemPageTree,
    va: u64,
    phys: u64,
    count: usize,
    is_peer_vram: bool,
    pid: u8,
    prot: Protection,
    cached: bool,
    kind: u64,
) -> usize {
    if count == 0 || !tree.active {
        return 0;
    }
    let start_ip = usize::from(tree.indices(va).4);
    let count = count.min(512 - start_ip);
    let mut buf = mem::MaybeUninit::<[u64; 64]>::uninit();
    let base_ptr = buf.as_mut_ptr().cast::<u64>();
    let mut done = 0usize;
    while done < count {
        let n = (count - done).min(64);
        for i in 0..n {
            let p = phys + ((done + i) as u64) * PAGE_4K;
            let raw = if is_peer_vram {
                mmu_v2::make_pte_peer_4k_kind(p, pid, prot, cached, kind)
            } else {
                mmu_v2::make_pte_4k_kind(p, true, prot, cached, kind)
            };
            #[cfg(not(nv_rs_edu_guest))]
            let pte = if tree.ga10x_leaf {
                crate::gsp_route::ga10x_kind(raw, tree.v3)
            } else {
                raw
            };
            #[cfg(nv_rs_edu_guest)]
            let pte = raw;
            unsafe { ptr::write(base_ptr.add(i), pte) };
        }
        let vals = unsafe { slice::from_raw_parts(base_ptr.cast_const(), n) };
        if !tree.write_pte_4k_batch_converted(va + (done as u64) * PAGE_4K, vals) {
            return done;
        }
        done += n;
    }
    done
}

/// Fetches host page DMA addresses in up-to-64-page batches (clamped to the current 2 MiB PDE0
/// window), converts them in place to 4 KiB sysmem PTEs, and writes each batch with ONE
/// `nv_rs_uvm_write64_batch_for_dev` DMA sync. Reports exact `mapped_bytes` on failure for
/// checked rollback.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn map_external_sysmem_batched(
    tree: &mut SysmemPageTree,
    base: u64,
    length: u64,
    prot: Protection,
    cached: bool,
    kind: u64,
    mut page_dma_batch: impl FnMut(u64, &mut [u64]) -> bool,
) -> Result<(), ExternalHostMapFailure> {
    if !length.is_multiple_of(PAGE_4K)
        || !base.is_multiple_of(PAGE_4K)
        || base.checked_add(length).is_none()
    {
        return Err(ExternalHostMapFailure {
            status: status::INVALID_ARGUMENT,
            stage: c"host-align",
            mapped_bytes: 0,
        });
    }
    // Avoid lowering stack buffer initialization to a bulk `memset` libcall in the kernel object
    // (same kernel-object constraint as `va_space::map_external_host_pages`).
    let mut buf = [core::hint::black_box(0u64); 64];
    let mut done = 0u64;
    while done < length {
        let va = base + done;
        let page_in_pt = (va & (PAGE_2M - 1)) / PAGE_4K;
        let remain_in_window = 512 - page_in_pt;
        let remain_total = (length - done) / PAGE_4K;
        let count = remain_total.min(remain_in_window).min(buf.len() as u64) as usize;
        let batch = &mut buf[..count];
        if !page_dma_batch(done / PAGE_4K, batch) {
            return Err(ExternalHostMapFailure {
                status: status::INVALID_ARGUMENT,
                stage: c"host-dma",
                mapped_bytes: done,
            });
        }
        for slot in batch.iter_mut() {
            let raw = mmu_v2::make_pte_4k_kind(*slot, false, prot, cached, kind);
            #[cfg(not(nv_rs_edu_guest))]
            let pte = if tree.ga10x_leaf {
                crate::gsp_route::ga10x_kind(raw, tree.v3)
            } else {
                raw
            };
            #[cfg(nv_rs_edu_guest)]
            let pte = raw;
            *slot = pte;
        }
        if !tree.write_pte_4k_batch_converted(va, batch) {
            return Err(ExternalHostMapFailure {
                status: status::NO_MEMORY,
                stage: c"host-pte",
                mapped_bytes: done,
            });
        }
        done += (count as u64) * PAGE_4K;
    }
    Ok(())
}

/// Runs the final checked TLB invalidate for an external mapping, or rolls back
/// `[base, base + mapped_bytes)` with a checked rollback invalidate on any failure.
/// If the rollback invalidate also fails, marks `tree.tlb_rollback_pending` so
/// further GPU access is blocked until a checked invalidate completes.
fn finish_or_rollback_external_map_with(
    tree: &mut SysmemPageTree,
    base: u64,
    mapped_bytes: u64,
    map_err: Option<NvStatus>,
    mut flush: impl FnMut(&mut SysmemPageTree) -> Result<(), NvStatus>,
) -> NvStatus {
    let err = match map_err {
        Some(st) => st,
        None => match flush(tree) {
            Ok(()) => return status::OK,
            Err(st) => st,
        },
    };
    if mapped_bytes > 0 {
        tree.unmap_range(base, mapped_bytes);
        if flush(tree).is_err() {
            tree.tlb_rollback_pending = true;
        }
    }
    err
}

fn finish_or_rollback_external_map(
    tree: &mut SysmemPageTree,
    base: u64,
    mapped_bytes: u64,
    map_err: Option<NvStatus>,
) -> NvStatus {
    finish_or_rollback_external_map_with(tree, base, mapped_bytes, map_err, |t| {
        t.flush_tlb_checked()
    })
}

fn valid(file: *mut UvmFile) -> bool {
    !file.is_null() && (file as usize).is_multiple_of(mem::align_of::<UvmFile>())
}

/// Per-ioctl output shared with the C logging adapter. Stage is a static C string.
#[repr(C)]
#[derive(Default)]
pub struct ExternalMapDiagnostic {
    stage: *const c_char,
    gpu_minor: i32,
    mapped_bytes: u64,
}

/// Ownership and backing bounds for one external allocation. `map_external` and the
/// preflight before an overlapping map is removed both use this, so a rejected
/// object cannot drop the mapping that already covers the VA.
fn external_object_bounds(
    memory: &RmUserObject,
    length: u64,
    offset: u64,
) -> Result<rmapi_node::ExternalMemory, NvStatus> {
    let st = unsafe {
        rmapi_node::uvm_may_use_rm_object(memory.control_fd, memory.client, memory.object)
    };
    if st != status::OK {
        return Err(st);
    }
    let Some(backing) = (unsafe { rmapi_node::lookup_memory(memory.client, memory.object) }) else {
        return Err(status::INVALID_ARGUMENT);
    };
    if offset.checked_add(length).is_none_or(|end| end > backing.size) {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(backing)
}

/// Kernel UVM backend bridging `va_space::KernelFile` to the 5-level GV100 sysmem page tree
/// and the RM API node.
#[derive(Default)]
struct KernelUvmBackend {
    diagnostic: ExternalMapDiagnostic,
    releasing_file: bool,
}

impl Backend for KernelUvmBackend {
    fn retain_gpu(
        &mut self,
        uuid: &[u8; 16],
        rm: &RmUserObject,
    ) -> Result<Result<GpuProperties, NvStatus>, Unavailable> {
        if rm.control_fd >= 0 && rm.client != 0 && rm.object != 0 {
            let st =
                unsafe { rmapi_node::uvm_may_use_rm_object(rm.control_fd, rm.client, rm.object) };
            if st != status::OK {
                return Ok(Err(st));
            }
        }
        let Some((minor, _)) = (unsafe { rmapi_node::lookup_gpu_by_uuid(uuid) }) else {
            return Ok(Err(NvStatus(0x12))); // NV_ERR_GPU_UUID_NOT_FOUND
        };
        let arch = unsafe { rmapi_node::gpu_arch_of_minor(minor) };
        let implementation = unsafe { rmapi_node::gpu_impl_of_minor(minor) };
        Ok(Ok(GpuProperties::for_arch_impl(
            minor,
            *uuid,
            arch,
            implementation,
        )))
    }

    fn release_gpu(&mut self, _gpu: u8) -> Result<(), Unavailable> {
        Ok(())
    }

    fn create_gpu_va_space(
        &mut self,
        gpu: u8,
        rm: &RmUserObject,
    ) -> Result<Result<nv_rs_core::uvm::va_space::CreatedGpuVaSpace, NvStatus>, Unavailable> {
        let st = unsafe { rmapi_node::uvm_may_use_rm_object(rm.control_fd, rm.client, rm.object) };
        if st != status::OK {
            return Ok(Err(st));
        }
        let token = (u64::from(rm.client) << 32) | u64::from(rm.object);
        let gpu_id = unsafe { rmapi_node::gpu_id_of_minor(gpu) }.unwrap_or(0);
        // The RM VA space must be on this GPU (stock OTHER_DEVICE_FOUND)
        let st = unsafe { rmapi_node::uvm_space_on_gpu(rm.client, rm.object, gpu_id) };
        if st != status::OK {
            return Ok(Err(st));
        }
        Ok(alloc_tree(token, gpu_id))
    }

    fn set_page_directory(&mut self, gpu_va_space: u64) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if let Err(st) = tree.ensure_tlb_clean() {
            return Ok(st);
        }
        if tree.root_phys == 0 {
            return Ok(status::INVALID_STATE);
        }
        let client = (gpu_va_space >> 32) as u32;
        let handle = gpu_va_space as u32;
        let st = unsafe {
            rmapi_node::set_vaspace_page_directory_full(
                client,
                handle,
                Some(tree.root_phys),
                512,
                !tree.root_vid(),
            )
        };
        if st == status::OK {
            tree.pdb_detached = false;
            tree.quarantine_unset_pending = false;
        }
        Ok(st)
    }

    fn destroy_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        let client = (gpu_va_space >> 32) as u32;
        let handle = gpu_va_space as u32;
        let tree = find_tree_mut(gpu_va_space);
        let gsp_backed = tree.as_ref().is_some_and(|tree| tree.gsp_backed);
        let st =
            unsafe { rmapi_node::set_vaspace_page_directory(client, handle, None, gsp_backed) };
        if let Some(tree) = tree {
            let pools = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
            tree.finish_va_space_removal(
                st,
                pools,
                rm_root_in_use,
                invalidate_semaphore_tlb,
            );
            #[cfg(not(feature = "host"))]
            if tree.removal_pending() {
                crate::uvm_interface_ffi::queue_backing_reclaim();
            }
        }
        Ok(())
    }

    fn hold_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        // A channel with an unconfirmed stop may still reach this tree's semaphore pools.
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            if tree.hold == TreeHold::Normal {
                tree.hold = TreeHold::Unstopped;
            }
        }
        Ok(())
    }

    fn keep_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        // A channel in it was not confirmed stopped, so the GPU may still walk this tree and reach what it maps: no
        // UNSET, unmap or free, as for a failed UNSET above. Token 0 (no RM client handle is 0) keeps any later
        // lookup or `alloc_tree` from finding it again; `Kept` prevents changes to its mappings.
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            tree.token = 0;
            tree.hold = TreeHold::Kept;
            tree.quarantine_unset_pending = false;
        }
        Ok(())
    }

    fn external_map_table_full(&mut self, gpu: u8) {
        self.diagnostic = ExternalMapDiagnostic {
            stage: c"map-table".as_ptr(),
            gpu_minor: i32::from(gpu),
            mapped_bytes: 0,
        };
    }

    fn external_alloc_bounds(
        &mut self,
        _gpu_va_space: u64,
        memory: &RmUserObject,
        length: u64,
        offset: u64,
    ) -> Result<NvStatus, Unavailable> {
        Ok(match external_object_bounds(memory, length, offset) {
            Ok(_) => status::OK,
            Err(st) => st,
        })
    }

    fn map_external(
        &mut self,
        gpu_va_space: u64,
        memory: &RmUserObject,
        base: u64,
        length: u64,
        offset: u64,
        attributes: &MappingAttributes,
    ) -> Result<NvStatus, Unavailable> {
        let backing = match external_object_bounds(memory, length, offset) {
            Ok(info) => info,
            Err(st) => return Ok(st),
        };
        let is_video = backing.is_video;
        let mem_gpu_id = backing.gpu;
        let token_or_vram = backing.address;
        let obj_pte_kind = backing.pte_kind;
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if let Err(st) = tree.ensure_ready() {
            return Ok(st);
        }
        let is_peer_vram = is_video && tree.gpu_id != 0 && mem_gpu_id != tree.gpu_id;
        let (mut prot, mut cached) = match mmu_v2::external_mapping_attributes(
            attributes.mapping_type,
            attributes.caching_type,
            backing.device_read_only,
            backing.gpu_cacheable && !is_peer_vram,
        ) {
            Ok(attrs) => attrs,
            Err(st) => return Ok(st),
        };
        if is_peer_vram {
            // Peer VRAM (`NV_MMU_VER2_PTE_APERTURE_PEER_MEMORY`): always uncached in local L2 (`VOL=1`),
            // even if the caller passes `caching_type=2` (`ForceCached`).
            // Preserve `ReadWriteAtomic` (`ATOMIC_DISABLE=0`) over NVLink 2.0 peers (`uvm_volta_mmu.c:178-251`),
            // and downgrade to `ReadWrite` (`ATOMIC_DISABLE=1`) only for PCIe P2P peers.
            cached = false;
            let has_nvlink = unsafe {
                rmapi_node::nvlink_link_count(tree.gpu_id, mem_gpu_id) > 0
                    && rmapi_node::nvlink_link_count(mem_gpu_id, tree.gpu_id) > 0
            };
            prot = mmu_v2::peer_protection(prot, has_nvlink);
        }
        let kind = if is_peer_vram {
            mmu_v2::PTE_KIND_PITCH
        } else if attributes.format_type == 1 {
            mmu_v2::PTE_KIND_GENERIC_16BX2
        } else {
            u64::from(obj_pte_kind)
        };
        if is_video {
            if (base & (PAGE_4K - 1)) != 0
                || (offset & (PAGE_4K - 1)) != 0
                || (length & (PAGE_4K - 1)) != 0
            {
                return Ok(status::INVALID_ARGUMENT);
            }
            let mut peer_id: Option<u8> = None;
            // Preflight all segments before writing any PTE: reject unaligned segments and
            // resolve non-BAR1 peer-ID eligibility up front so a failing later segment cannot
            // leave an earlier BAR1/P2P prefix mapped on this GPU.
            let preflight = unsafe {
                rmapi_node::visit_video_range(
                    memory.client,
                    memory.object,
                    offset,
                    length,
                    |cur, seg_phys, seg_len| {
                        if (cur & (PAGE_4K - 1)) != 0
                            || (seg_phys & (PAGE_4K - 1)) != 0
                            || (seg_len & (PAGE_4K - 1)) != 0
                        {
                            return Err(status::INVALID_ARGUMENT);
                        }
                        if is_peer_vram {
                            #[cfg(not(nv_rs_edu_guest))]
                            if crate::gsp_route::ga10x_peer_bar1(
                                tree.gpu_id,
                                mem_gpu_id,
                                seg_phys,
                                seg_len,
                            )
                            .is_some()
                            {
                                return Ok(());
                            }
                            if peer_id.is_none() {
                                let Some(pid) =
                                    rmapi_node::ensure_p2p_peer_id(tree.gpu_id, mem_gpu_id)
                                else {
                                    return Err(status::INVALID_STATE);
                                };
                                peer_id = Some(pid);
                            }
                        }
                        Ok(())
                    },
                )
            };
            if let Err(st) = preflight {
                return Ok(st);
            }
            let mut mapped_bytes = 0u64;
            let map_res = unsafe {
                rmapi_node::visit_video_range(
                    memory.client,
                    memory.object,
                    offset,
                    length,
                    |cur, seg_phys, seg_len| {
                        // a peer pair with a GA10x GPU: the owner's video memory through its BAR1 window,
                        // system-memory PTEs (uncached, no atomics, pitch): a PCIe write to the peer's BAR; no mailbox
                        #[cfg(not(nv_rs_edu_guest))]
                        if is_peer_vram {
                            if let Some(bus) = crate::gsp_route::ga10x_peer_bar1(
                                tree.gpu_id,
                                mem_gpu_id,
                                seg_phys,
                                seg_len,
                            ) {
                                match map_peer_bar1(tree, base + cur, bus, seg_len, prot) {
                                    Ok(()) => {
                                        mapped_bytes = mapped_bytes.saturating_add(seg_len);
                                        return Ok(());
                                    }
                                    Err((prefix, st)) => {
                                        mapped_bytes = mapped_bytes.saturating_add(prefix);
                                        return Err(st);
                                    }
                                }
                            }
                        }
                        let pid = if is_peer_vram {
                            peer_id.ok_or(status::INVALID_STATE)?
                        } else {
                            0
                        };
                        let mut seg_off = 0u64;
                        while seg_off < seg_len {
                            let va = base + cur + seg_off;
                            let phys = seg_phys + seg_off;
                            if (va & (PAGE_2M - 1)) == 0
                                && (phys & (PAGE_2M - 1)) == 0
                                && (seg_len - seg_off) >= PAGE_2M
                            {
                                let pte = if is_peer_vram {
                                    mmu_v2::make_pte_peer_4k_kind(phys, pid, prot, cached, kind)
                                } else {
                                    mmu_v2::make_pte_4k_kind(phys, true, prot, cached, kind)
                                };
                                match tree.write_pte_2m(va, pte) {
                                    HugeMapResult::Mapped => {
                                        seg_off += PAGE_2M;
                                        mapped_bytes = mapped_bytes.saturating_add(PAGE_2M);
                                        continue;
                                    }
                                    HugeMapResult::NoMemory => return Err(status::NO_MEMORY),
                                    HugeMapResult::HasSubtable => {}
                                }
                            }
                            let remain_pages = (seg_len - seg_off) / PAGE_4K;
                            let page_in_pt = (va & (PAGE_2M - 1)) / PAGE_4K;
                            let n = (512 - page_in_pt).min(remain_pages) as usize;
                            let written = map_vram_4k_run(
                                tree,
                                va,
                                phys,
                                n,
                                is_peer_vram,
                                pid,
                                prot,
                                cached,
                                kind,
                            );
                            let chunk_bytes = (written as u64) * PAGE_4K;
                            seg_off += chunk_bytes;
                            mapped_bytes = mapped_bytes.saturating_add(chunk_bytes);
                            if written < n {
                                return Err(status::NO_MEMORY);
                            }
                        }
                        Ok(())
                    },
                )
            };
            return Ok(finish_or_rollback_external_map(
                tree,
                base,
                mapped_bytes,
                map_res.err(),
            ));
        }
        if (base & (PAGE_4K - 1)) != 0
            || (offset & (PAGE_4K - 1)) != 0
            || (length & (PAGE_4K - 1)) != 0
        {
            return Ok(status::INVALID_ARGUMENT);
        }
        let start_page = offset / PAGE_4K;
        let gpu_id = tree.gpu_id;
        let result =
            map_external_sysmem_batched(tree, base, length, prot, cached, kind, |start, out| {
                unsafe {
                    nv_rs_rmapi_os_page_dma_batch(
                        gpu_id,
                        token_or_vram,
                        start_page + start,
                        out.len() as u64,
                        out.as_mut_ptr(),
                    ) == 0
                }
            });
        match result {
            Ok(()) => {
                let st = finish_or_rollback_external_map(tree, base, length, None);
                if st != status::OK {
                    self.diagnostic = ExternalMapDiagnostic {
                        stage: c"tlb-flush".as_ptr(),
                        gpu_minor: unsafe { rmapi_node::lookup_gpu_by_uuid(&attributes.gpu_uuid) }
                            .map_or(-1, |(minor, _)| i32::from(minor)),
                        mapped_bytes: length,
                    };
                }
                Ok(st)
            }
            Err(failure) => {
                let _ = finish_or_rollback_external_map(
                    tree,
                    base,
                    failure.mapped_bytes,
                    Some(failure.status),
                );
                self.diagnostic = ExternalMapDiagnostic {
                    stage: failure.stage.as_ptr(),
                    gpu_minor: unsafe { rmapi_node::lookup_gpu_by_uuid(&attributes.gpu_uuid) }
                        .map_or(-1, |(minor, _)| i32::from(minor)),
                    mapped_bytes: failure.mapped_bytes,
                };
                Ok(failure.status)
            }
        }
    }

    fn unmap_external(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            tree.unmap_range(base, length);
            if let Err(st) = tree.flush_tlb_checked() {
                tree.tlb_rollback_pending = true;
                return Ok(st);
            }
        }
        Ok(status::OK)
    }

    fn pin_external(
        &mut self,
        client: u32,
        object: u32,
    ) -> Result<Result<u32, NvStatus>, Unavailable> {
        // Under the RM API node's lock, as `map_external` just checked the object.
        Ok(unsafe { rmapi_node::uvm_pin_memory(client, object) })
    }

    fn unpin_external(&mut self, pin: u32) -> Result<(), Unavailable> {
        unsafe { rmapi_node::uvm_unpin_memory(pin) };
        Ok(())
    }

    fn retain_channel(
        &mut self,
        _gpu_va_space: u64,
        _channel: &RmUserObject,
    ) -> Result<Result<ChannelInfo, NvStatus>, Unavailable> {
        Err(Unavailable("use retain_channel_into"))
    }

    fn retain_channel_into(
        &mut self,
        _gpu_va_space: u64,
        channel: &RmUserObject,
        out: &mut ChannelInfo,
    ) -> Result<NvStatus, Unavailable> {
        let st = unsafe {
            rmapi_node::uvm_may_use_rm_object(channel.control_fd, channel.client, channel.object)
        };
        if st != status::OK {
            return Ok(st);
        }
        // a GA10x channel lives in GSP-RM; its context buffers come from the kernel side (ga10x_objects.rs)
        #[cfg(not(nv_rs_edu_guest))]
        if crate::gsp_route::ga10x_retain_into(channel.client, channel.object, out) {
            return Ok(status::OK);
        }
        let (runlist_id, group_id, _chid, _inst_addr, ctx_vram, ctx_size) =
            match unsafe { rmapi_node::lookup_channel(channel.client, channel.object) } {
                Ok(found) => found,
                Err(st) => return Ok(st),
            };
        // channel_alloc already wrote the exact GV100 PDB words (0x200..0x20c, 0x298, 0x2a0..)
        // via channel_image::PdbWords using the PageDir committed in set_page_directory.
        out.token = (u64::from(channel.client) << 32) | u64::from(channel.object);
        out.runlist_id = runlist_id;
        out.tsg = Some(group_id);
        if runlist_id == 0 && ctx_vram != 0 && ctx_size != 0 {
            out.resources[0] = ChannelResource {
                id: 0,
                descriptor: ctx_vram,
                alignment: PAGE_4K,
                size: ctx_size,
                page_size: PAGE_4K,
            };
            out.resource_count = 1;
        } else {
            out.resource_count = 0;
        }
        Ok(status::OK)
    }

    #[inline(never)]
    fn map_channel_resource(
        &mut self,
        gpu_va_space: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::OK);
        };
        if let Err(st) = tree.ensure_ready() {
            return Ok(st);
        }
        if resource.descriptor == 0 || resource.size == 0 {
            return Ok(status::OK);
        }
        // bit 63 of a GA10x resource address marks system memory (the FECS event buffer)
        let (descriptor, video) = (
            resource.descriptor & !(1u64 << 63),
            resource.descriptor >> 63 == 0,
        );
        let pages = resource.size / PAGE_4K;
        for i in 0..pages {
            if !tree.write_pte_4k(
                va + i * PAGE_4K,
                mmu_v2::channel_resource_pte(resource.id, descriptor + i * PAGE_4K, video),
            ) {
                if i > 0 {
                    for j in 0..i {
                        tree.unmap_page_4k(va + j * PAGE_4K);
                    }
                    unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
                }
                return Ok(status::NO_MEMORY);
            }
        }
        if let Err(st) = tree.flush_tlb_checked() {
            return Ok(st);
        }
        Ok(status::OK)
    }

    fn unmap_channel_resource(
        &mut self,
        gpu_va_space: u64,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            for i in 0..(size / PAGE_4K) {
                tree.unmap_page_4k(va + i * PAGE_4K);
            }
        }
        Ok(())
    }

    fn bind_channel(
        &mut self,
        channel: u64,
        resources: &[(u32, u64)],
    ) -> Result<NvStatus, Unavailable> {
        let client = (channel >> 32) as u32;
        let handle = channel as u32;
        if let Ok(gpu_id) = unsafe { rmapi_node::channel_gpu_id(client, handle) }
            && let Some(tree) = find_tree_by_client_and_gpu_mut(client, gpu_id)
            && let Err(st) = tree.ensure_ready()
        {
            return Ok(st);
        }
        // GA10x: GSP-RM binds the buffers at UVM's VAs (PROMOTE_CTX); the mappings are in place
        #[cfg(not(nv_rs_edu_guest))]
        if let Some(st) = crate::gsp_route::ga10x_bind(client, handle, resources) {
            return Ok(NvStatus(st));
        }
        let gpu_id = match unsafe { rmapi_node::channel_gpu_id(client, handle) } {
            Ok(id) => id,
            Err(st) => return Ok(st),
        };
        if let Some(tree) = find_tree_by_client_and_gpu_mut(client, gpu_id) {
            // Map the 3 global GR circular buffers (BUNDLE_CB, PAGEPOOL, ATTRIBUTE_CB)
            // referenced by the saved golden context image once per V2 VA space, before
            // promoting the channel context so OOM leaves channel state untouched and
            // fails the current bind while preserving retry on a later bind.
            if !resources.is_empty() && !tree.globals_mapped {
                let globals = unsafe { rmapi_node::global_ctx_buffers_phys(gpu_id) };
                if !map_global_ctx_buffers(tree, &globals) {
                    unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
                    return Ok(status::NO_MEMORY);
                }
                tree.globals_mapped = true;
            }
        }
        let (st, gpu_id) = unsafe { rmapi_node::bind_channel_context(client, handle, resources) };
        if let Some(tree) = find_tree_by_client_and_gpu_mut(client, gpu_id) {
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(st)
    }

    fn stop_channel(&mut self, channel: u64, immediate: bool) -> Result<ChannelStop, Unavailable> {
        let client = (channel >> 32) as u32;
        let handle = channel as u32;
        Ok(unsafe { rmapi_node::stop_channel_context(client, handle, immediate) })
    }

    fn release_channel(&mut self, _channel: u64) -> Result<(), Unavailable> {
        Ok(())
    }

    #[inline(never)]
    fn semaphore_pool_alloc(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        if !eager_pages_admit_now(length) {
            return Ok(status::NO_MEMORY);
        }
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        Ok(table.alloc(owner, base, length))
    }

    fn semaphore_pool_map_kernel(&mut self, _base: u64, _gpu: u8) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }

    #[inline(never)]
    fn semaphore_pool_map_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
        protection: Protection,
        cached: bool,
    ) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        let Some(pool_idx) = table.find_pool(owner, base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if let Err(st) = tree.ensure_ready() {
            return Ok(st);
        }
        let Some(mapping_slot) = tree.semaphore_pool_slot(pool_idx) else {
            return Ok(status::NO_MEMORY);
        };
        let pool = &mut table.pools.as_mut_slice()[pool_idx];
        for index in 0..pool.pages.len() {
            let cpu = pool.pages.as_slice()[index];
            let va = base + index as u64 * PAGE_4K;
            let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
            if dma == 0 || !tree.map_page_4k(va, dma, false, protection, cached) {
                return Ok(status::NO_MEMORY);
            }
            tree.reference_semaphore_pool(mapping_slot, pool_idx, pool);
        }
        if let Err(st) = tree.flush_tlb_checked() {
            return Ok(st);
        }
        Ok(status::OK)
    }

    fn semaphore_pool_unmap_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
    ) -> Result<(), Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        if let Some(pool_idx) = table.find_pool(owner, base)
            && let Some(tree) = find_tree_mut(gpu_va_space)
        {
            let pool = &mut table.pools.as_mut_slice()[pool_idx];
            let _ = tree.unmap_semaphore_pool(pool_idx, pool, invalidate_semaphore_tlb);
        }
        Ok(())
    }

    fn semaphore_pool_map_cpu(&mut self, base: u64) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let vma = unsafe { *ptr::addr_of!(CURRENT_MMAP_VMA) };
        if vma.is_null() {
            return Ok(status::INVALID_STATE);
        }
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        let Some(pool_idx) = table.find_pool(owner, base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        for (index, &cpu) in table.pools.as_slice()[pool_idx].pages.iter().enumerate() {
            let va = base + index as u64 * PAGE_4K;
            if unsafe { nv_rs_uvm_insert_page(vma, va, cpu) } != 0 {
                return Ok(status::NO_MEMORY);
            }
        }
        Ok(status::OK)
    }

    fn semaphore_pool_free(&mut self, base: u64) -> Result<NvStatus, Unavailable> {
        if self.releasing_file {
            return Ok(status::OK);
        }
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        if let Some(pool_idx) = table.find_pool(owner, base) {
            let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
            if let Err(error) =
                table.release_pool(pool_idx, trees.as_mut_slice(), invalidate_semaphore_tlb)
            {
                return Ok(error);
            }
        }
        Ok(status::OK)
    }

    fn map_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if let Err(st) = tree.ensure_ready() {
            return Ok(st);
        }
        let pages = length / PAGE_4K;
        for i in 0..pages {
            if !tree.map_sked_reflected_4k(base + i * PAGE_4K) {
                if i > 0 {
                    for j in 0..i {
                        tree.unmap_page_4k(base + j * PAGE_4K);
                    }
                    if tree.flush_tlb_checked().is_err() {
                        tree.tlb_rollback_pending = true;
                    }
                }
                return Ok(status::NO_MEMORY);
            }
        }
        if let Err(st) = tree.flush_tlb_checked() {
            for i in 0..pages {
                tree.unmap_page_4k(base + i * PAGE_4K);
            }
            if tree.flush_tlb_checked().is_err() {
                tree.tlb_rollback_pending = true;
            }
            return Ok(st);
        }
        Ok(status::OK)
    }

    fn unmap_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            for i in 0..(length / PAGE_4K) {
                tree.unmap_page_4k(base + i * PAGE_4K);
            }
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(())
    }

    #[inline(never)]
    fn managed_map_cpu_gpu(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        if length == 0 || !length.is_multiple_of(PAGE_4K) || !eager_pages_admit_now(length) {
            return Ok(status::NO_MEMORY);
        }
        let page_count_u64 = length / PAGE_4K;
        if page_count_u64 > MAX_MANAGED_PAGES {
            return Ok(status::NO_MEMORY);
        }
        let Ok(pages) = usize::try_from(page_count_u64) else {
            return Ok(status::NO_MEMORY);
        };
        let Some(ptr_array_bytes) = pages.checked_mul(mem::size_of::<*mut c_void>()) else {
            return Ok(status::NO_MEMORY);
        };
        let vma = unsafe { *ptr::addr_of!(CURRENT_MMAP_VMA) };
        if vma.is_null() {
            return Ok(status::INVALID_STATE);
        }
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let on_demand = unsafe { rmapi_node::is_replayable_fault_buffer_enabled() };
        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        if !on_demand
            && trees
                .iter()
                .any(|tree| takes_owner_mappings(tree, owner) && tree.is_quarantined())
        {
            return Ok(status::BUSY_RETRY);
        }
        let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        let slot_idx = if let Some(idx) = table.iter().position(|e| !e.active && !e.pending_free) {
            idx
        } else {
            let Some(idx) = table.push(ManagedRange::empty()) else {
                return Ok(status::NO_MEMORY);
            };
            idx
        };
        let ptr_array = unsafe { nv_rs_uvm_kvzalloc(ptr_array_bytes).cast::<*mut c_void>() };
        if ptr_array.is_null() {
            return Ok(status::NO_MEMORY);
        }
        let mut allocated = 0usize;
        let mut failed = false;
        for i in 0..pages {
            if (i & 0x3ff) == 0x3ff {
                unsafe { nv_rs_uvm_cond_resched() };
            }
            let mut phys = 0u64;
            let mut cpu: *mut c_void = ptr::null_mut();
            if unsafe { nv_rs_uvm_alloc_pt_page(&mut phys, &mut cpu) } != 0 {
                failed = true;
                break;
            }
            unsafe { ptr::write(ptr_array.add(i), cpu) };
            allocated = i + 1;
            let va = base + (i as u64) * PAGE_4K;
            if unsafe { nv_rs_uvm_insert_page(vma, va, cpu) } != 0 {
                failed = true;
                break;
            }
            if !on_demand {
                for tree in trees.iter_mut() {
                    if takes_owner_mappings(tree, owner) {
                        let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
                        if dma == 0
                            || !tree.map_page_4k_in(
                                va,
                                dma,
                                Protection::ReadWriteAtomic,
                                false,
                                SplitTlb::TryLock,
                            )
                        {
                            failed = true;
                            break;
                        }
                    }
                }
            }
            if failed {
                break;
            }
        }
        if failed {
            for i in 0..allocated {
                if !on_demand {
                    for tree in trees.iter_mut() {
                        if takes_owner_mappings(tree, owner) {
                            tree.unmap_page_4k(base + (i as u64) * PAGE_4K);
                        }
                    }
                }
                let cpu = unsafe { ptr::read(ptr_array.add(i)) };
                if !cpu.is_null() {
                    unsafe { nv_rs_uvm_free_pt_page(cpu) };
                }
            }
            unsafe { nv_rs_uvm_kvfree(ptr_array.cast()) };
            if !on_demand {
                for tree in trees.iter() {
                    if takes_owner_mappings(tree, owner) {
                        if !unsafe {
                            rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys)
                        } {
                            TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
                        }
                    }
                }
            }
            return Ok(status::NO_MEMORY);
        }
        if !on_demand {
            for tree in trees.iter() {
                if takes_owner_mappings(tree, owner) {
                    if !unsafe { rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys) } {
                        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
                    }
                }
            }
        }
        table.as_mut_slice()[slot_idx] = ManagedRange {
            active: true,
            pending_free: false,
            owner,
            closed_owner: 0,
            base,
            pages: pages as u32,
            cpu_pages: ptr_array,
        };
        if on_demand {
            unsafe { nv_rs_uvm_fault_poll_start() };
        }
        Ok(status::OK)
    }

    fn managed_unmap(&mut self, base: u64) -> Result<(), Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        if let Some(slot) = table
            .iter_mut()
            .find(|e| e.active && e.owner == owner && e.base == base)
        {
            free_managed_range_slot(slot, false);
        }
        Ok(())
    }

    fn semaphore_pool_release(&mut self, addr: u64, payload: u32) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        for pool in table.pools.iter().filter(|pool| pool.owner == owner) {
            let Some(offset) = addr.checked_sub(pool.base) else {
                continue;
            };
            let page_offset = (offset % PAGE_4K) as u32;
            if page_offset <= PAGE_4K as u32 - 4
                && let Some(&cpu) = pool.pages.as_slice().get((offset / PAGE_4K) as usize)
            {
                unsafe { nv_rs_uvm_write32(cpu, page_offset, payload) };
                return Ok(status::OK);
            }
        }
        Ok(status::INVALID_ADDRESS)
    }

    #[inline(never)]
    fn managed_prefetch_gpu(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        if length == 0 {
            return Ok(status::OK);
        }
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if let Err(st) = tree.ensure_ready() {
            return Ok(st);
        }
        let table = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let tree_owner = tree.owner;
        if !length.is_multiple_of(PAGE_4K) {
            return Ok(status::INVALID_ADDRESS);
        }
        let pages = length / PAGE_4K;
        // A one-page request needs one range lookup and the same two DMA
        // translations as the general preflight/write path.
        if pages == 1 {
            let Some(range) = table.iter().find(|r| {
                r.active
                    && (tree_owner == 0 || r.owner == tree_owner)
                    && base >= r.base
                    && base < r.base.saturating_add(u64::from(r.pages) * PAGE_4K)
            }) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let page_idx = ((base - range.base) / PAGE_4K) as usize;
            if range.cpu_pages.is_null() || page_idx >= range.pages as usize {
                return Ok(status::INVALID_ADDRESS);
            }
            let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
            if cpu.is_null() || unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) } == 0 {
                return Ok(status::INVALID_ADDRESS);
            }
            let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
            let phys = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
            if !tree.map_page_4k(base, phys, false, Protection::ReadWriteAtomic, false) {
                return Ok(status::NO_MEMORY);
            }
            if let Err(st) = tree.flush_tlb_checked() {
                return Ok(st);
            }
            return Ok(status::OK);
        }
        let bounds = |r: &ManagedRange| {
            (r.active && (tree_owner == 0 || r.owner == tree_owner))
                .then(|| (r.base, r.base.saturating_add(u64::from(r.pages) * PAGE_4K)))
        };
        let mut cursor = RangeCursor::new(table.as_slice(), bounds);
        // Preflight range lookup and DMA translation before writing any PTE so
        // an invalid tail page never leaves a partial prefix mapped.
        for i in 0..pages {
            let Some(va) = i.checked_mul(PAGE_4K).and_then(|d| base.checked_add(d)) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let Some(range) = cursor.find(va) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let page_idx = ((va - range.base) / PAGE_4K) as usize;
            if range.cpu_pages.is_null() || page_idx >= range.pages as usize {
                return Ok(status::INVALID_ADDRESS);
            }
            let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
            if cpu.is_null() {
                return Ok(status::INVALID_ADDRESS);
            }
            let phys = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
            if phys == 0 {
                return Ok(status::INVALID_ADDRESS);
            }
        }
        for i in 0..pages {
            let va = base + i * PAGE_4K;
            let Some(range) = cursor.find(va) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let page_idx = ((va - range.base) / PAGE_4K) as usize;
            let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
            let phys = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
            if !tree.map_page_4k(va, phys, false, Protection::ReadWriteAtomic, false) {
                if i > 0 {
                    unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
                }
                return Ok(status::NO_MEMORY);
            }
        }
        if let Err(st) = tree.flush_tlb_checked() {
            return Ok(st);
        }
        Ok(status::OK)
    }

    fn external_map_rollback_pending(&self, gpu_va_space: u64) -> bool {
        find_tree(gpu_va_space).is_some_and(|tree| tree.tlb_rollback_pending)
    }

    fn flush_pending_external_rollback(
        &mut self,
        gpu_va_space: u64,
    ) -> Result<NvStatus, Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space)
            && let Err(st) = tree.ensure_ready()
        {
            return Ok(st);
        }
        Ok(status::OK)
    }

    fn quarantine_uninvalidated_va_space(
        &mut self,
        gpu_va_space: u64,
        unbind_pdb: bool,
    ) -> Result<QuarantineOutcome, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(QuarantineOutcome::Confirmed);
        };
        Ok(quarantine_tree_with(
            tree,
            unbind_pdb,
            |client, handle, gsp_backed| unsafe {
                rmapi_node::set_vaspace_page_directory(client, handle, None, gsp_backed)
            },
        ))
    }

    #[inline(never)]
    fn managed_unmap_gpu(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        if length == 0 {
            return Ok(());
        }
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            tree.unmap_range(base, length);
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ManagedRange {
    active: bool,
    pending_free: bool,
    owner: usize,
    closed_owner: u16,
    base: u64,
    pages: u32,
    cpu_pages: *mut *mut c_void,
}

impl ManagedRange {
    const fn empty() -> Self {
        Self {
            active: false,
            pending_free: false,
            owner: 0,
            closed_owner: 0,
            base: 0,
            pages: 0,
            cpu_pages: ptr::null_mut(),
        }
    }

    fn matches_tree(&self, tree: &SysmemPageTree) -> bool {
        if self.closed_owner != 0 {
            tree.closed_owner == self.closed_owner
        } else {
            self.owner == 0 || tree.owner == self.owner
        }
    }
}

static NEXT_CLOSED_OWNER: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(1);

fn next_closed_owner() -> u16 {
    loop {
        let id = NEXT_CLOSED_OWNER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

static mut MANAGED_RANGES: KernelVec<ManagedRange> = KernelVec::new();

/// Semaphore pools and managed ranges allocate all their kernel pages at once. Admit
/// `request` bytes only under the per-request cap and the host-RAM budget, counting the live
/// pools and ranges (pending frees still hold their pages). Callers hold the UVM lock.
#[inline(never)]
fn eager_pages_admit_now(request: u64) -> bool {
    let pools = unsafe { &*ptr::addr_of!(SEM_POOLS) };
    let ranges = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
    let mut in_use = 0u64;
    for p in pools.pools.iter().filter(|p| !p.pages.is_empty()) {
        in_use = in_use.saturating_add(p.pages.len() as u64 * PAGE_4K);
    }
    for r in ranges.iter().filter(|r| r.active || r.pending_free) {
        in_use = in_use.saturating_add(u64::from(r.pages) * PAGE_4K);
    }
    let budget = unsafe { nv_rs_uvm_eager_budget_bytes() };
    nv_rs_core::uvm::va_space::eager_pages_admit(in_use, request, budget)
}
static TLB_FLUSH_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// How many times [`nv_rs_uvm_drain_deferred_frees`] tells the deferred worker to come back
/// while a managed flush stays unconfirmed. The worker waits 100 ms between those
/// (`nv_rs_uvm_queue_backing_reclaim`). After 32 asks (~3.2 s) the next call returns false
/// and the worker stops. The pages stay pending until a later drain confirms the flush.
const MANAGED_FLUSH_WORKER_TRIES: u32 = 32;
static MANAGED_FLUSH_TRIES_LEFT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(MANAGED_FLUSH_WORKER_TRIES);

fn arm_managed_flush_worker() {
    MANAGED_FLUSH_TRIES_LEFT.store(
        MANAGED_FLUSH_WORKER_TRIES,
        core::sync::atomic::Ordering::Release,
    );
}

/// True when the worker should come back for an unconfirmed managed flush that still has a try left.
fn managed_flush_worker_retry() -> bool {
    if !TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire) {
        arm_managed_flush_worker();
        return false;
    }
    let left = MANAGED_FLUSH_TRIES_LEFT.load(core::sync::atomic::Ordering::Acquire);
    if left == 0 {
        return false;
    }
    MANAGED_FLUSH_TRIES_LEFT.store(left - 1, core::sync::atomic::Ordering::Release);
    true
}

fn free_managed_backing_pages(pages: usize, ptr_array: *mut *mut c_void) {
    if !ptr_array.is_null() {
        for i in 0..pages {
            let cpu = unsafe { ptr::read(ptr_array.add(i)) };
            if !cpu.is_null() {
                unsafe { nv_rs_uvm_free_pt_page(cpu) };
            }
        }
        unsafe { nv_rs_uvm_kvfree(ptr_array.cast()) };
    }
}

/// Flushes `tree`'s TLB before managed backing goes back to Linux. False: not confirmed
/// (`nv_rs_rmapi_lock` busy, a GA10x flush timed out, or this GPU has no flush that succeeded),
/// so the backing stays `pending_free` for the next drain.
fn managed_tlb_flushed(tree: &SysmemPageTree, rmapi_lock_held: bool) -> bool {
    #[cfg(test)]
    {
        if tests::REAL_GPU_TLB_FLUSH.with(core::cell::Cell::get) {
            // The drain holds the RM API lock. `flush_gpu_tlb_trylock` needs a host stub this
            // crate does not link, and the tests do not take that path.
            return unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        return tests::managed_tlb_flush(tree.gpu_id, rmapi_lock_held);
    }
    #[cfg(not(test))]
    unsafe {
        if rmapi_lock_held {
            rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys)
        } else {
            rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys)
        }
    }
}

fn drain_deferred_tlb_and_frees(rmapi_lock_held: bool) {
    let ranges = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
    let has_pending_free = ranges.iter().any(|s| s.pending_free);
    let tlb_pending = TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire);
    if !tlb_pending && !has_pending_free {
        return;
    }
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    // Flush each active tree at most once per drain pass and store per-tree completion on
    // the tree itself (unbounded tree count) so an unrelated GPU whose flush fails cannot
    // block another file's pending_free backing.
    let mut all_flushed = true;
    for tree in trees.iter_mut() {
        tree.drain_flush_failed = false;
        if !tree.active {
            continue;
        }
        let needed = tlb_pending || ranges.iter().any(|s| s.pending_free && s.matches_tree(tree));
        if !needed {
            continue;
        }
        if !managed_tlb_flushed(tree, rmapi_lock_held) {
            all_flushed = false;
            tree.drain_flush_failed = true;
        }
    }
    let mut any_pending_failed = false;
    if has_pending_free {
        for slot in ranges.iter_mut() {
            if !slot.pending_free {
                continue;
            }
            let owner_flushed = !trees
                .iter()
                .any(|tree| tree.active && slot.matches_tree(tree) && tree.drain_flush_failed);
            if owner_flushed {
                free_managed_backing_pages(slot.pages as usize, slot.cpu_pages);
                *slot = ManagedRange::empty();
            } else {
                any_pending_failed = true;
            }
        }
    }
    TLB_FLUSH_PENDING.store(
        !all_flushed || any_pending_failed,
        core::sync::atomic::Ordering::Release,
    );
}

fn free_managed_range_slot(slot: &mut ManagedRange, rmapi_lock_held: bool) {
    if !slot.active {
        return;
    }
    let owner = slot.owner;
    let pages = slot.pages as usize;
    let ptr_array = slot.cpu_pages;
    let base = slot.base;
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    let total_len = (pages as u64).saturating_mul(PAGE_4K);
    // 1. Unmap both 4 KiB and 2 MiB THP PDE0 entries before flushing TLB.
    for tree in trees.iter_mut() {
        if tree.active && tree.owner == owner {
            tree.unmap_range(base, total_len);
        }
    }
    // 2. Flush GPU TLBs before returning backing host pages to Linux.
    let mut all_flushed = true;
    for tree in trees.iter() {
        if tree.active && tree.owner == owner && !managed_tlb_flushed(tree, rmapi_lock_held) {
            all_flushed = false;
        }
    }
    // 3. Free backing host pages only after GPU TLB invalidation has completed.
    //    If trylock contended under mmap_lock or the flush timed out, keep ownership
    //    in-place in this slot (allocation-free) marked `pending_free` (preserving `slot.owner`
    //    so deferred drains only require this owner's trees to flush).
    if all_flushed || ptr_array.is_null() {
        free_managed_backing_pages(pages, ptr_array);
        *slot = ManagedRange::empty();
    } else {
        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
        slot.active = false;
        slot.pending_free = true;
        slot.base = 0;
        arm_managed_flush_worker();
        unsafe { nv_rs_uvm_schedule_deferred_drain() };
    }
}

fn free_managed_ranges_for_owner(owner: usize, rmapi_lock_held: bool) {
    let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
    for slot in table.iter_mut() {
        if slot.active && slot.owner == owner {
            free_managed_range_slot(slot, rmapi_lock_held);
        }
    }
}

/// On-demand `FaultPageMapper` bridging GV100 replayable MMU faults to `MANAGED_RANGES`
/// and active `PAGE_TREES`.
struct ManagedFaultMapper {
    faulting_gpu_id: u32,
}

impl FaultPageMapper for ManagedFaultMapper {
    fn set_faulting_gpu(&mut self, gpu_id: u32) {
        self.faulting_gpu_id = gpu_id;
    }

    fn map_fault_page(&mut self, fault: &CoalescedFault) -> FaultMapResult {
        let va = fault.page_va;
        let table = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let trees_ro = unsafe { &*ptr::addr_of!(PAGE_TREES) };
        // The owner of the faulting channel's page tree, from the fault's instance pointer.
        // Two processes may map managed memory at the same VA: the VA alone does not say whose.
        let gpu = self.faulting_gpu_id;
        let faulting_owner = if gpu == 0 {
            None
        } else {
            unsafe { rmapi_node::fault_space(gpu, fault.inst_ptr) }.and_then(|token| {
                trees_ro
                    .iter()
                    .find(|t| t.active && t.token == token && t.gpu_id == gpu)
                    .map(|t| t.owner)
                    .filter(|&owner| owner != 0)
            })
        };
        let candidates = table
            .iter()
            .filter(|r| {
                r.active
                    && va >= r.base
                    && va < r.base.saturating_add(u64::from(r.pages) * PAGE_4K)
                    && trees_ro.iter().any(|t| {
                        t.active
                            && (gpu == 0 || t.gpu_id == gpu)
                            && (r.owner == 0 || t.owner == 0 || t.owner == r.owner)
                    })
            })
            .map(|r| (r, r.owner));
        let Some(range) =
            nv_rs_core::uvm::replayable_faults::pick_fault_range(candidates, faulting_owner)
        else {
            return FaultMapResult::Cancel;
        };
        // Map only into the page trees of that owner.
        let tree_owner = faulting_owner.unwrap_or(range.owner);
        let page_idx = ((va - range.base) / PAGE_4K) as usize;
        if range.cpu_pages.is_null() || page_idx >= range.pages as usize {
            return FaultMapResult::Cancel;
        }
        let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
        if cpu.is_null() {
            return FaultMapResult::Cancel;
        }
        let aligned_va_opt =
            nv_rs_core::uvm::replayable_faults::coalesce_2m_pmd_base(va, range.base, range.pages);

        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let mut mapped_any = false;
        let mut mapped_faulting = false;
        let mut target_pdb = 0u64;
        let mut active_trees = 0u32;
        for tree in trees.iter_mut() {
            if !tree.active || tree.is_quarantined() {
                continue;
            }
            if self.faulting_gpu_id != 0 && tree.gpu_id != self.faulting_gpu_id {
                continue;
            }
            if tree_owner != 0 && tree.owner != 0 && tree.owner != tree_owner {
                continue;
            }
            {
                active_trees += 1;
                let is_faulting = self.faulting_gpu_id != 0 && tree.gpu_id == self.faulting_gpu_id;
                // Finding A (integrated / unified-memory THP preservation): if the
                // faulting VA lies inside a 2 MiB-aligned sub-range whose 512 backing
                // pages are DMA-contiguous and 2 MiB-aligned on this GPU, install a single
                // 2 MiB PDE0 entry instead of splitting into 512 x 4 KiB PTEs.
                if let Some(aligned_va) = aligned_va_opt {
                    let base_idx = ((aligned_va - range.base) / PAGE_4K) as usize;
                    let base_cpu = unsafe { ptr::read(range.cpu_pages.add(base_idx)) };
                    if !base_cpu.is_null() {
                        let base_dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, base_cpu) };
                        if base_dma != 0 && (base_dma & (PAGE_2M - 1)) == 0 {
                            let mut contiguous = true;
                            for i in 1..512usize {
                                let c = unsafe { ptr::read(range.cpu_pages.add(base_idx + i)) };
                                if c.is_null()
                                    || unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, c) }
                                        != base_dma + (i as u64) * PAGE_4K
                                {
                                    contiguous = false;
                                    break;
                                }
                            }
                            if contiguous {
                                let pte = mmu_v2::make_pte_4k_kind(
                                    base_dma,
                                    false,
                                    Protection::ReadWriteAtomic,
                                    false,
                                    mmu_v2::PTE_KIND_PITCH,
                                );
                                if tree.write_pte_2m(aligned_va, pte) == HugeMapResult::Mapped {
                                    mapped_any = true;
                                    if is_faulting {
                                        mapped_faulting = true;
                                    }
                                    target_pdb = tree.root_phys;
                                    continue;
                                }
                            }
                        }
                    }
                }
                let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
                if dma != 0
                    && tree.map_page_4k_in(
                        va,
                        dma,
                        Protection::ReadWriteAtomic,
                        false,
                        SplitTlb::Unavailable,
                    )
                {
                    mapped_any = true;
                    if is_faulting {
                        mapped_faulting = true;
                    }
                    target_pdb = tree.root_phys;
                }
            }
        }
        let ok = if self.faulting_gpu_id != 0 {
            mapped_faulting
        } else {
            mapped_any
        };
        if !ok {
            return FaultMapResult::Cancel;
        }
        let pdb_phys = if active_trees == 1 { target_pdb } else { 0 };
        FaultMapResult::Mapped { pdb_phys }
    }
}

/// Services pending GV100 replayable MMU faults under `nv_rs_uvm_lock`.
/// Returns the raw fault packet count serviced in this pass.
///
/// # Safety
/// Caller holds `nv_rs_uvm_lock`; `pages_mapped_out` and `replays_out` are optional writable pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_service_replayable_faults(
    pages_mapped_out: *mut u32,
    replays_out: *mut u32,
    cancelled_gpu_id_out: *mut u32,
    cancelled_inst_ptr_out: *mut u64,
    cancelled_va_out: *mut u64,
) -> u32 {
    unsafe {
        if !cancelled_gpu_id_out.is_null() {
            ptr::write(cancelled_gpu_id_out, 0);
        }
        if !cancelled_inst_ptr_out.is_null() {
            ptr::write(cancelled_inst_ptr_out, 0);
        }
        if !cancelled_va_out.is_null() {
            ptr::write(cancelled_va_out, 0);
        }
        let mut mapper = ManagedFaultMapper { faulting_gpu_id: 0 };
        let serviced = with_rmapi_lock(|| rmapi_node::service_replayable_faults(&mut mapper));
        if let Some((summary, cancelled_gpu_id)) = serviced {
            if !pages_mapped_out.is_null() {
                ptr::write(pages_mapped_out, summary.pages_mapped);
            }
            if !replays_out.is_null() {
                ptr::write(
                    replays_out,
                    u32::from(
                        summary.replay_issued
                            != nv_rs_core::uvm::replayable_faults::ReplayType::None,
                    ),
                );
            }
            if let Some(fatal) = summary.first_cancelled {
                if !cancelled_gpu_id_out.is_null() {
                    ptr::write(cancelled_gpu_id_out, cancelled_gpu_id);
                }
                if !cancelled_inst_ptr_out.is_null() {
                    ptr::write(cancelled_inst_ptr_out, fatal.inst_ptr);
                }
                if !cancelled_va_out.is_null() {
                    ptr::write(cancelled_va_out, fatal.page_va);
                }
            }
            summary.raw_fetched
        } else {
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_rs_uvm_file_size() -> usize {
    mem::size_of::<UvmFile>()
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_rs_uvm_file_align() -> usize {
    mem::align_of::<UvmFile>()
}

/// # Safety
/// `file` is exclusive writable storage of `nv_rs_uvm_file_size()` bytes; caller holds
/// `nv_rs_rmapi_node_lock()` so the process's negotiated RM version can be latched once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_init(file: *mut UvmFile) -> i32 {
    unsafe {
        if !valid(file) {
            return EINVAL;
        }
        let src = ptr::addr_of!(EMPTY).cast::<mem::MaybeUninit<u8>>();
        let dst = file.cast::<mem::MaybeUninit<u8>>();
        for i in 0..mem::size_of::<UvmFile>() {
            ptr::write_volatile(dst.add(i), ptr::read_volatile(src.add(i)));
        }
        #[cfg(not(nv_rs_edu_guest))]
        let pid = {
            unsafe extern "C" {
                fn nv_rs_os_tgid() -> u32;
            }
            nv_rs_os_tgid()
        };
        #[cfg(nv_rs_edu_guest)]
        let pid = 0u32;
        let negotiated_major = crate::rmapi_node::negotiated_major_for_pid(pid);
        // R595+ (595.112.07) and R615+ both use the shortened UVM_FREE (16 B)
        // and UVM_UNREGISTER_CHANNEL (12 B) layouts.
        if negotiated_major.is_some_and(|m| m >= 590) {
            (*file).set_r615_uvm_free(true);
        }
        // UVM_INIT_FLAGS_MASK has a later cutover: 0x3 through 595.112.13, 0x7 from
        // 610.43.02 (uvm_types.h); see ioctl::init_flags_mask_for_rm_major.
        (*file).latch_init_flags_mask(negotiated_major);
        0
    }
}

/// Per-file [`nv_rs_uvm_route_size`] honoring the file's latched `UVM_FREE` layout (#849).
///
/// # Safety
/// `file` was initialized by `nv_rs_uvm_file_init`; `size` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_route_size(
    file: *const UvmFile,
    command: u32,
    size: *mut usize,
) -> i32 {
    unsafe {
        if file.is_null() || size.is_null() {
            return EINVAL;
        }
        if command == ioctl::UVM_DEINITIALIZE {
            ptr::write(size, 0);
            return 1;
        }
        match ioctl::route_for_file((*file).r615_uvm_free(), command) {
            Some(route) => {
                ptr::write(size, route.size);
                0
            }
            None => ENOSYS,
        }
    }
}

/// Per-file [`nv_rs_uvm_route_status_offset`] honoring the file's latched `UVM_FREE` layout (#849).
///
/// # Safety
/// `file` was initialized by `nv_rs_uvm_file_init`; `offset` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_route_status_offset(
    file: *const UvmFile,
    command: u32,
    offset: *mut usize,
) -> i32 {
    unsafe {
        if file.is_null() || offset.is_null() {
            return EINVAL;
        }
        match ioctl::route_for_file((*file).r615_uvm_free(), command) {
            Some(route) => {
                ptr::write(offset, route.status);
                0
            }
            None => ENOSYS,
        }
    }
}

/// Returns 0 and writes `size` for a known UVM ioctl, 1 for `UVM_DEINITIALIZE` (no copy),
/// or `-ENOSYS` for an unknown command.
///
/// # Safety
/// `size` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_route_size(command: u32, size: *mut usize) -> i32 {
    unsafe {
        if size.is_null() {
            return EINVAL;
        }
        if command == ioctl::UVM_DEINITIALIZE {
            ptr::write(size, 0);
            return 1;
        }
        match ioctl::route_active(command) {
            Some(route) => {
                ptr::write(size, route.size);
                0
            }
            None => ENOSYS,
        }
    }
}

/// # Safety
/// `file` was initialized; `block` holds `length` bytes; `mm_other` is either null or
/// another initialized `UvmFile` distinct from `file`. `diagnostic` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_ioctl(
    file: *mut UvmFile,
    command: u32,
    block: *mut u8,
    length: usize,
    mm_same: bool,
    mm_other: *mut UvmFile,
    diagnostic: *mut ExternalMapDiagnostic,
) -> i32 {
    unsafe {
        if !valid(file) || (block.is_null() && length != 0) {
            return EINVAL;
        }
        drain_deferred_tlb_and_frees(true);
        let slice = if length == 0 {
            &mut []
        } else {
            slice::from_raw_parts_mut(block, length)
        };
        let other = if !mm_other.is_null() && valid(mm_other) && mm_other != file {
            Some(&mut *mm_other)
        } else {
            None
        };
        let mut backend = KernelUvmBackend::default();
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let rc = with_rmapi_lock(|| {
            match (&mut *file).ioctl(
                &Environment::PROPRIETARY_BUILD,
                &mut backend,
                command,
                slice,
                mm_same,
                other,
            ) {
                Ok(rc) => rc,
                Err(_) => EOPNOTSUPP,
            }
        });
        ptr::write(diagnostic, backend.diagnostic);
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
        rc
    }
}

/// nvidia_rs dma-buf export by GPU virtual address: the RM memory object of `[va, va + len)` in this UVM file's
/// VA space. 0 and the outputs written, or -ENOENT when no external mapping covers the range.
///
/// # Safety
/// `file` was initialized; the outputs are writable; the caller holds the UVM lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_external_object(
    file: *mut UvmFile,
    va: u64,
    len: u64,
    client: *mut u32,
    object: *mut u32,
    offset: *mut u64,
) -> i32 {
    unsafe {
        if !valid(file) || client.is_null() || object.is_null() || offset.is_null() {
            return EINVAL;
        }
        match (&*file).external_object(va, len) {
            Some((c, o, off)) => {
                ptr::write(client, c);
                ptr::write(object, o);
                ptr::write(offset, off);
                0
            }
            None => -2, // ENOENT
        }
    }
}

/// # Safety
/// `offset` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_route_status_offset(command: u32, offset: *mut usize) -> i32 {
    unsafe {
        if offset.is_null() {
            return EINVAL;
        }
        match ioctl::route_active(command) {
            Some(route) => {
                ptr::write(offset, route.status);
                0
            }
            None => ENOSYS,
        }
    }
}

/// # Safety
/// `file` was initialized; `vma` is the kernel `struct vm_area_struct *`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_mmap(
    file: *mut UvmFile,
    vma: *mut c_void,
    start: u64,
    end: u64,
    offset: u64,
    shared_rw: bool,
    same_mm: bool,
) -> i32 {
    unsafe {
        if !valid(file) || vma.is_null() {
            return EINVAL;
        }
        *ptr::addr_of_mut!(CURRENT_MMAP_VMA) = vma;
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let mut backend = KernelUvmBackend::default();
        let desc = Vma {
            start,
            end,
            offset,
            shared_rw,
            same_mm,
        };
        let rc = match (&mut *file).mmap(&Environment::PROPRIETARY_BUILD, &mut backend, &desc) {
            Ok(rc) => rc,
            Err(_) => EOPNOTSUPP,
        };
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
        *ptr::addr_of_mut!(CURRENT_MMAP_VMA) = ptr::null_mut();
        rc
    }
}

/// # Safety
/// `file` was initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_vma_closed(file: *mut UvmFile, start: u64) {
    unsafe {
        if !valid(file) {
            return;
        }
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let mut backend = KernelUvmBackend::default();
        (&mut *file).vma_closed(&mut backend, start);
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
    }
}

/// # Safety
/// `file` was initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_release(file: *mut UvmFile) {
    unsafe {
        if !valid(file) {
            return;
        }
        with_rmapi_lock(|| release_file(file));
    }
}

/// [`nv_rs_uvm_file_release`] under [`with_rmapi_lock`].
unsafe fn release_file(file: *mut UvmFile) {
    unsafe {
        let owner = file as usize;
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = owner;
        let mut backend = KernelUvmBackend {
            releasing_file: true,
            ..KernelUvmBackend::default()
        };
        let _ = (&mut *file).release(&mut backend);
        let pools = &mut *ptr::addr_of_mut!(SEM_POOLS);
        // Managed pages go only once unmapped from every tree of the file.
        free_managed_ranges_for_owner(owner, true);
        let closed_id = next_closed_owner();
        let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
        let mut pending = false;
        for tree in trees
            .iter_mut()
            .filter(|tree| tree.active && tree.owner == owner)
        {
            pending |= tree.close_owner(pools, invalidate_semaphore_tlb);
            if tree.active {
                tree.closed_owner = closed_id;
            }
        }
        // Pending managed ranges follow their trees with this closed file's distinct
        // retirement identity so deferred drains require confirmed flushes only from
        // this file's kept trees (never unrelated closed files).
        for slot in (*ptr::addr_of_mut!(MANAGED_RANGES)).iter_mut() {
            if slot.pending_free && slot.owner == owner {
                slot.owner = KEPT_OWNER;
                slot.closed_owner = closed_id;
            }
        }
        pools.release_file_pools(owner);
        #[cfg(not(feature = "host"))]
        if pending {
            crate::uvm_interface_ffi::queue_backing_reclaim();
        }
        #[cfg(feature = "host")]
        let _ = pending;
        drain_deferred_tlb_and_frees(true);
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
    }
}

/// Drains deferred GPU TLB flushes and page frees. True when the deferred worker should run
/// again: a page-tree removal is still pending, or a managed flush is unconfirmed and the worker
/// has not used its [`MANAGED_FLUSH_WORKER_TRIES`] reschedules.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_node_lock` followed by `nv_rs_uvm_lock`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_drain_deferred_frees() -> bool {
    unsafe {
        with_rmapi_lock(|| {
            drain_deferred_tlb_and_frees(true);
            // Tree removal has to run on this pass even when the flush asks for another one.
            let flush_retry = managed_flush_worker_retry();
            let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
            let mut pending_unset = false;
            for tree in trees.iter_mut() {
                if !retry_live_quarantine_unset(tree, |client, handle, gsp_backed| {
                    rmapi_node::set_vaspace_page_directory(client, handle, None, gsp_backed)
                }) {
                    pending_unset = true;
                }
            }
            let pools = &mut *ptr::addr_of_mut!(SEM_POOLS);
            let cursor = &mut *ptr::addr_of_mut!(PENDING_TREE_RETRY_CURSOR);
            let active_before = trees.iter().filter(|t| t.active).count();
            let removal_pending =
                retry_pending_tree_removals(trees.as_mut_slice(), pools, cursor, retry_tree_removal);
            if trees.iter().filter(|t| t.active).count() < active_before {
                // Retiring a blocking tree can unblock pending managed backing even when
                // the managed flush retry budget was exhausted on the first pass above.
                drain_deferred_tlb_and_frees(true);
            }
            removal_pending || pending_unset || flush_retry
        })
    }
}

/// Retries one deferred quarantine `UNSET` on a still-live registered tree (`token != 0`).
/// Returns `true` if no further retry is needed, `false` if `UNSET` remains unconfirmed.
fn retry_live_quarantine_unset(
    tree: &mut SysmemPageTree,
    unset: impl FnOnce(u32, u32, bool) -> NvStatus,
) -> bool {
    if !tree.active
        || !tree.quarantine_unset_pending
        || tree.pdb_detached
        || tree.token == 0
        || !tree.hold.takes_new_mappings()
    {
        return true;
    }
    let client = (tree.token >> 32) as u32;
    let handle = tree.token as u32;
    if unset(client, handle, tree.gsp_backed) == status::OK {
        tree.pdb_detached = true;
        tree.quarantine_unset_pending = false;
        true
    } else {
        false
    }
}

fn quarantine_tree_with(
    tree: &mut SysmemPageTree,
    unbind_pdb: bool,
    unset: impl FnOnce(u32, u32, bool) -> NvStatus,
) -> QuarantineOutcome {
    tree.tlb_rollback_pending = true;
    if !unbind_pdb {
        if tree.hold == TreeHold::Normal {
            tree.hold = TreeHold::Unstopped;
        }
        return QuarantineOutcome::Confirmed;
    }
    let client = (tree.token >> 32) as u32;
    let handle = tree.token as u32;
    if unset(client, handle, tree.gsp_backed) == status::OK {
        tree.pdb_detached = true;
        tree.quarantine_unset_pending = false;
        QuarantineOutcome::Confirmed
    } else {
        tree.quarantine_unset_pending = true;
        if tree.hold == TreeHold::Normal {
            tree.hold = TreeHold::Unstopped;
        }
        #[cfg(not(feature = "host"))]
        crate::uvm_interface_ffi::queue_backing_reclaim();
        QuarantineOutcome::UnconfirmedUnset
    }
}

fn retry_pending_tree_removals(
    trees: &mut [SysmemPageTree],
    pools: &mut SemaphorePoolTable,
    cursor: &mut usize,
    mut retry: impl FnMut(&mut SysmemPageTree, &mut SemaphorePoolTable) -> Result<(), NvStatus>,
) -> bool {
    let mut pending = false;
    let mut remaining = PENDING_TREE_RETRY_BATCH;
    for index in (*cursor..trees.len()).chain(0..*cursor) {
        let tree = &mut trees[index];
        if !tree.active || !tree.removal_pending() {
            continue;
        }
        if remaining == 0 {
            *cursor = index;
            return true;
        }
        remaining -= 1;
        pending |= retry(tree, pools).is_err();
    }
    pending
}

/// # Safety
/// The PCI device has drained or disconnected. Caller holds the UVM lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_retire_gpu_page_trees(dev: *mut c_void) {
    unsafe {
        let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
        let pools = &mut *ptr::addr_of_mut!(SEM_POOLS);
        retire_page_trees(trees.as_mut_slice(), pools, |tree| tree.dev == dev);
    }
}

/// The kernel-side video memory of `gpu_id` goes (GA10x `end`): every tree with tables in it stops writing,
/// freeing and mapping them, so no later write lands in a page a new allocator handed out, and maps fail. Stock does not
/// move page tables on suspend because RM keeps video memory (580.178.04 uvm_global.c:272-408); here GSP-RM boots cold
/// with a new allocator, so the tree takes stock's lost-GPU path: leave the tables in place (uvm_mmu.c:1205-1216) and
/// fail what comes after.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_node_lock` and then `nv_rs_uvm_lock` (`nv_rs_uvm_vid_area_ending`), before the
/// allocator and its BAR1 window go.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_vid_area_lost(gpu_id: u32) {
    unsafe { lose_vid_area((*ptr::addr_of_mut!(PAGE_TREES)).as_mut_slice(), gpu_id) }
}

fn lose_vid_area(trees: &mut [SysmemPageTree], gpu_id: u32) {
    for tree in trees.iter_mut().filter(|tree| tree.active && tree.gpu_id == gpu_id && tree.vid.is_some()) {
        tree.vid = None;
        tree.vid_lost = true;
        #[cfg(not(nv_rs_edu_guest))]
        crate::ga10x_gsp::note(
            ptr::null_mut(),
            b"UVM page tables lost with the GPU's video memory (gpu, root)\0",
            u64::from(gpu_id),
            tree.root_phys,
            0,
            0,
        );
    }
}

/// Releases all dynamically allocated UVM kernel slabs on module unload.
///
/// # Safety
/// Caller holds `nv_rs_rm_api_lock`, `nv_rs_rmapi_node_lock` and `nv_rs_uvm_lock`
/// in that order after joining PCI retirement and stopping UVM fault polling.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_node_cleanup() {
    unsafe { with_rmapi_lock(|| cleanup()) }
}

/// [`nv_rs_uvm_node_cleanup`] under [`with_rmapi_lock`].
unsafe fn cleanup() {
    unsafe {
        crate::uvm_interface_ffi::clear_iface_storage();
        let ranges = &mut *ptr::addr_of_mut!(MANAGED_RANGES);
        for slot in ranges.iter_mut() {
            free_managed_range_slot(slot, true);
        }
        drain_deferred_tlb_and_frees(true);
        ranges.clear_and_free();

        let pools = &mut *ptr::addr_of_mut!(SEM_POOLS);
        let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
        retire_page_trees(trees.as_mut_slice(), pools, |_| true);
        for pool in pools.pools.iter_mut() {
            pool.free_pages();
        }
        pools.pools.clear_and_free();
        trees.clear_and_free();
        *ptr::addr_of_mut!(PENDING_TREE_RETRY_CURSOR) = 0;
    }
}

fn retire_page_trees(
    trees: &mut [SysmemPageTree],
    pools: &mut SemaphorePoolTable,
    can_retire: impl Fn(&SysmemPageTree) -> bool,
) {
    for tree in trees
        .iter_mut()
        .filter(|tree| tree.active && can_retire(tree))
    {
        tree.destroy(pools);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_reference(pools: &mut SemaphorePoolTable, index: usize, tree: &mut SysmemPageTree) {
        let slot = tree.semaphore_pool_slot(index).unwrap();
        tree.reference_semaphore_pool(slot, index, &mut pools.pools.as_mut_slice()[index]);
    }

    fn retry_pending_invalidations(
        trees: &mut [SysmemPageTree],
        pools: &mut SemaphorePoolTable,
        cursor: &mut usize,
        mut invalidate: impl FnMut(u32, u64) -> Result<(), NvStatus>,
    ) -> bool {
        retry_pending_tree_removals(trees, pools, cursor, |tree, pools| {
            tree.retry_detached_invalidation(pools, &mut invalidate)
        })
    }

    fn read_pte(tree: &SysmemPageTree, va: u64) -> u64 {
        let (i3, i2, i1, i0, ip) = tree.indices(va);
        let root = tree.pde3(va).unwrap();
        let pt = [i3, i2, i1, i0]
            .into_iter()
            .fold(root, |parent, slot| tree.find_child(parent, slot).unwrap());
        let page = tree.pages.as_slice()[pt];
        unsafe { *page.cpu.cast::<u64>().add(usize::from(ip)) }
    }

    #[test]
    fn failed_semaphore_invalidation_keeps_backing_and_retry_only_invalidates() {
        let base = PAGE_4K;
        let mut pools = SemaphorePoolTable::new();
        assert_eq!(pools.alloc(1, base, PAGE_4K), status::OK);
        let index = pools.find_pool(1, base).unwrap();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));
        assert!(tree.write_pte_4k(base, 1));
        add_reference(&mut pools, index, &mut tree);
        let trees = slice::from_mut(&mut tree);
        assert_eq!(
            pools.release_pool(index, trees, |_, _| Err(status::BUSY_RETRY)),
            Err(status::BUSY_RETRY)
        );
        assert_eq!(pools.find_pool(1, base), Some(index));
        assert_eq!(pools.pools.as_slice()[index].tree_refs, 1);
        assert_eq!(read_pte(&trees[0], base), 0);

        assert!(trees[0].write_pte_4k(base, 3));
        assert_eq!(pools.release_pool(index, trees, |_, _| Ok(())), Ok(()));
        assert!(pools.pools.as_slice()[index].pages.is_empty());
        assert_eq!(pools.pools.as_slice()[index].tree_refs, 0);
        assert_eq!(read_pte(&trees[0], base), 3);
        trees[0].destroy(&mut pools);
        pools.pools.clear_and_free();
    }

    #[test]
    fn failed_unset_retires_only_its_own_root_before_reuse() {
        use nv_rs_core::rmapi::status::TIMEOUT;

        for replaced in [false, true] {
            let mut pools = SemaphorePoolTable::new();
            assert_eq!(pools.alloc(1, PAGE_4K, PAGE_4K), status::OK);
            let index = pools.find_pool(1, PAGE_4K).unwrap();
            let mut tree = SysmemPageTree::new();
            tree.active = true;
            tree.owner = 1;
            tree.token = 0x100_0000_0001;
            tree.rm_space_id = 9;
            tree.gpu_id = 3;
            tree.root_phys = 0x8000;
            assert_eq!(tree.alloc_page(0), Some(0));
            add_reference(&mut pools, index, &mut tree);

            tree.finish_va_space_removal(status::BUSY_RETRY, &mut pools, |_, _, _, _| unreachable!(), |_, _| unreachable!());
            assert_eq!(tree.token, 0x100_0000_0001);
            assert_eq!(tree.hold, TreeHold::PendingUnset);
            assert!(!takes_owner_mappings(&tree, 1));

            if replaced {
                assert!(tree.close_owner(&mut pools, |_, _| unreachable!()));
                pools.release_file_pools(1);
                assert_eq!(tree.token, 0x100_0000_0001);
            }
            let current = |_| {
                Some((
                    9,
                    Some(PageDir {
                        address: if replaced { 0x9000 } else { 0x8000 },
                        entries: 512,
                        sysmem: true,
                    }),
                ))
            };
            let mut unsets = 0;
            assert_eq!(
                tree.retry_failed_removal(
                    &mut pools,
                    current,
                    |_| {
                        unsets += 1;
                        status::BUSY_RETRY
                    },
                    |space, gpu, root, sysmem| {
                        assert_eq!((space, gpu, root, sysmem), (9, 3, 0x8000, true));
                        true
                    },
                    |_, _| unreachable!(),
                ),
                Err(status::BUSY_RETRY),
            );
            assert_eq!(tree.hold, TreeHold::PendingUnset);
            assert_eq!(pools.pools.as_slice()[index].tree_refs, 1);
            assert_eq!(
                tree.retry_failed_removal(
                    &mut pools,
                    current,
                    |_| {
                        unsets += 1;
                        status::OK
                    },
                    |space, gpu, root, sysmem| {
                        assert_eq!((space, gpu, root, sysmem), (9, 3, 0x8000, true));
                        false
                    },
                    |gpu, root| {
                        assert_eq!((gpu, root), (3, 0x8000));
                        Err(TIMEOUT)
                    },
                ),
                Err(TIMEOUT),
            );
            assert_eq!(unsets, usize::from(!replaced) * 2);
            assert_eq!(tree.token, 0x100_0000_0001);
            assert_eq!(pools.pools.as_slice()[index].tree_refs, 1);
            assert_eq!(
                tree.retry_failed_removal(
                    &mut pools, |_| unreachable!(), |_| unreachable!(), |_, _, _, _| unreachable!(), |_, _| Ok(()),
                ),
                Ok(()),
            );
            assert!(!tree.active);
            assert_eq!(pools.pools.as_slice()[index].tree_refs, 0);
            assert_eq!(
                pools.release_pool(index, &mut [], |_, _| unreachable!()),
                Ok(())
            );
            pools.pools.clear_and_free();
        }
    }

    #[test]
    fn failed_invalidation_keeps_page_tables_without_semaphore_pools() {
        use nv_rs_core::rmapi::status::TIMEOUT;

        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.token = 1;
        tree.rm_space_id = 9;
        tree.gpu_id = 3;
        assert_eq!(tree.alloc_page(0), Some(0));
        tree.root_phys = tree.pages.as_slice()[0].phys;
        let root = tree.root_phys;
        let invalidate = |gpu, address| {
            assert_eq!((gpu, address), (3, root));
            Err(TIMEOUT)
        };

        tree.finish_va_space_removal(status::OK, &mut pools, |_, _, _, _| false, invalidate);
        assert_eq!(tree.hold, TreeHold::PendingInvalidation);
        assert_eq!(
            tree.retry_detached_invalidation(&mut pools, invalidate),
            Err(TIMEOUT)
        );
        assert!(tree.active);
        assert_eq!(tree.pages.len(), 1);
        assert_eq!(
            tree.retry_detached_invalidation(&mut pools, |gpu, address| {
                assert_eq!((gpu, address), (3, root));
                Ok(())
            }),
            Ok(())
        );
        assert!(!tree.active);
        assert!(tree.pages.is_empty());
    }

    #[test]
    fn pending_ga10x_unset_requires_confirmation_without_a_local_directory() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.token = 1;
        tree.rm_space_id = 9;
        tree.gpu_id = 3;
        assert_eq!(tree.alloc_page(0), Some(0));
        tree.root_phys = tree.pages.as_slice()[0].phys;
        let root = tree.root_phys;
        tree.gsp_backed = true;
        let current = |_| Some((9, None));
        tree.finish_va_space_removal(status::INVALID_STATE, &mut pools, |_, _, _, _| unreachable!(), |_, _| unreachable!());

        for unrelated in [None, Some((10, None))] {
            assert_eq!(
                tree.retry_failed_removal(
                    &mut pools, |_| unrelated, |_| unreachable!(), |_, _, _, _| unreachable!(), |_, _| unreachable!(),
                ),
                Err(status::BUSY_RETRY),
            );
            assert_eq!(tree.hold, TreeHold::PendingUnset);
            assert_eq!(tree.pages.len(), 1);
        }

        assert_eq!(tree.retry_failed_removal(
            &mut pools, current, |token| {
                assert_eq!(token, 1);
                status::INVALID_STATE
            }, |_, _, _, _| unreachable!(), |_, _| unreachable!(),
        ), Err(status::INVALID_STATE));
        assert_eq!(tree.hold, TreeHold::PendingUnset);
        assert!(tree.active);
        assert_eq!(tree.pages.len(), 1);

        assert_eq!(tree.retry_failed_removal(
            &mut pools, current, |token| {
                assert_eq!(token, 1);
                status::OK
            }, |_, _, _, _| true, |_, _| unreachable!(),
        ), Err(status::BUSY_RETRY));
        assert_eq!(tree.hold, TreeHold::PendingRootRetirement);
        assert!(tree.active);
        assert_eq!(tree.pages.len(), 1);

        assert_eq!(tree.retry_failed_removal(
            &mut pools, |_| unreachable!(), |_| unreachable!(), |_, _, _, _| false, |gpu, address| {
                assert_eq!((gpu, address), (3, root));
                Ok(())
            },
        ), Ok(()));
        assert!(!tree.active);
        assert!(tree.pages.is_empty());
    }

    #[test]
    fn successful_unset_holds_a_tree_while_an_rm_channel_uses_its_root() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        tree.token = 1;
        tree.rm_space_id = 9;
        tree.gpu_id = 3;
        tree.root_phys = 0x8000;
        assert_eq!(tree.alloc_page(0), Some(0));

        let uses_root = |id, gpu, root, sysmem| {
            assert_eq!((id, gpu, root, sysmem), (9, 3, 0x8000, true));
            true
        };
        tree.finish_va_space_removal(status::OK, &mut pools, uses_root, |_, _| unreachable!());
        assert_eq!(tree.hold, TreeHold::PendingRootRetirement);
        assert!(tree.close_owner(&mut pools, |_, _| unreachable!()));
        assert_eq!(
            tree.retry_failed_removal(
                &mut pools,
                |_| unreachable!(),
                |_| unreachable!(),
                uses_root,
                |_, _| unreachable!(),
            ),
            Err(status::BUSY_RETRY),
        );
        assert!(tree.active);
        assert_eq!(tree.pages.len(), 1);
        assert_eq!(
            tree.retry_failed_removal(
                &mut pools, |_| unreachable!(), |_| unreachable!(), |_, _, _, _| false, |gpu, root| {
                    assert_eq!((gpu, root), (3, 0x8000));
                    Ok(())
                },
            ),
            Ok(()),
        );
        assert!(!tree.active);
        assert!(tree.pages.is_empty());
    }

    #[test]
    fn close_retries_pending_unset_and_keeps_backing_until_retirement_and_invalidation() {
        use nv_rs_core::rmapi::status::TIMEOUT;

        const TOKEN: u64 = 0x100_0000_0001;
        const ROOT: u64 = 0x8000;
        let mut pools = SemaphorePoolTable::new();
        assert_eq!(pools.alloc(1, PAGE_4K, PAGE_4K), status::OK);
        let index = pools.find_pool(1, PAGE_4K).unwrap();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        tree.token = TOKEN;
        tree.rm_space_id = 9;
        tree.gpu_id = 3;
        tree.root_phys = ROOT;
        assert_eq!(tree.alloc_page(0), Some(0));
        add_reference(&mut pools, index, &mut tree);
        tree.finish_va_space_removal(status::BUSY_RETRY, &mut pools, |_, _, _, _| unreachable!(), |_, _| unreachable!());
        assert!(tree.close_owner(&mut pools, |_, _| unreachable!()));
        assert_eq!(tree.owner, KEPT_OWNER);
        pools.release_file_pools(1);

        let trees = slice::from_mut(&mut tree);
        let mut cursor = 0;
        for (id, address, sysmem, can_unset, in_use, confirmed) in [
            (10, ROOT, true, false, true, false),
            (9, ROOT + PAGE_4K, true, false, true, false),
            (9, ROOT, false, false, true, false),
            (9, ROOT, true, true, true, false),
            (9, ROOT, true, false, false, false),
            (9, ROOT, false, false, false, true),
        ] {
            let mut unsets = 0;
            let mut invalidations = 0;
            assert_eq!(
                retry_pending_tree_removals(trees, &mut pools, &mut cursor, |tree, pools| {
                    tree.retry_failed_removal(
                        pools,
                        |token| {
                            assert_eq!(token, TOKEN);
                            Some((
                                id,
                                Some(PageDir {
                                    address,
                                    entries: 512,
                                    sysmem,
                                }),
                            ))
                        },
                        |token| {
                            assert_eq!(token, TOKEN);
                            unsets += 1;
                            status::OK
                        },
                        |id, gpu, root, sysmem| {
                            assert_eq!((id, gpu, root, sysmem), (9, 3, ROOT, true));
                            in_use
                        },
                        |gpu, root| {
                            assert_eq!((gpu, root), (3, ROOT));
                            invalidations += 1;
                            confirmed.then_some(()).ok_or(TIMEOUT)
                        },
                    )
                }),
                !confirmed,
            );
            assert_eq!(unsets, usize::from(can_unset));
            assert_eq!(invalidations, usize::from(!in_use));
            assert_eq!(trees[0].active, !confirmed);
            let pool = &pools.pools.as_slice()[index];
            assert_eq!(pool.tree_refs, usize::from(!confirmed));
            assert_eq!(pool.pages.is_empty(), confirmed);
        }
        pools.pools.clear_and_free();
    }

    #[test]
    fn page_tables_fall_back_to_system_memory_without_ga10x_video_memory() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.gpu_id = 7;
        let root = unsafe { with_rmapi_lock(|| tree.alloc_page(0)) };
        assert_eq!(root, Some(0));
        let page = tree.pages.as_slice()[0];
        assert!(!page.vid() && !page.cpu.is_null());
        assert!(!tree.root_vid());
        assert_eq!(tree.pde(page.phys, page.vid()), mmu_v2::make_single_pde(page.phys, false));
        tree.destroy(&mut pools);
    }

    #[test]
    fn pending_unset_matches_the_root_aperture() {
        const TOKEN: u64 = 0x100_0000_0001;
        const ROOT: u64 = 0x8000;
        for (root_vid, sysmem, unset) in [(true, false, 1), (true, true, 0), (false, true, 1), (false, false, 0)] {
            let mut pools = SemaphorePoolTable::new();
            let mut tree = SysmemPageTree::new();
            tree.active = true;
            tree.token = TOKEN;
            tree.rm_space_id = 9;
            tree.gpu_id = 3;
            tree.root_phys = ROOT;
            tree.gsp_backed = true;
            tree.hold = TreeHold::PendingUnset;
            assert_eq!(tree.alloc_page(0), Some(0));
            tree.pages.as_mut_slice()[0].vid_gen = u32::from(root_vid);
            let mut unsets = 0;
            assert_eq!(
                tree.retry_failed_removal(
                    &mut pools,
                    |_| Some((9, Some(PageDir { address: ROOT, entries: 512, sysmem }))),
                    |_| {
                        unsets += 1;
                        status::OK
                    },
                    |_, _, _, _| true,
                    |_, _| unreachable!(),
                ),
                Err(status::BUSY_RETRY)
            );
            assert_eq!(unsets, unset, "root_vid {root_vid} sysmem {sysmem}");
            tree.pages.as_mut_slice()[0].vid_gen = 0;
            tree.destroy(&mut pools);
        }
    }

    #[test]
    fn confirmed_invalidation_retires_tree_during_va_space_removal() {
        let mut pools = SemaphorePoolTable::new();
        assert_eq!(pools.alloc(1, PAGE_4K, PAGE_4K), status::OK);
        let index = pools.find_pool(1, PAGE_4K).unwrap();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));
        add_reference(&mut pools, index, &mut tree);

        tree.finish_va_space_removal(status::OK, &mut pools, |_, _, _, _| false, |_, _| Ok(()));
        assert!(!tree.active);
        assert_eq!(pools.pools.as_slice()[index].tree_refs, 0);
        assert_eq!(
            pools.release_pool(index, &mut [], |_, _| unreachable!()),
            Ok(())
        );
        pools.pools.clear_and_free();
    }

    #[test]
    fn closing_file_retires_pending_tree_only_after_checked_invalidation() {
        use nv_rs_core::rmapi::status::TIMEOUT;

        for confirmed_on_close in [true, false] {
            let owner = 1;
            let mut pools = SemaphorePoolTable::new();
            assert_eq!(pools.alloc(owner, PAGE_4K, PAGE_4K), status::OK);
            let index = pools.find_pool(owner, PAGE_4K).unwrap();
            let mut tree = SysmemPageTree::new();
            tree.active = true;
            tree.owner = owner;
            tree.gpu_id = 3;
            tree.root_phys = 0x8000;
            assert_eq!(tree.alloc_page(0), Some(0));
            add_reference(&mut pools, index, &mut tree);
            tree.finish_va_space_removal(status::OK, &mut pools, |_, _, _, _| false, |_, _| Err(TIMEOUT));

            assert_eq!(
                tree.close_owner(&mut pools, |gpu, root| {
                    assert_eq!((gpu, root), (3, 0x8000));
                    confirmed_on_close.then_some(()).ok_or(TIMEOUT)
                }),
                !confirmed_on_close
            );
            pools.release_file_pools(owner);
            assert_eq!(tree.active, !confirmed_on_close);
            if !confirmed_on_close {
                assert_eq!(tree.owner, KEPT_OWNER);
                let trees = slice::from_mut(&mut tree);
                let mut cursor = 0;
                assert!(retry_pending_invalidations(
                    trees,
                    &mut pools,
                    &mut cursor,
                    |_, _| Err(TIMEOUT)
                ));
                assert_eq!(pools.pools.as_slice()[index].tree_refs, 1);
                assert!(!pools.pools.as_slice()[index].pages.is_empty());
                assert!(!retry_pending_invalidations(
                    trees,
                    &mut pools,
                    &mut cursor,
                    |gpu, root| {
                        assert_eq!((gpu, root), (3, 0x8000));
                        Ok(())
                    }
                ));
            }
            assert!(!tree.active);
            assert!(pools.pools.as_slice()[index].pages.is_empty());
            pools.pools.clear_and_free();
        }
    }

    #[test]
    fn detached_invalidation_retries_resume_after_a_bounded_pass() {
        const BATCH: usize = PENDING_TREE_RETRY_BATCH;
        let mut pools = SemaphorePoolTable::new();
        assert_eq!(pools.alloc(1, PAGE_4K, PAGE_4K), status::OK);
        let pool = pools.find_pool(1, PAGE_4K).unwrap();
        let mut trees: [_; BATCH + 2] = core::array::from_fn(|index| {
            let mut tree = SysmemPageTree::new();
            tree.active = true;
            tree.root_phys = (index as u64 + 1) * PAGE_4K;
            add_reference(&mut pools, pool, &mut tree);
            tree.finish_va_space_removal(status::OK, &mut pools, |_, _, _, _| false, |_, _| Err(status::BUSY_RETRY));
            tree
        });
        pools.release_file_pools(1);

        let mut cursor = 0;
        let mut calls = 0;
        assert!(retry_pending_invalidations(
            &mut trees,
            &mut pools,
            &mut cursor,
            |_, _| {
                calls += 1;
                Err(status::BUSY_RETRY)
            }
        ));
        assert_eq!(calls, BATCH);
        assert!(trees
            .iter()
            .all(|tree| tree.active && tree.hold == TreeHold::PendingInvalidation));
        assert_eq!(pools.pools.as_slice()[pool].tree_refs, trees.len());

        calls = 0;
        assert!(retry_pending_invalidations(
            &mut trees,
            &mut pools,
            &mut cursor,
            |_, root| {
                let index = (BATCH + calls) % (BATCH + 2);
                assert_eq!(root, (index as u64 + 1) * PAGE_4K);
                calls += 1;
                Ok(())
            }
        ));
        assert_eq!(calls, BATCH);
        assert_eq!(pools.pools.as_slice()[pool].tree_refs, 2);
        assert!(!pools.pools.as_slice()[pool].pages.is_empty());

        assert!(!retry_pending_invalidations(
            &mut trees,
            &mut pools,
            &mut cursor,
            |_, _| Ok(())
        ));
        assert!(trees.iter().all(|tree| !tree.active));
        assert_eq!(pools.pools.as_slice()[pool].tree_refs, 0);
        assert!(pools.pools.as_slice()[pool].pages.is_empty());
        pools.pools.clear_and_free();
    }

    #[test]
    fn unregistered_va_space_retries_invalidation_when_freeing_a_pool() {
        use nv_rs_core::rmapi::status::TIMEOUT;

        let owner = 1;
        let base = PAGE_4K;
        let mut pools = SemaphorePoolTable::new();
        assert_eq!(pools.alloc(owner, base, PAGE_4K), status::OK);
        assert_eq!(pools.alloc(owner, 2 * base, PAGE_4K), status::OK);
        let index = pools.find_pool(owner, base).unwrap();
        let other = pools.find_pool(owner, 2 * base).unwrap();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = owner;
        tree.token = 1;
        tree.gpu_id = 3;
        tree.root_phys = 0x8000;
        assert_eq!(tree.alloc_page(0), Some(0));
        for (pool, va) in [(index, base), (other, 2 * base)] {
            assert!(tree.write_pte_4k(va, 1));
            add_reference(&mut pools, pool, &mut tree);
            assert_eq!(
                tree.unmap_semaphore_pool(pool, &mut pools.pools.as_mut_slice()[pool], |_, _| Err(
                    TIMEOUT
                )),
                Err(TIMEOUT),
            );
        }
        tree.finish_va_space_removal(status::OK, &mut pools, |_, _, _, _| false, |_, _| Err(TIMEOUT));
        assert_eq!(tree.token, 0);
        assert!(!takes_owner_mappings(&tree, owner));

        let trees = slice::from_mut(&mut tree);
        let failures = core::cell::Cell::new(0);
        assert_eq!(
            pools.release_pool(index, trees, |gpu_id, root| {
                assert_eq!((gpu_id, root), (3, 0x8000));
                failures.set(failures.get() + 1);
                Err(TIMEOUT)
            }),
            Err(TIMEOUT),
        );
        assert_eq!(failures.get(), 1);
        assert!(trees[0].active);
        for (pool, va) in [(index, base), (other, 2 * base)] {
            assert_eq!(pools.find_pool(owner, va), Some(pool));
            assert_eq!(pools.pools.as_slice()[pool].tree_refs, 1);
        }

        assert_eq!(pools.release_pool(index, trees, |_, _| Ok(())), Ok(()));
        assert!(!trees[0].active);
        assert!(pools.pools.as_slice()[index].pages.is_empty());
        assert_eq!(pools.find_pool(owner, 2 * base), Some(other));
        assert_eq!(pools.pools.as_slice()[other].tree_refs, 0);
        assert_eq!(
            pools.release_pool(other, trees, |_, _| unreachable!()),
            Ok(())
        );
        assert!(pools.pools.as_slice()[other].pages.is_empty());
        pools.pools.clear_and_free();
    }

    #[test]
    fn closing_pools_remain_allocated_until_their_last_tree_retires() {
        let mut trees = [(1, 1), (1, 2), (2, 2), (2, 3)].map(|(owner, gpu_id)| {
            let mut tree = SysmemPageTree::new();
            tree.active = true;
            tree.gpu_id = gpu_id;
            tree.owner = owner;
            tree.hold = TreeHold::Kept;
            assert_eq!(tree.alloc_page(0), Some(0));
            tree
        });
        let mut pools = SemaphorePoolTable::new();
        for (owner, page, mapped_trees) in [
            (1, 1, &[0usize, 1][..]),
            (2, 1, &[2][..]),
            (2, 2, &[3][..]),
            (2, 3, &[][..]),
            (1, 2, &[][..]),
        ] {
            let base = page * PAGE_4K;
            assert_eq!(pools.alloc(owner, base, PAGE_4K), status::OK);
            let index = pools.find_pool(owner, base).unwrap();
            for &tree_index in mapped_trees {
                let tree = &mut trees[tree_index];
                add_reference(&mut pools, index, tree);
                add_reference(&mut pools, index, tree);
            }
        }
        let live_pools = |pools: &SemaphorePoolTable| {
            pools
                .pools
                .iter()
                .enumerate()
                .filter_map(|(index, pool)| {
                    (!pool.pages.is_empty()).then_some((index, pool.tree_refs))
                })
                .collect::<Vec<_>>()
        };

        pools.release_file_pools(1);
        assert_eq!(live_pools(&pools), [(0, 2), (1, 1), (2, 1), (3, 0)]);
        pools.release_file_pools(2);
        assert_eq!(live_pools(&pools), [(0, 2), (1, 1), (2, 1)]);
        retire_page_trees(&mut trees, &mut pools, |tree| tree.gpu_id == 3);
        assert_eq!(live_pools(&pools), [(0, 2), (1, 1)]);

        retire_page_trees(&mut trees, &mut pools, |tree| tree.gpu_id == 2);
        assert_eq!(live_pools(&pools), [(0, 1)]);
        assert!(!trees[1].active);
        assert!(!trees[2].active);

        retire_page_trees(&mut trees, &mut pools, |tree| tree.gpu_id == 1);
        assert!(!trees[0].active);
        assert!(live_pools(&pools).is_empty());
        pools.pools.clear_and_free();
    }

    /// The GA10x kernel-side video memory allocator ([`crate::gsp_route::uvm_pt_alloc`] and its siblings) over
    /// `tables` 4 KiB tables at [`fake_vid_mem::BASE`], with the same half-area rule. Absent until
    /// [`fake_vid_mem::install`], as on a GPU that has none.
    pub(super) mod fake_vid_mem {
        use std::cell::RefCell;
        use std::vec::Vec;

        pub(crate) const BASE: u64 = 0x17_b0a0_0000;
        const WORDS: usize = 512;

        pub(crate) struct Fake {
            gpu: u32,
            pub(crate) generation: u32,
            pub(crate) used: Vec<bool>,
            pub(crate) words: Vec<u64>,
            pub(crate) frees: Vec<u64>,
            pub(crate) fail_writes: bool,
            pub(crate) fail_reads: bool,
        }

        std::thread_local! {
            static FAKE: RefCell<Option<Fake>> = const { RefCell::new(None) };
        }

        /// The allocator; removed when dropped.
        pub(crate) struct Installed;

        impl Drop for Installed {
            fn drop(&mut self) {
                FAKE.with(|fake| *fake.borrow_mut() = None);
            }
        }

        pub(crate) fn install(gpu: u32, generation: u32, tables: usize) -> Installed {
            let fake = Fake {
                gpu,
                generation,
                used: std::vec![false; tables],
                words: std::vec![0; tables * WORDS],
                frees: Vec::new(),
                fail_writes: false,
                fail_reads: false,
            };
            FAKE.with(|slot| *slot.borrow_mut() = Some(fake));
            Installed
        }

        pub(crate) fn with<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
            FAKE.with(|fake| f(fake.borrow_mut().as_mut().unwrap()))
        }

        /// The entry at FB address `pa`.
        pub(crate) fn rd64(pa: u64) -> u64 {
            with(|fake| fake.words[((pa - BASE) / 8) as usize])
        }

        fn on<T>(gpu: u32, f: impl FnOnce(&mut Fake) -> Option<T>) -> Option<T> {
            FAKE.with(|fake| fake.borrow_mut().as_mut().filter(|fake| fake.gpu == gpu).and_then(f))
        }

        /// The BAR1 window of a tree: it reaches whatever fake memory is installed for `gpu` now, as the real one
        /// would reach a new allocator's pages after a re-init.
        #[derive(Clone, Copy)]
        pub(crate) struct PtWindow {
            gpu: u32,
        }

        pub(crate) fn uvm_pt_alloc(gpu: u32, option_sys: bool) -> Option<(u64, u32, PtWindow)> {
            assert!(super::super::rmapi_lock_held(), "allocator read without the RM API lock");
            on(gpu, |fake| {
                let used = fake.used.iter().filter(|&&used| used).count() as u64 * 0x1000;
                let area = fake.used.len() as u64 * 0x1000;
                if !nv_rs_core::uvm::mmu_v2::uvm_pt_in_vidmem(option_sys, true, used, area) {
                    return None;
                }
                let index = fake.used.iter().position(|&used| !used)?;
                fake.used[index] = true;
                fake.words[index * WORDS..][..WORDS].fill(0);
                Some((BASE + index as u64 * 0x1000, fake.generation, PtWindow { gpu }))
            })
        }

        pub(crate) fn uvm_pt_generation(gpu: u32) -> Option<u32> {
            assert!(super::super::rmapi_lock_held(), "allocator read without the RM API lock");
            on(gpu, |fake| Some(fake.generation))
        }

        pub(crate) fn uvm_pt_free(gpu: u32, pa: u64) {
            assert!(super::super::rmapi_lock_held(), "allocator read without the RM API lock");
            on(gpu, |fake| {
                fake.used[((pa - BASE) >> 12) as usize] = false;
                fake.frees.push(pa);
                Some(())
            });
        }

        pub(crate) fn uvm_pt_wr64(window: &PtWindow, pa: u64, v: u64) -> bool {
            on(window.gpu, |fake| {
                let word = usize::try_from(pa.checked_sub(BASE)? / 8).ok().filter(|&word| word < fake.words.len())?;
                (!fake.fail_writes).then(|| fake.words[word] = v)
            })
            .is_some()
        }

        /// [`super::super::vid_pt_rd64`]: the word [`uvm_pt_wr64`] stored, or `None` when [`Fake::fail_reads`] is set
        /// or `pa` is not a word of this allocator. `None` is not a zero word.
        pub(crate) fn uvm_pt_rd64(window: &PtWindow, pa: u64) -> Option<u64> {
            on(window.gpu, |fake| {
                if fake.fail_reads {
                    return None;
                }
                let word = usize::try_from(pa.checked_sub(BASE)? / 8)
                    .ok()
                    .filter(|&word| word < fake.words.len())?;
                Some(fake.words[word])
            })
        }
    }

    /// A tree of `gpu` with its root made under the RM API lock.
    fn tree_with_root(gpu: u32) -> SysmemPageTree {
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        tree.token = 1;
        tree.gpu_id = gpu;
        assert_eq!(unsafe { with_rmapi_lock(|| tree.alloc_page(0)) }, Some(0));
        tree.root_phys = tree.pages.as_slice()[0].phys;
        tree
    }

    /// The PDE under `slot` of directory `parent` (a PD0 slot keeps it in its upper 8 bytes).
    fn pde_of(tree: &SysmemPageTree, parent: usize, slot: usize) -> u64 {
        let page = tree.pages.as_slice()[parent];
        let offset = if page.level == 3 { slot * 16 + 8 } else { slot * 8 };
        if page.vid() {
            fake_vid_mem::rd64(page.phys + offset as u64)
        } else {
            unsafe { *page.cpu.cast::<u64>().add(offset / 8) }
        }
    }

    #[test]
    fn video_memory_page_tables_fall_back_to_system_memory_at_half_the_area() {
        const GPU: u32 = 7;
        let _vid = fake_vid_mem::install(GPU, 1, 8);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        assert!(tree.root_vid());
        let mapped = unsafe {
            with_rmapi_lock(|| tree.map_page_4k(0x2_0000_0000, 0x1234_5000, false, Protection::ReadWriteAtomic, false))
        };
        assert!(mapped);
        // Root and the next three tables fill half the area; the PTE table is the fallback.
        let vid: std::vec::Vec<bool> = tree.pages.iter().map(PtPage::vid).collect();
        assert_eq!(vid, [true, true, true, true, false]);
        let mut links = 0;
        for parent in 0..tree.pages.len() {
            for (slot, &child) in tree.children(parent).iter().enumerate().filter(|(_, child)| **child != 0) {
                let child = tree.pages.as_slice()[child as usize];
                let pde = pde_of(&tree, parent, slot);
                let aperture = if child.vid() {
                    mmu_v2::PDE_APERTURE_VIDEO_MEMORY
                } else {
                    mmu_v2::PDE_APERTURE_SYSTEM_COHERENT_MEMORY
                };
                assert_eq!(pde & (3 << 1), aperture, "parent {parent} slot {slot}");
                assert_eq!(pde, mmu_v2::make_single_pde(child.phys, child.vid()));
                links += 1;
            }
        }
        assert_eq!(links, 4);
        let tables: std::vec::Vec<u64> = tree.pages.iter().filter(|page| page.vid()).map(|page| page.phys).collect();
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
        fake_vid_mem::with(|fake| {
            assert_eq!(fake.frees, tables);
            assert!(fake.used.iter().all(|&used| !used));
        });
    }

    const SENTINEL: u64 = 0x5e47_1e1a_5e47_1e1a;

    #[test]
    fn tables_lost_with_the_allocator_are_not_written_into_its_successor() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        const VA2: u64 = VA + (1 << 38);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = {
            let _vid = fake_vid_mem::install(GPU, 1, 16);
            let mut tree = tree_with_root(GPU);
            let mapped = unsafe {
                with_rmapi_lock(|| tree.map_page_4k(VA, 0x1234_5000, false, Protection::ReadWriteAtomic, false))
            };
            assert!(mapped && tree.pages.iter().all(PtPage::vid));
            // An `.mmap` mapping: its new tables are in system memory, under the video memory ones.
            assert!(tree.map_page_4k(VA2, 0x1234_5000, false, Protection::ReadWriteAtomic, false));
            // GA10x `end`, under the node lock and then the UVM lock, before `mem.fini`.
            unsafe { with_rmapi_lock(|| lose_vid_area(slice::from_mut(&mut tree), GPU)) };
            tree
        };
        // Resume: a new allocator hands the same pages to someone else.
        let _vid = fake_vid_mem::install(GPU, 2, 16);
        fake_vid_mem::with(|fake| fake.words.fill(SENTINEL));
        let map = |tree: &mut SysmemPageTree, va| tree.map_page_4k(va, 0x1234_6000, false, Protection::ReadWriteAtomic, false);
        assert!(!map(&mut tree, VA + PAGE_4K));
        // Its tables are all there in system memory, but the GPU walks a lost root.
        assert!(!map(&mut tree, VA2 + PAGE_4K));
        assert!(tree.write_pte_2m(VA2 + PAGE_2M, 1) == HugeMapResult::NoMemory);
        assert!(!unsafe { with_rmapi_lock(|| map(&mut tree, VA + 2 * PAGE_4K)) });
        tree.unmap_page_4k(VA);
        tree.unmap_range(VA, PAGE_2M);
        unsafe { with_rmapi_lock(|| tree.unmap_page_4k(VA)) };
        assert!(!tree.write64(0, 0, 0));
        fake_vid_mem::with(|fake| assert!(fake.words.iter().all(|&word| word == SENTINEL)));
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
        fake_vid_mem::with(|fake| {
            assert!(fake.frees.is_empty());
            assert!(fake.words.iter().all(|&word| word == SENTINEL));
        });
    }

    #[test]
    fn write_to_a_table_of_an_earlier_allocator_is_refused_under_the_lock() {
        const GPU: u32 = 7;
        let _vid = fake_vid_mem::install(GPU, 1, 8);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        fake_vid_mem::with(|fake| {
            fake.generation = 2;
            fake.words.fill(SENTINEL);
        });
        assert!(!unsafe { with_rmapi_lock(|| tree.write64(0, 0, 0)) });
        // A table from the new allocator moves the tree's area on; the root stays refused without the lock too.
        let mapped = unsafe {
            with_rmapi_lock(|| tree.map_page_4k(0x2_0000_0000, 0x1234_5000, false, Protection::ReadWriteAtomic, false))
        };
        assert!(!mapped && tree.vid.is_some_and(|area| area.generation == 2));
        assert!(!tree.write64(0, 0, 0));
        fake_vid_mem::with(|fake| assert!(fake.words[..512].iter().all(|&word| word == SENTINEL)));
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    #[test]
    fn mmap_path_maps_under_a_video_memory_root_without_the_rmapi_lock() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        let _vid = fake_vid_mem::install(GPU, 1, 16);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        // `.mmap` holds only the UVM lock: the fake asserts if GA10x allocator state is read.
        assert!(tree.map_page_4k(VA, 0x1234_5000, false, Protection::ReadWriteAtomic, false));
        let vid: std::vec::Vec<bool> = tree.pages.iter().map(PtPage::vid).collect();
        assert_eq!(vid, [true, false, false, false, false]);
        let (i3, ..) = tree.indices(VA);
        let child = tree.pages.as_slice()[tree.find_child(0, i3).unwrap()];
        assert_eq!(pde_of(&tree, 0, usize::from(i3)), mmu_v2::make_single_pde(child.phys, false));
        assert_ne!(read_pte(&tree, VA), 0);
        // `vm_ops->close`
        tree.unmap_range(VA, PAGE_4K);
        assert_eq!(read_pte(&tree, VA), 0);
        let root = tree.root_phys;
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
        fake_vid_mem::with(|fake| assert_eq!(fake.frees, [root]));
    }

    #[test]
    fn video_memory_page_table_of_an_earlier_allocator_is_left_not_freed() {
        const GPU: u32 = 7;
        let _vid = fake_vid_mem::install(GPU, 1, 8);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        assert!(tree.root_vid());
        // The GPU's allocator was torn down and made again: the table is not its.
        fake_vid_mem::with(|fake| {
            fake.generation = 2;
            fake.used.fill(false);
        });
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
        assert!(!tree.active);
        fake_vid_mem::with(|fake| assert!(fake.frees.is_empty()));
    }

    #[test]
    fn video_memory_page_table_is_not_freed_without_the_rmapi_lock() {
        const GPU: u32 = 7;
        let _vid = fake_vid_mem::install(GPU, 1, 8);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        assert!(tree.root_vid());
        tree.destroy(&mut pools);
        assert!(!tree.active);
        fake_vid_mem::with(|fake| assert!(fake.frees.is_empty() && fake.used[0]));
    }

    #[test]
    fn dropped_video_memory_page_table_write_fails_the_mapping() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        let _vid = fake_vid_mem::install(GPU, 1, 16);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        let failures = PT_WRITE_FAILURES.load(core::sync::atomic::Ordering::Relaxed);
        assert!(!tree.write64(0, 0x1000, 1));
        assert!(!tree.write64(9, 0, 1));
        fake_vid_mem::with(|fake| fake.fail_writes = true);
        let map = |tree: &mut SysmemPageTree| unsafe {
            with_rmapi_lock(|| tree.map_page_4k(VA, 0x1234_5000, false, Protection::ReadWriteAtomic, false))
        };
        assert!(!map(&mut tree));
        assert!(PT_WRITE_FAILURES.load(core::sync::atomic::Ordering::Relaxed) >= failures + 3);
        // The table whose PDE did not land is unlinked, so the next walk links one again.
        assert!(tree.children(0).iter().all(|&child| child == 0));
        fake_vid_mem::with(|fake| fake.fail_writes = false);
        assert!(map(&mut tree));
        let (i3, ..) = tree.indices(VA);
        let child = tree.find_child(0, i3).unwrap();
        let child_phys = tree.pages.as_slice()[child].phys;
        assert_eq!(pde_of(&tree, 0, usize::from(i3)), mmu_v2::make_single_pde(child_phys, true));
        // Every table is there and in video memory: only the PTE write is left to fail.
        assert!(tree.pages.iter().all(PtPage::vid));
        fake_vid_mem::with(|fake| fake.fail_writes = true);
        assert!(!map(&mut tree));
        fake_vid_mem::with(|fake| fake.fail_writes = false);
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    #[cfg(feature = "host")]
    #[test]
    fn video_memory_root_another_handle_of_the_space_holds_is_not_freed() {
        use nv_rs_abi::{CardInfo, Wire};
        use nv_rs_core::rmapi::{
            channel::NoEngine,
            gpu::{Bound, GpuFacts},
            memory::NoOs,
            server::{Caller, ObjectRef, Objects, Scope},
            system::Gpu,
            vaspace::FLAG_EXTERNALLY_OWNED,
        };
        const GPU: u32 = 0x0300;
        let (client, dev, vas, alias) = (1u32, 2u32, 3u32, 4u32);
        let _engines = crate::rmapi_node::lock_test_engine_pool();
        let rm = crate::rmapi_node::test_rmapi_node();
        let space_id = {
            let node = unsafe { &mut *rm.node };
            let mut card = CardInfo::decode(&[0; CardInfo::SIZE]).unwrap();
            card.gpu_id = GPU;
            let facts = Some(GpuFacts::new(0x1400_00a1, 0x1db5_10de, 0, 0));
            node.gpus.add(Gpu { card, extra: 0, excluded: false, attached: None, facts, opens: 0 }).unwrap();
            node.gpus.open(0).unwrap();
            let mut bound = Bound {
                classes: &mut node.classes,
                gpus: &mut node.gpus,
                os: &mut NoOs,
                engine: &mut NoEngine,
                nested: &mut [],
            };
            let caller = Caller { owner: 1, pid: 0, admin: true, gpu_access: 1, pinned: false };
            let scope = Scope { caller: &caller, owner_of: &|_| Some(1), isolation_of: &|_| Some(1), internal: &|_, _| None };
            let mut construct = |parent, handle, class, params: &mut [u8]| {
                let object = ObjectRef { client, handle, parent, class, internal_class: class };
                let resource = nv_rs_core::resources::lookup(class).unwrap();
                assert_eq!(bound.construct(&object, resource, params, &scope), status::OK);
            };
            construct(client, dev, 0x80, &mut [0; 0x38]);
            let mut params = [0; 0x38];
            params[4..8].copy_from_slice(&FLAG_EXTERNALLY_OWNED.to_le_bytes());
            construct(dev, vas, 0x90f1, &mut params);
            assert_eq!(node.classes.dup_space(client, vas, client, alias), status::OK);
            node.classes.space_id_of(client, vas)
        };
        assert_ne!(space_id, 0);

        let _vid = fake_vid_mem::install(GPU, 1, 8);
        let mut pools = SemaphorePoolTable::new();
        let mut tree = tree_with_root(GPU);
        tree.rm_space_id = space_id;
        assert!(tree.root_vid());
        let root = PageDir { address: tree.root_phys, entries: 512, sysmem: false };
        let set = |dir| unsafe { (*rm.node).classes.set_page_directory(client, alias, dir) };
        assert_eq!(set(Some(root)), status::OK);

        unsafe {
            with_rmapi_lock(|| tree.finish_va_space_removal(status::OK, &mut pools, rm_root_in_use, |_, _| Ok(())))
        };
        assert_eq!(tree.hold, TreeHold::PendingRootRetirement);
        let retry = |tree: &mut SysmemPageTree, pools: &mut SemaphorePoolTable| unsafe {
            with_rmapi_lock(|| {
                tree.retry_failed_removal(pools, |_| unreachable!(), |_| unreachable!(), rm_root_in_use, |gpu, address| {
                    assert_eq!((gpu, address), (GPU, root.address));
                    Ok(())
                })
            })
        };
        assert_eq!(retry(&mut tree, &mut pools), Err(status::BUSY_RETRY));
        assert!(tree.active);
        assert_eq!(tree.pages.len(), 1);
        fake_vid_mem::with(|fake| assert!(fake.frees.is_empty()));

        assert_eq!(set(None), status::OK);
        assert_eq!(retry(&mut tree, &mut pools), Ok(()));
        assert!(!tree.active);
        fake_vid_mem::with(|fake| assert_eq!(fake.frees, [root.address]));
    }

    #[test]
    fn a_video_table_the_tree_could_not_keep_leaves_it_without_video_memory() {
        const GPU: u32 = 7;
        let mut pools = SemaphorePoolTable::new();
        // Made with no allocator: every table in system memory.
        let mut tree = tree_with_root(GPU);
        while tree.pages.len() < tree.pages.cap() {
            assert!(tree.alloc_page(4).is_some());
        }
        assert!(tree.vid.is_none());
        let _vid = fake_vid_mem::install(GPU, 1, 8);
        {
            let _oom = crate::kernel_vec::test_oom::FailAfterGuard::fail_after(0);
            assert_eq!(unsafe { with_rmapi_lock(|| tree.alloc_page(4)) }, None);
        }
        fake_vid_mem::with(|fake| assert_eq!(fake.frees, [fake_vid_mem::BASE]));
        assert!(tree.vid.is_none());
        unsafe { with_rmapi_lock(|| lose_vid_area(slice::from_mut(&mut tree), GPU)) };
        assert!(!tree.vid_lost);
        assert!(tree.map_page_4k(0x2_0000_0000, 0x1234_5000, false, Protection::ReadWriteAtomic, false));
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    #[test]
    fn a_tree_that_lost_its_video_memory_is_left_out_of_owner_wide_mappings() {
        const GPU: u32 = 7;
        let mut pools = SemaphorePoolTable::new();
        let mut trees = {
            let _vid = fake_vid_mem::install(GPU, 1, 8);
            [tree_with_root(GPU), tree_with_root(GPU + 1)]
        };
        unsafe { with_rmapi_lock(|| lose_vid_area(&mut trees, GPU)) };
        assert!(trees[0].vid_lost && !trees[1].vid_lost);
        assert!(!takes_owner_mappings(&trees[0], 1));
        assert!(takes_owner_mappings(&trees[1], 1));
        // A request for the lost tree itself still fails.
        assert!(!trees[0].map_page_4k(0x2_0000_0000, 0x1234_5000, false, Protection::ReadWriteAtomic, false));
        for tree in &mut trees {
            unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
        }
    }

    /// `Some(true)`: [`Pde0Slot::invalidate`] completes without a GPU. `None`: the real flush.
    std::thread_local! {
        pub(super) static SPLIT_TLB_OK: core::cell::Cell<Option<bool>> = const { core::cell::Cell::new(None) };
    }

    struct SplitTlbOk;
    impl Drop for SplitTlbOk {
        fn drop(&mut self) {
            SPLIT_TLB_OK.with(|ok| ok.set(None));
        }
    }

    /// Host stand-in for two completed split invalidates. Dropped at the end of the test.
    fn allow_split_tlb() -> SplitTlbOk {
        SPLIT_TLB_OK.with(|ok| ok.set(Some(true)));
        SplitTlbOk
    }

    fn pte_2m(phys: u64) -> u64 {
        mmu_v2::make_pte_4k_kind(phys, false, Protection::ReadWriteAtomic, false, mmu_v2::PTE_KIND_PITCH)
    }

    /// Word `index` of table `table`. Video-memory tables are read from [`fake_vid_mem`], not through `read64`.
    fn table_word(tree: &SysmemPageTree, table: usize, index: u16) -> u64 {
        let page = tree.pages.as_slice()[table];
        let offset = u32::from(index) * 8;
        if page.vid() {
            fake_vid_mem::rd64(page.phys + u64::from(offset))
        } else {
            unsafe { *page.cpu.cast::<u64>().add(usize::from(index)) }
        }
    }

    /// A video-memory tree whose PDE0 holds a valid 2 MiB PTE at `va` (2 MiB aligned).
    fn tree_with_vid_2m(gpu: u32, va: u64, pte: u64) -> (SysmemPageTree, SemaphorePoolTable) {
        let mut tree = tree_with_root(gpu);
        assert_eq!(unsafe { with_rmapi_lock(|| tree.write_pte_2m(va, pte)) }, HugeMapResult::Mapped);
        let p0 = tree.find_dir0(va).unwrap();
        let page = tree.pages.as_slice()[p0];
        assert!(page.vid() && page.cpu.is_null(), "PDE0 is not a video-memory table");
        let slot = tree.indices(va).3;
        assert_eq!(fake_vid_mem::rd64(page.phys + u64::from(slot) * 16), pte);
        (tree, SemaphorePoolTable::new())
    }

    /// Map a 2 MiB page in video memory, then write one 4 KiB PTE inside it. The other 511 entries keep the
    /// original pages. Fails while `read64` returns 0 for a null `cpu`: that write takes the empty-entry path
    /// and drops the other pages.
    #[test]
    fn video_pde0_write_4k_splits_and_keeps_the_other_pages() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        let _vid = fake_vid_mem::install(GPU, 1, 16);
        let _tlb = allow_split_tlb();
        let pte = pte_2m(0x20_0000);
        let (mut tree, mut pools) = tree_with_vid_2m(GPU, VA, pte);
        let new_pte = pte_2m(0x99_0000);
        let result = unsafe {
            with_rmapi_lock(|| {
                let p0 = tree.find_dir0(VA).unwrap();
                let slot = tree.indices(VA).3;
                let mut entry = Pde0Slot::new(&mut tree, p0, slot, SplitTlb::Locked);
                let result = pde0_split::write_4k(&mut entry, 7, new_pte);
                assert!(entry.landed);
                result
            })
        };
        assert_eq!(result, Write4k::Split);
        let table = tree.find_child(tree.find_dir0(VA).unwrap(), tree.indices(VA).3).unwrap();
        for i in 0..512u16 {
            let want = if i == 7 { new_pte } else { mmu_v2::split_2m_pte(pte, usize::from(i)) };
            assert_eq!(table_word(&tree, table, i), want, "page {i}");
        }
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    /// Map a 2 MiB page, unmap one 4 KiB page inside it, then split by writing a different page. The unmapped
    /// page is the only inherited page cleared. Fails while `read64` returns 0: the unmap is `NotMapped` and
    /// the later write does not keep the other pages.
    #[test]
    fn video_pde0_unmap_4k_is_cleared_by_the_split() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        let _vid = fake_vid_mem::install(GPU, 1, 16);
        let _tlb = allow_split_tlb();
        let pte = pte_2m(0x20_0000);
        let (mut tree, mut pools) = tree_with_vid_2m(GPU, VA, pte);
        let unmapped = unsafe {
            with_rmapi_lock(|| {
                let p0 = tree.find_dir0(VA).unwrap();
                let slot = tree.indices(VA).3;
                let mut entry = Pde0Slot::new(&mut tree, p0, slot, SplitTlb::Locked);
                pde0_split::unmap_4k(&mut entry, 7)
            })
        };
        assert_eq!(unmapped, pde0_split::Unmap4k::Recorded);
        assert!(tree.find_child(tree.find_dir0(VA).unwrap(), tree.indices(VA).3).is_none());
        let new_pte = pte_2m(0x99_0000);
        let result = unsafe {
            with_rmapi_lock(|| {
                let p0 = tree.find_dir0(VA).unwrap();
                let slot = tree.indices(VA).3;
                let mut entry = Pde0Slot::new(&mut tree, p0, slot, SplitTlb::Locked);
                let result = pde0_split::write_4k(&mut entry, 3, new_pte);
                assert!(entry.landed);
                result
            })
        };
        assert_eq!(result, Write4k::Split);
        let table = tree.find_child(tree.find_dir0(VA).unwrap(), tree.indices(VA).3).unwrap();
        for i in 0..512u16 {
            let want = match i {
                3 => new_pte,
                7 => 0,
                _ => mmu_v2::split_2m_pte(pte, usize::from(i)),
            };
            assert_eq!(table_word(&tree, table, i), want, "page {i}");
        }
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    /// A video read that fails is not an empty PDE0. `write_4k` and `unmap_4k` return an error and leave the
    /// 2 MiB PTE where it was.
    #[test]
    fn video_pde0_unreadable_refuses_write_4k_and_unmap_4k() {
        const GPU: u32 = 7;
        const VA: u64 = 0x2_0000_0000;
        let _vid = fake_vid_mem::install(GPU, 1, 16);
        let pte = pte_2m(0x20_0000);
        let (mut tree, mut pools) = tree_with_vid_2m(GPU, VA, pte);
        let before = fake_vid_mem::with(|fake| fake.words.clone());
        let pages = tree.pages.len();
        fake_vid_mem::with(|fake| fake.fail_reads = true);
        let (wrote, unmapped) = unsafe {
            with_rmapi_lock(|| {
                let p0 = tree.find_dir0(VA).unwrap();
                let slot = tree.indices(VA).3;
                let mut entry = Pde0Slot::new(&mut tree, p0, slot, SplitTlb::Locked);
                let wrote = pde0_split::write_4k(&mut entry, 7, pte_2m(0x99_0000));
                let unmapped = pde0_split::unmap_4k(&mut entry, 7);
                (wrote, unmapped)
            })
        };
        assert_eq!(wrote, Write4k::Unreadable);
        assert_eq!(unmapped, pde0_split::Unmap4k::Unreadable);
        assert_eq!(tree.pages.len(), pages);
        fake_vid_mem::with(|fake| assert_eq!(fake.words, before));
        unsafe { with_rmapi_lock(|| tree.destroy(&mut pools)) };
    }

    std::thread_local! {
        static TLB_FLUSHES: core::cell::RefCell<std::vec::Vec<(u32, bool)>> =
            const { core::cell::RefCell::new(std::vec::Vec::new()) };
        static TLB_FLUSH_OK: core::cell::Cell<bool> = const { core::cell::Cell::new(true) };
        /// When set, [`managed_tlb_flushed`] calls `flush_gpu_tlb` instead of the stub.
        pub(super) static REAL_GPU_TLB_FLUSH: core::cell::Cell<bool> =
            const { core::cell::Cell::new(false) };
    }

    /// [`managed_tlb_flushed`]: records the flush and returns what the test set.
    pub(super) fn managed_tlb_flush(gpu_id: u32, rmapi_lock_held: bool) -> bool {
        TLB_FLUSHES.with(|flushes| flushes.borrow_mut().push((gpu_id, rmapi_lock_held)));
        TLB_FLUSH_OK.with(core::cell::Cell::get)
    }

    #[test]
    fn managed_backing_stays_pending_until_a_tlb_flush_is_confirmed() {
        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let ranges = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        tree.gpu_id = 3;
        assert_eq!(tree.alloc_page(0), Some(0));
        assert_eq!(trees.push(tree), Some(0));
        let cpu_pages = unsafe { nv_rs_uvm_kvzalloc(mem::size_of::<*mut c_void>()) }.cast::<*mut c_void>();
        let (mut phys, mut cpu) = (0, ptr::null_mut());
        assert_eq!(unsafe { nv_rs_uvm_alloc_pt_page(&mut phys, &mut cpu) }, 0);
        unsafe { cpu_pages.write(cpu) };
        let range = ManagedRange {
            active: true,
            pending_free: false,
            owner: 1,
            closed_owner: 0,
            base: 0x2_0000_0000,
            pages: 1,
            cpu_pages,
        };
        let slot = ranges.push(range).unwrap();

        // Release flush times out. The worker's first flush does too, and asks to be run again.
        TLB_FLUSH_OK.with(|ok| ok.set(false));
        free_managed_range_slot(&mut ranges.as_mut_slice()[slot], true);
        assert!(unsafe { nv_rs_uvm_drain_deferred_frees() });
        let kept = ranges.as_slice()[slot];
        assert!(kept.pending_free && kept.cpu_pages == cpu_pages);
        assert!(TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire));

        // A confirmed flush frees the page and tells the worker to stop.
        TLB_FLUSH_OK.with(|ok| ok.set(true));
        assert!(!unsafe { nv_rs_uvm_drain_deferred_frees() });
        let freed = ranges.as_slice()[slot];
        assert!(!freed.pending_free && freed.cpu_pages.is_null());
        assert!(!TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire));
        assert_eq!(
            MANAGED_FLUSH_TRIES_LEFT.load(core::sync::atomic::Ordering::Acquire),
            MANAGED_FLUSH_WORKER_TRIES
        );
        assert_eq!(TLB_FLUSHES.with(|flushes| flushes.take()), [(3, true); 3]);

        // A flush that keeps failing stops the worker after the bound. The page stays.
        TLB_FLUSH_OK.with(|ok| ok.set(false));
        let (stuck, stuck_pages) = push_managed_page(ranges, 1, 0x2_0000_1000);
        free_managed_range_slot(&mut ranges.as_mut_slice()[stuck], true);
        for _ in 0..MANAGED_FLUSH_WORKER_TRIES {
            assert!(unsafe { nv_rs_uvm_drain_deferred_frees() });
        }
        assert!(!unsafe { nv_rs_uvm_drain_deferred_frees() });
        assert!(!unsafe { nv_rs_uvm_drain_deferred_frees() });
        let held = ranges.as_slice()[stuck];
        assert!(held.pending_free && held.cpu_pages == stuck_pages);
        assert!(TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire));

        // A later free arms the worker again. A confirmed flush then frees what was held.
        let (again, again_pages) = push_managed_page(ranges, 1, 0x2_0000_2000);
        free_managed_range_slot(&mut ranges.as_mut_slice()[again], true);
        assert!(unsafe { nv_rs_uvm_drain_deferred_frees() });
        assert!(ranges.as_slice()[stuck].cpu_pages == stuck_pages);
        assert!(ranges.as_slice()[again].cpu_pages == again_pages);
        TLB_FLUSH_OK.with(|ok| ok.set(true));
        assert!(!unsafe { nv_rs_uvm_drain_deferred_frees() });
        assert!(ranges.as_slice()[stuck].cpu_pages.is_null());
        assert!(ranges.as_slice()[again].cpu_pages.is_null());
        assert!(!TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire));

        ranges.clear_and_free();
        let mut pools = SemaphorePoolTable::new();
        trees.as_mut_slice()[0].destroy(&mut pools);
        trees.clear_and_free();
    }

    fn push_managed_page(
        ranges: &mut KernelVec<ManagedRange>,
        owner: usize,
        base: u64,
    ) -> (usize, *mut *mut c_void) {
        let cpu_pages =
            unsafe { nv_rs_uvm_kvzalloc(mem::size_of::<*mut c_void>()) }.cast::<*mut c_void>();
        let (mut phys, mut cpu) = (0, ptr::null_mut());
        assert_eq!(unsafe { nv_rs_uvm_alloc_pt_page(&mut phys, &mut cpu) }, 0);
        unsafe { cpu_pages.write(cpu) };
        let range = ManagedRange {
            active: true,
            pending_free: false,
            owner,
            closed_owner: 0,
            base,
            pages: 1,
            cpu_pages,
        };
        (ranges.push(range).unwrap(), cpu_pages)
    }

    /// Drops the real-flush flag, releases a page the drain kept, and clears the globals these tests use.
    struct RealFlushGuard;
    impl Drop for RealFlushGuard {
        fn drop(&mut self) {
            release_real_flush_fixture();
        }
    }

    fn release_real_flush_fixture() {
        REAL_GPU_TLB_FLUSH.with(|flag| flag.set(false));
        TLB_FLUSH_OK.with(|ok| ok.set(true));
        TLB_FLUSHES.with(|flushes| flushes.borrow_mut().clear());
        arm_managed_flush_worker();
        let _ = unsafe { nv_rs_uvm_drain_deferred_frees() };
        let ranges = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        ranges.clear_and_free();
        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let mut pools = SemaphorePoolTable::new();
        for tree in trees.as_mut_slice() {
            if tree.active {
                tree.destroy(&mut pools);
            }
        }
        trees.clear_and_free();
        crate::ga10x::reset_slots_for_test();
        TLB_FLUSH_PENDING.store(false, core::sync::atomic::Ordering::Release);
    }

    /// An active tree plus one managed page already waiting on a confirmed flush for `owner`.
    fn stage_pending_managed_for_owner(gpu_id: u32, owner: usize) -> *mut *mut c_void {
        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let ranges = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        assert!(trees.is_empty() && ranges.is_empty());
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = owner;
        tree.gpu_id = gpu_id;
        assert_eq!(tree.alloc_page(0), Some(0));
        tree.root_phys = 0x1000;
        assert_eq!(trees.push(tree), Some(0));
        let (slot, pages) = push_managed_page(ranges, owner, 0x2_0000_0000);
        let range = &mut ranges.as_mut_slice()[slot];
        range.active = false;
        range.pending_free = true;
        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
        arm_managed_flush_worker();
        TLB_FLUSHES.with(|flushes| flushes.borrow_mut().clear());
        pages
    }

    fn stage_pending_managed(gpu_id: u32) -> *mut *mut c_void {
        stage_pending_managed_for_owner(gpu_id, 1)
    }

    fn pending_page_kept(pages: *mut *mut c_void) -> bool {
        let ranges = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let kept = ranges.as_slice()[0];
        kept.pending_free
            && kept.cpu_pages == pages
            && TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire)
            && TLB_FLUSHES.with(|flushes| flushes.borrow().is_empty())
    }

    #[test]
    fn unconfirmed_none_flush_keeps_tlb_pending_and_managed_backing() {
        const GPU: u32 = 0x00e1;
        let _guard = RealFlushGuard;
        crate::ga10x::reset_slots_for_test();
        REAL_GPU_TLB_FLUSH.with(|flag| flag.set(true));

        // No GA10x slot: `ga10x_flush` is `None`, and there is no pre-GSP engine to flush.
        let pages = stage_pending_managed(GPU);
        let retry = unsafe { nv_rs_uvm_drain_deferred_frees() };
        assert!(
            pending_page_kept(pages),
            "unconfirmed flush cleared pending backing"
        );
        assert!(retry);

        // Slot left ACTIVE (`ENDING`) and the stop is not finished. Same rule.
        release_real_flush_fixture();
        crate::ga10x::set_gsp_slot_for_test(GPU, false);
        REAL_GPU_TLB_FLUSH.with(|flag| flag.set(true));
        let pages = stage_pending_managed(GPU);
        let retry = unsafe { nv_rs_uvm_drain_deferred_frees() };
        assert!(
            pending_page_kept(pages),
            "unconfirmed flush cleared pending backing"
        );
        assert!(retry);

        // A FREE slot is not a confirmed flush. Same rule.
        release_real_flush_fixture();
        crate::ga10x::set_gsp_slot_for_test(GPU, true);
        REAL_GPU_TLB_FLUSH.with(|flag| flag.set(true));
        let pages = stage_pending_managed(GPU);
        let retry = unsafe { nv_rs_uvm_drain_deferred_frees() };
        assert!(
            pending_page_kept(pages),
            "unconfirmed flush cleared pending backing"
        );
        assert!(retry);
    }

    static mut FILE_CLOSE_FIXTURE: UvmFile = UvmFile::new();

    /// Unconfirmed flush keeps the page. `nv_rs_uvm_file_release` returns it only once the tree
    /// is retired: `release_file` ends in `drain_deferred_tlb_and_frees`, which frees pending
    /// backing when no active tree still fails its flush. A completed close reaches
    /// `SysmemPageTree::destroy` only after that flush is confirmed, so release while the tree
    /// is still active must keep the page.
    #[test]
    fn unconfirmed_flush_keeps_backing_and_file_close_releases_it() {
        const GPU: u32 = 0x00e1;
        let _guard = RealFlushGuard;
        crate::ga10x::reset_slots_for_test();
        REAL_GPU_TLB_FLUSH.with(|flag| flag.set(true));
        let file_ptr = ptr::addr_of_mut!(FILE_CLOSE_FIXTURE);
        let pages = stage_pending_managed_for_owner(GPU, file_ptr as usize);
        assert!(unsafe { nv_rs_uvm_drain_deferred_frees() });
        assert!(
            pending_page_kept(pages),
            "unconfirmed flush cleared pending backing"
        );

        unsafe { nv_rs_uvm_file_release(file_ptr) };
        assert!(
            pending_page_kept(pages),
            "file release freed backing while its tree was still active"
        );
        {
            let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
            let ranges = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
            assert_eq!(trees.as_slice()[0].owner, KEPT_OWNER);
            assert_ne!(trees.as_slice()[0].closed_owner, 0);
            assert_eq!(ranges.as_slice()[0].owner, KEPT_OWNER);
            assert_eq!(
                ranges.as_slice()[0].closed_owner,
                trees.as_slice()[0].closed_owner
            );
        }

        {
            let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
            let pools = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
            trees.as_mut_slice()[0].destroy(pools);
        }
        unsafe { nv_rs_uvm_file_release(file_ptr) };
        let ranges = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let freed = ranges.as_slice()[0];
        assert!(
            !freed.pending_free && freed.cpu_pages.is_null(),
            "file close did not release backing"
        );
        assert!(!TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn pending_split_invalidate_is_isolated_per_pde0_slot_and_clears_on_root_invalidate() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));

        // Populate two distinct PDE0 windows: slot 0 (`va_a = 0`) with a 2 MiB PTE, and
        // slot 1 (`va_b = 2 MiB`) with an existing 4 KiB subtable. Also a 3rd window (`va_c = 4 MiB`).
        let va_a = 0u64;
        let va_b = PAGE_2M;
        let va_c = 2 * PAGE_2M;
        assert_eq!(
            tree.write_pte_2m(
                va_a,
                mmu_v2::make_pte_4k_kind(
                    0x10_0000,
                    false,
                    Protection::ReadWriteAtomic,
                    false,
                    mmu_v2::PTE_KIND_PITCH,
                ),
            ),
            HugeMapResult::Mapped
        );
        assert!(tree.write_pte_4k(
            va_b,
            mmu_v2::make_pte_4k_kind(
                0x20_0000,
                false,
                Protection::ReadWriteAtomic,
                false,
                mmu_v2::PTE_KIND_PITCH,
            ),
        ));
        assert_eq!(
            tree.write_pte_2m(
                va_c,
                mmu_v2::make_pte_4k_kind(
                    0x30_0000,
                    false,
                    Protection::ReadWriteAtomic,
                    false,
                    mmu_v2::PTE_KIND_PITCH,
                ),
            ),
            HugeMapResult::Mapped
        );

        let p0 = tree.find_dir0(va_a).unwrap();
        let slot_a = tree.indices(va_a).3;
        let slot_b = tree.indices(va_b).3;
        let slot_c = tree.indices(va_c).3;
        assert_ne!(slot_a, slot_b);
        assert_ne!(slot_a, slot_c);

        // Simulate a failed 2nd split invalidate on slot A only.
        tree.set_pending_split_slot(p0, slot_a, true);
        assert!(tree.pending_split_slot(p0, slot_a));
        assert!(!tree.pending_split_slot(p0, slot_b));

        // Replayable-fault style write (`SplitTlb::Unavailable`) into unrelated slot B's 4 KiB
        // table must succeed without requiring split privileges.
        assert!(tree.map_page_4k_in(
            va_b + PAGE_4K,
            0x20_1000,
            Protection::ReadWriteAtomic,
            false,
            SplitTlb::Unavailable,
        ));
        assert!(tree.pending_split_slot(p0, slot_a));

        // A table-less `unmap_2m` on unrelated slot C clears only slot C, leaving slot A pending.
        {
            let mut entry_c = Pde0Slot::new(&mut tree, p0, slot_c, SplitTlb::Unavailable);
            pde0_split::unmap_2m(&mut entry_c);
        }
        assert!(tree.pending_split_slot(p0, slot_a));

        // A successful root-level invalidate clears all pending split slots together.
        tree.clear_all_pending_splits();
        assert!(!tree.pending_split_slot(p0, slot_a));
        assert!(!tree.has_pending_splits);
        tree.destroy(&mut pools);
        pools.pools.clear_and_free();
    }

    #[test]
    fn detached_quarantine_stays_blocked_after_tlb_flush_and_unconfirmed_unset_holds_tree() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        tree.token = (0xc1d0_0001u64 << 32) | 0x5c00_0038u64;
        assert_eq!(tree.alloc_page(0), Some(0));

        // Unconfirmed UNSET during quarantine keeps the VA space held, sets tlb_rollback_pending,
        // and blocks ensure_ready() even after a TLB flush clears tlb_rollback_pending.
        let outcome = quarantine_tree_with(&mut tree, true, |_, _, _| status::BUSY_RETRY);
        assert_eq!(outcome, QuarantineOutcome::UnconfirmedUnset);
        assert_eq!(tree.hold, TreeHold::Unstopped);
        assert!(tree.tlb_rollback_pending);
        assert!(!tree.pdb_detached);
        assert!(tree.quarantine_unset_pending);
        assert!(tree.is_quarantined());
        tree.tlb_rollback_pending = false;
        assert!(tree.is_quarantined());
        assert_eq!(tree.ensure_ready(), Err(status::INVALID_STATE));
        assert!(!retry_live_quarantine_unset(&mut tree, |_, _, _| status::BUSY_RETRY));
        assert!(tree.quarantine_unset_pending);
        assert!(retry_live_quarantine_unset(&mut tree, |_, _, _| status::OK));
        assert!(tree.pdb_detached);
        assert!(!tree.quarantine_unset_pending);

        // Teardown ownership (`finish_va_space_removal`) and kept ownership (`close_owner`)
        // clear `quarantine_unset_pending` so live-quarantine retry never runs on `token == 0`.
        tree.pdb_detached = false;
        tree.quarantine_unset_pending = true;
        tree.finish_va_space_removal(
            status::OK,
            &mut pools,
            |_, _, _, _| true,
            |_, _| Ok(()),
        );
        assert!(!tree.quarantine_unset_pending);
        assert_eq!(tree.hold, TreeHold::PendingRootRetirement);
        assert!(retry_live_quarantine_unset(&mut tree, |_, _, _| unreachable!()));

        tree.hold = TreeHold::Unstopped;
        tree.token = (0xc1d0_0001u64 << 32) | 0x5c00_0038u64;
        tree.quarantine_unset_pending = true;
        assert!(!tree.close_owner(&mut pools, |_, _| Ok(())));
        assert!(!tree.quarantine_unset_pending);
        assert_eq!(tree.hold, TreeHold::Kept);
        assert!(retry_live_quarantine_unset(&mut tree, |_, _, _| unreachable!()));

        // Confirmed UNSET detaches the PDB: clearing tlb_rollback_pending alone does NOT reopen
        // the VA space (`ensure_ready` still rejects until `pdb_detached` is cleared by rebind).
        tree.hold = TreeHold::Normal;
        tree.token = (0xc1d0_0001u64 << 32) | 0x5c00_0038u64;
        let outcome2 = quarantine_tree_with(&mut tree, true, |_, _, _| status::OK);
        assert_eq!(outcome2, QuarantineOutcome::Confirmed);
        assert!(tree.pdb_detached);
        assert!(!tree.quarantine_unset_pending);
        assert!(tree.tlb_rollback_pending);
        tree.tlb_rollback_pending = false;
        assert!(tree.is_quarantined());
        assert_eq!(tree.ensure_ready(), Err(status::INVALID_STATE));
        tree.pdb_detached = false;
        assert_eq!(tree.ensure_ready(), Ok(()));

        tree.destroy(&mut pools);
        pools.pools.clear_and_free();
    }

    #[test]
    fn partial_map_peer_bar1_failure_uses_checked_rollback() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));

        let _attrs = MappingAttributes {
            gpu_uuid: [0; 16],
            mapping_type: 0,
            caching_type: 0,
            format_type: 0,
            element_bits: 0,
            compression_type: 0,
        };
        // Normal 4 KiB BAR1 mapping works and returns Ok(()), leaving flush to checked rollback helper.
        assert_eq!(
            map_peer_bar1(&mut tree, 0, 0x10_0000, PAGE_4K, Protection::ReadWrite),
            Ok(())
        );
        assert_ne!(read_pte(&tree, 0), 0);
        // Simulate failed flush on completion -> PTE is cleared and tree marked pending.
        let st = finish_or_rollback_external_map_with(&mut tree, 0, PAGE_4K, None, |_| {
            Err(nv_rs_core::rmapi::status::TIMEOUT)
        });
        assert_eq!(st, nv_rs_core::rmapi::status::TIMEOUT);
        assert_eq!(read_pte(&tree, 0), 0);
        assert!(tree.tlb_rollback_pending);

        // Inactive tree fails write_pte_4k on first page and returns (0, NO_MEMORY).
        tree.active = false;
        assert_eq!(
            map_peer_bar1(&mut tree, 0, 0x10_0000, PAGE_4K, Protection::ReadWrite),
            Err((0, status::NO_MEMORY))
        );

        tree.active = true;
        tree.destroy(&mut pools);
        pools.pools.clear_and_free();
    }

    #[test]
    fn external_map_rollback_tracks_failed_flush_and_recovers_on_next_flush() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));

        let va = 0u64;
        let pte = mmu_v2::make_pte_4k_kind(
            0x40_0000,
            false,
            Protection::ReadWriteAtomic,
            false,
            mmu_v2::PTE_KIND_PITCH,
        );
        assert!(tree.write_pte_4k(va, pte));

        // Single timeout: initial flush fails, rollback flush succeeds -> PTE cleared, not pending.
        let st = finish_or_rollback_external_map_with(&mut tree, va, PAGE_4K, None, {
            let mut calls = 0;
            move |_| {
                calls += 1;
                if calls == 1 {
                    Err(nv_rs_core::rmapi::status::TIMEOUT)
                } else {
                    Ok(())
                }
            }
        });
        assert_eq!(st, nv_rs_core::rmapi::status::TIMEOUT);
        assert_eq!(read_pte(&tree, va), 0);
        assert!(!tree.tlb_rollback_pending);

        // Double timeout: initial + rollback flushes both fail -> PTE cleared, tree blocked.
        assert!(tree.write_pte_4k(va, pte));
        let st = finish_or_rollback_external_map_with(&mut tree, va, PAGE_4K, None, |_| {
            Err(nv_rs_core::rmapi::status::TIMEOUT)
        });
        assert_eq!(st, nv_rs_core::rmapi::status::TIMEOUT);
        assert_eq!(read_pte(&tree, va), 0);
        assert!(tree.tlb_rollback_pending);

        // Partial map failure followed by failed rollback flush also blocks further tree use.
        assert!(tree.write_pte_4k(va, pte));
        let st = finish_or_rollback_external_map_with(
            &mut tree,
            va,
            PAGE_4K,
            Some(status::NO_MEMORY),
            |_| Err(nv_rs_core::rmapi::status::TIMEOUT),
        );
        assert_eq!(st, status::NO_MEMORY);
        assert_eq!(read_pte(&tree, va), 0);
        assert!(tree.tlb_rollback_pending);

        tree.destroy(&mut pools);
        pools.pools.clear_and_free();
    }

    #[test]
    fn batched_sysmem_and_vram_4k_maps_span_windows_and_rollback_cleanly() {
        let mut pools = SemaphorePoolTable::new();
        let mut tree = SysmemPageTree::new();
        tree.active = true;
        tree.owner = 1;
        assert_eq!(tree.alloc_page(0), Some(0));

        // 1. Cross a 2 MiB window boundary with >64 pages starting at an unaligned offset (0x1f_8000):
        //    first window takes 8 pages (0x1f_8000..0x20_0000), second window takes 70 pages (64 + 6).
        let base = PAGE_2M - 8 * PAGE_4K;
        let total_pages = 78u64;
        let length = total_pages * PAGE_4K;
        let mut batch_lens = [0usize; 4];
        let mut batch_count = 0usize;
        let res = map_external_sysmem_batched(
            &mut tree,
            base,
            length,
            Protection::ReadWriteAtomic,
            false,
            mmu_v2::PTE_KIND_PITCH,
            |start, out| {
                batch_lens[batch_count] = out.len();
                batch_count += 1;
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = 0x1_0000_0000 + (start + i as u64) * PAGE_4K;
                }
                true
            },
        );
        assert_eq!(res, Ok(()));
        assert_eq!(batch_count, 3);
        assert_eq!(&batch_lens[..3], &[8, 64, 6]);
        for i in 0..total_pages {
            let expected = mmu_v2::make_pte_4k_kind(
                0x1_0000_0000 + i * PAGE_4K,
                false,
                Protection::ReadWriteAtomic,
                false,
                mmu_v2::PTE_KIND_PITCH,
            );
            assert_eq!(read_pte(&tree, base + i * PAGE_4K), expected);
        }
        // Untouched neighbors on both sides remain 0.
        assert_eq!(read_pte(&tree, base - PAGE_4K), 0);
        assert_eq!(read_pte(&tree, base + length), 0);

        // 2. Mid-range DMA lookup failure reports exact already-mapped prefix for rollback.
        let base2 = 4 * PAGE_2M;
        let mut call_idx = 0usize;
        let err = map_external_sysmem_batched(
            &mut tree,
            base2,
            100 * PAGE_4K,
            Protection::ReadWrite,
            true,
            mmu_v2::PTE_KIND_PITCH,
            |start, out| {
                call_idx += 1;
                if call_idx == 2 {
                    return false;
                }
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = 0x2_0000_0000 + (start + i as u64) * PAGE_4K;
                }
                true
            },
        );
        assert_eq!(
            err,
            Err(ExternalHostMapFailure {
                status: status::INVALID_ARGUMENT,
                stage: c"host-dma",
                mapped_bytes: 64 * PAGE_4K,
            })
        );

        // 3. Partial unmap across the 2 MiB window boundary zeroes only [start..end) via zero64_batch.
        tree.unmap_range(base + 2 * PAGE_4K, 10 * PAGE_4K);
        assert_ne!(read_pte(&tree, base), 0);
        assert_ne!(read_pte(&tree, base + PAGE_4K), 0);
        for i in 2..12u64 {
            assert_eq!(read_pte(&tree, base + i * PAGE_4K), 0);
        }
        assert_ne!(read_pte(&tree, base + 12 * PAGE_4K), 0);

        // 4. Batched VRAM 4 KiB run (>64 pages, local and peer VRAM) writes exact PTEs.
        let vram_va = 8 * PAGE_2M + 3 * PAGE_4K;
        let written = map_vram_4k_run(
            &mut tree,
            vram_va,
            0x8000_0000,
            130,
            false,
            0,
            Protection::ReadWriteAtomic,
            true,
            mmu_v2::PTE_KIND_PITCH,
        );
        assert_eq!(written, 130);
        for i in 0..130u64 {
            let expected = mmu_v2::make_pte_4k_kind(
                0x8000_0000 + i * PAGE_4K,
                true,
                Protection::ReadWriteAtomic,
                true,
                mmu_v2::PTE_KIND_PITCH,
            );
            assert_eq!(read_pte(&tree, vram_va + i * PAGE_4K), expected);
        }
        let peer_va = 10 * PAGE_2M;
        let peer_written = map_vram_4k_run(
            &mut tree,
            peer_va,
            0x9000_0000,
            70,
            true,
            2,
            Protection::ReadWrite,
            false,
            mmu_v2::PTE_KIND_PITCH,
        );
        assert_eq!(peer_written, 70);
        for i in 0..70u64 {
            let expected = mmu_v2::make_pte_peer_4k_kind(
                0x9000_0000 + i * PAGE_4K,
                2,
                Protection::ReadWrite,
                false,
                mmu_v2::PTE_KIND_PITCH,
            );
            assert_eq!(read_pte(&tree, peer_va + i * PAGE_4K), expected);
        }

        // Full 2 MiB unmap clears all 512 entries of the 4 KiB table via zero64_batch.
        tree.unmap_range(peer_va, PAGE_2M);
        for i in 0..70u64 {
            assert_eq!(read_pte(&tree, peer_va + i * PAGE_4K), 0);
        }

        // 5. Partial unmap under a valid 2 MiB PTE still records unmapped pages (pde0_split contract),
        //    and full 2 MiB unmap clears both PDE0 halves via zero64_batch(2) and drops the record.
        let huge_va = 12 * PAGE_2M;
        let huge_pte = mmu_v2::make_pte_4k_kind(
            0x4000_0000,
            true,
            Protection::ReadWriteAtomic,
            true,
            mmu_v2::PTE_KIND_PITCH,
        );
        assert_eq!(tree.write_pte_2m(huge_va, huge_pte), HugeMapResult::Mapped);
        tree.unmap_range(huge_va + 5 * PAGE_4K, 3 * PAGE_4K);
        let p0 = tree.find_dir0(huge_va).expect("pde0 dir");
        let i0 = tree.indices(huge_va).3;
        let rec = tree.unmapped_record(p0, i0).expect("unmapped record");
        assert_eq!(tree.unmapped.as_slice()[rec].pages[0], (1 << 5) | (1 << 6) | (1 << 7));
        tree.unmap_range(huge_va, PAGE_2M);
        assert_eq!(tree.read64(p0, u32::from(i0) * 16), Some(0));
        assert_eq!(tree.read64(p0, u32::from(i0) * 16 + 8), Some(0));
        assert_eq!(tree.unmapped_record(p0, i0), None);

        tree.destroy(&mut pools);
        pools.pools.clear_and_free();
    }
}
