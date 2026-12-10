//! Direct bring-up option `bringup_bar1`: the GV100 BAR1 bring-up of
//! KernelBus PostLoad (core `mmu::bar1_setup`: page levels, instance block,
//! bind of register 0x1704), a proof that the bound space works without
//! userspace, and the unload (KernelBus PreUnload: destroy and unbind).
//!
//! It runs inside the BAR2 step of `adapter_start::bar2_bringup`, after the
//! selected level's own steps returned and before the BAR2 teardown, so it
//! needs `bringup >= 4`. The original makes the same accesses in PostLoad
//! with the engines still loaded; none of them depends on a loaded engine
//! (BAR2 memory, the MMU invalidate registers, the flush register, 0x1704
//! and 0x1710), and running after the levels' own unloads leaves the
//! hardware-verified sequences of levels 1 to 9 as they are. The USERD base
//! 0x2254 belongs to the host load and is not written here.
//!
//! Placement. The page levels come from the heap model in the original's
//! order (`placement::bar1_levels`): the requests that share the top of the
//! internal heap at PostLoad are placed first on a fresh model (the PMU
//! instance block and the PMU's six page levels), so the root is the page
//! the original uses on the same board (0x7fdf77000 on the traced V100).
//! Eight pages are taken: three levels, up to four for the proof's mapping,
//! and the lowest as the page the proof maps. They are free framebuffer
//! memory to every level that ran before; nothing else is allocated.
//!
//! Proof. One page is mapped at a BAR1 address (`Space::map`, 4 KiB pages),
//! that address is mapped for the CPU through PCI resource 1
//! (`nv_rs_pci_bar1_*`), the same page is mapped at a BAR2 offset, and a
//! word is written and read through the three paths: BAR1 to BAR2, BAR2 to
//! BAR1, BAR1 to PRAMIN, PRAMIN to BAR1. The first two decide the result:
//! both go through the GPU MMU. The PRAMIN comparisons are noted only: the
//! original brackets its own PRAMIN/BAR2 test with the level-2 cache service
//! (`_nv041683rm`), which has no implementation here. The word is restored.
//!
//! End state. The mapping is removed, the space destroyed (every level
//! zeroed), 0x1704 unbound as KernelBus PreUnload leaves it, the BAR2
//! entries of this option made sparse again and the PRAMIN window register
//! restored. The instance block page and the eight heap pages keep what was
//! written last (zeros, the instance block words 0x200..0x20c).
use crate::{dma::LinuxDma, gpu::LockedGpuRegisters, nvdec_bringup::Storage};
use core::ffi::c_void;
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    dma::Backend,
    gpu::{
        acr_inputs::{FLUSH_ADDRESS_REGISTER, FLUSH_ADDRESS_SHIFT, FLUSH_BYTES},
        registers::RegisterIo,
    },
    mmu::{
        bar1_setup::{self, LevelRequest, Mapping, PageSize, Space},
        bar2_setup, placement,
    },
};

unsafe extern "C" {
    fn nv_rs_bringup_note(pci: *mut c_void, code: u32, value: u32);
    fn nv_rs_pci_bus_master(pci: *mut c_void, enabled: bool) -> i32;
    fn nv_rs_pci_bar1_bytes(pci: *mut c_void, bytes: *mut u64) -> i32;
    fn nv_rs_pci_bar1_map(pci: *mut c_void, offset: u64, bytes: u64) -> i32;
    fn nv_rs_pci_bar1_unmap(pci: *mut c_void);
    fn nv_rs_pci_bar1_read32(pci: *mut c_void, offset: u64, value: *mut u32) -> i32;
    fn nv_rs_pci_bar1_write32(pci: *mut c_void, offset: u64, value: u32) -> i32;
    #[cfg(not(nv_rs_edu_guest))]
    fn nv_rs_runtime_park_wait(pci: *mut c_void) -> i32;
    fn nv_rs_runtime_gr_reset_complete(pci: *mut c_void, rc: i32);
    fn nv_rs_runtime_hshub_get_args(pci: *mut c_void, out_cfg4: *mut u32);
    fn nv_rs_runtime_hshub_complete(pci: *mut c_void, rc: i32);
}

/// Note codes of this option. tools/run_hardware_first_open.py names them.
/// Stage reached: `STAGE_*` in the high half, 1 in the low half on failure.
pub(crate) const NOTE_STAGE: u32 = 0x4231_0001;
/// PCI size of BAR1 in MiB.
const NOTE_APERTURE: u32 = 0x4231_0002;
/// Root directory, in 4 KiB pages.
const NOTE_ROOT: u32 = 0x4231_0003;
/// Status of the bring-up (`Space::init`); 0x8000_0000 | status for a
/// device or provider error.
const NOTE_INIT: u32 = 0x4231_0004;
/// 0x1704 after the bind, then 0x1710.
const NOTE_BLOCK: u32 = 0x4231_0005;
const NOTE_BIND_STATUS: u32 = 0x4231_0006;
/// Address of the proof's mapping in the space, in 4 KiB pages.
const NOTE_MAP: u32 = 0x4231_0007;
/// Words read back: written through BAR1 and read through BAR2; written
/// through BAR2 and read through BAR1; BAR1 to PRAMIN; PRAMIN to BAR1.
const NOTE_BAR1_TO_BAR2: u32 = 0x4231_0008;
const NOTE_BAR2_TO_BAR1: u32 = 0x4231_0009;
const NOTE_BAR1_TO_PRAMIN: u32 = 0x4231_000a;
const NOTE_PRAMIN_TO_BAR1: u32 = 0x4231_000b;
const NOTE_UNMAP: u32 = 0x4231_000c;
const NOTE_DESTROY: u32 = 0x4231_000d;
/// 0x1704 after the unbind.
const NOTE_BLOCK_AFTER: u32 = 0x4231_000e;
/// 0 when the bind completed and both MMU comparisons were equal and the
/// teardown completed; else a `RESULT_*` value.
const NOTE_RESULT: u32 = 0x4231_000f;
/// 0x1704 at entry.
const NOTE_BLOCK_BEFORE: u32 = 0x4231_0010;
/// The page the proof maps, in 4 KiB pages.
const NOTE_DATA_PAGE: u32 = 0x4231_0011;

pub(crate) const STAGE_NOT_RUN: u32 = 0xffff_0000;
const STAGE_INPUTS: u32 = 0x0001_0000;
const STAGE_ZERO: u32 = 0x0002_0000;
const STAGE_INIT: u32 = 0x0003_0000;
const STAGE_MAP: u32 = 0x0004_0000;
const STAGE_PROOF: u32 = 0x0005_0000;
const STAGE_UNMAP: u32 = 0x0006_0000;
const STAGE_DESTROY: u32 = 0x0007_0000;
const STAGE_UNBIND: u32 = 0x0008_0000;

const RESULT_PASS: u32 = 0;
const RESULT_INPUTS: u32 = 1;
const RESULT_INIT: u32 = 2;
const RESULT_MAP: u32 = 3;
const RESULT_COMPARE: u32 = 4;
const RESULT_TEARDOWN: u32 = 5;

/// Words of the proof.
pub(crate) const WORD_BAR1: u32 = 0xb1a5_0001;
pub(crate) const WORD_BAR2: u32 = 0xb2a5_0002;
pub(crate) const WORD_PRAMIN: u32 = 0xb3a5_0003;

const PAGE: u64 = 0x1000;
const PRAMIN_WINDOW_REGISTER: u32 = 0x1700;
const PRAMIN: u32 = 0x70_0000;
/// Pages taken from the heap model.
const POOL: usize = 8;
/// BAR2 mappings this option makes at most: the instance block, seven
/// levels and pieces, the proof's page.
const BAR2_SLOTS: u32 = 12;
/// First BAR2 offset used. Offset 0 is the BAR2 test page's place.
const BAR2_BASE: u32 = 0x1000;

fn failure(status: NvStatus) -> u32 {
    0x8000_0000 | status.0
}

struct Bar1Io<'a> {
    registers: &'a mut LockedGpuRegisters,
    default_us: u32,
    deadline_ns: u64,
    /// Pages of the pool, highest first, and which are in use.
    pool: [u64; POOL],
    used: [bool; POOL],
    /// BAR2 offsets handed out.
    placed: u32,
    /// First BAR2 offset used by this instance (`BAR2_BASE` or `BAR2_BASE_RUNTIME`).
    bar2_base: u32,
}
impl Bar1Io<'_> {
    fn pci(&self) -> *mut c_void {
        self.registers.pci_token()
    }
    fn note(&self, code: u32, value: u32) {
        unsafe { nv_rs_bringup_note(self.pci(), code, value) };
    }
    fn bar1_read(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let mut value = 0;
        match unsafe { nv_rs_pci_bar1_read32(self.pci(), u64::from(offset), &mut value) } {
            0 => Ok(value),
            _ => Err(NvStatus(0xffff)),
        }
    }
    fn bar1_write(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        match unsafe { nv_rs_pci_bar1_write32(self.pci(), u64::from(offset), value) } {
            0 => Ok(()),
            _ => Err(NvStatus(0xffff)),
        }
    }
    /// A word of framebuffer memory through the PRAMIN window, with the
    /// window register put back.
    fn pramin(&mut self, address: u64, store: Option<u32>) -> Result<u32, NvStatus> {
        let saved = self.registers.read32(PRAMIN_WINDOW_REGISTER)?;
        self.registers
            .write32(PRAMIN_WINDOW_REGISTER, (address >> 16) as u32)?;
        let offset = PRAMIN + (address & 0xffff) as u32;
        let outcome = match store {
            Some(value) => self.registers.write32(offset, value).map(|()| value),
            None => self.registers.read32(offset),
        };
        self.registers.write32(PRAMIN_WINDOW_REGISTER, saved)?;
        outcome
    }
}
impl bar2_setup::Io for Bar1Io<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.registers.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.registers.write32(offset, value)
    }
    fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        crate::bar2_io::read32(self.pci(), offset)
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        crate::bar2_io::write32(self.pci(), offset, value)
    }
    /// The mappings are uncached, so stores are not buffered.
    fn write_combine_flush(&mut self) {}
    fn timeout_start(&mut self, _wait: bar2_setup::Wait) {
        self.deadline_ns = crate::clock::LinuxClock
            .monotonic_ns()
            .saturating_add(u64::from(self.default_us) * 1000);
    }
    fn timeout_check(&mut self, _wait: bar2_setup::Wait) -> NvStatus {
        if crate::clock::LinuxClock.monotonic_ns() < self.deadline_ns {
            NvStatus::OK
        } else {
            bar2_setup::TIMEOUT
        }
    }
    /// Not used by the BAR1 module.
    fn l2_invalidate_evict(&mut self, _flags: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}
impl bar1_setup::Io for Bar1Io<'_> {
    /// The original copies bytes; the same bytes go out as 32-bit stores.
    fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus> {
        if offset & 3 != 0 || bytes.len() & 3 != 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let len = u32::try_from(bytes.len()).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
        if offset.checked_add(len).is_none() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        for (index, word) in bytes.chunks_exact(4).enumerate() {
            let value = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            bar2_setup::Io::bar2_write32(self, offset + 4 * index as u32, value)?;
        }
        Ok(())
    }
    fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus> {
        if offset & 3 != 0 || bytes & 3 != 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if offset.checked_add(bytes).is_none() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let word = u32::from_le_bytes([value; 4]);
        let mut done = 0;
        while done < bytes {
            bar2_setup::Io::bar2_write32(self, offset + done, word)?;
            done += 4;
        }
        Ok(())
    }
    fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus> {
        bar2_setup::Io::bar2_write32(self, offset, value as u32)?;
        bar2_setup::Io::bar2_write32(self, offset + 4, (value >> 32) as u32)
    }
    /// The highest free page of the pool, which is what the heap gives for
    /// consecutive 4 KiB requests.
    fn allocate_level(&mut self, _: LevelRequest) -> Result<Result<u64, NvStatus>, NvStatus> {
        let mut index = 0;
        while index < POOL {
            if !self.used[index] {
                self.used[index] = true;
                return Ok(Ok(self.pool[index]));
            }
            index += 1;
        }
        Ok(Err(NvStatus(0x51)))
    }
    fn release_level(&mut self, address: u64) -> Result<(), NvStatus> {
        let mut index = 0;
        while index < POOL {
            if self.pool[index] == address && self.used[index] {
                self.used[index] = false;
                return Ok(());
            }
            index += 1;
        }
        Err(NvStatus::INVALID_ARGUMENT)
    }
    /// Offsets are handed out once and upwards; the entries are made sparse
    /// again at the end of the option.
    fn bar2_place(&mut self, bytes: u32) -> Result<u32, NvStatus> {
        if u64::from(bytes) != PAGE || self.placed >= BAR2_SLOTS {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let offset = self.bar2_base + self.placed * PAGE as u32;
        self.placed += 1;
        Ok(offset)
    }
    fn bar2_drop(&mut self, _offset: u32, _bytes: u32) -> Result<(), NvStatus> {
        Ok(())
    }
    fn bind_timeout_start(&mut self) {
        bar2_setup::Io::timeout_start(self, bar2_setup::Wait::Bind);
    }
    fn bind_timeout_check(&mut self) -> NvStatus {
        bar2_setup::Io::timeout_check(self, bar2_setup::Wait::Bind)
    }
}

/// The pages of this option from a fresh heap model: after the requests the
/// original holds at KernelBus PostLoad at the top of the internal heap
/// (the PMU instance block, then the PMU's six page levels), the three
/// BAR1 levels and five more pages, highest first.
fn pool(computed: &placement::Placement) -> Option<[u64; POOL]> {
    let mut heap = computed.heap_after_test().ok()?;
    placement::init_locked(
        &mut heap,
        placement::InitLockedRequests {
            wpr: None,
            wpr_shadow: false,
            pmu_instance_block: true,
            pmu_surface_bytes: None,
        },
    )
    .ok()?;
    let mut held = 0;
    while held < 6 {
        heap.allocate(placement::PAGE_LEVEL_REQUEST).ok()?;
        held += 1;
    }
    let levels = placement::bar1_levels(&mut heap).ok()?;
    let mut pages = [0u64; POOL];
    let mut index = 0;
    while index < POOL {
        pages[index] = if index < placement::BAR1_LEVELS {
            levels[index].address
        } else {
            heap.allocate(placement::PAGE_LEVEL_REQUEST).ok()?.address
        };
        // The module takes "the highest free page": the pool must descend.
        if index > 0 && pages[index] + PAGE != pages[index - 1] {
            return None;
        }
        index += 1;
    }
    Some(pages)
}

pub(crate) fn not_run(pci: *mut c_void) {
    unsafe { nv_rs_bringup_note(pci, NOTE_STAGE, STAGE_NOT_RUN) };
}

/// The proof: see the module text. Returns whether both MMU comparisons
/// were equal.
fn proof(io: &mut Bar1Io<'_>, page: u64, bar2: u32) -> Result<bool, NvStatus> {
    let saved = io.pramin(page, None)?;
    let outcome = (|| -> Result<bool, NvStatus> {
        io.bar1_write(0, WORD_BAR1)?;
        bar2_setup::flush_bus(io).map_err(|_| bar2_setup::TIMEOUT)?;
        let through_bar2 = bar2_setup::Io::bar2_read32(io, bar2)?;
        io.note(NOTE_BAR1_TO_BAR2, through_bar2);
        let through_pramin = io.pramin(page, None)?;
        io.note(NOTE_BAR1_TO_PRAMIN, through_pramin);
        bar2_setup::Io::bar2_write32(io, bar2, WORD_BAR2)?;
        bar2_setup::flush_bus(io).map_err(|_| bar2_setup::TIMEOUT)?;
        let through_bar1 = io.bar1_read(0)?;
        io.note(NOTE_BAR2_TO_BAR1, through_bar1);
        io.pramin(page, Some(WORD_PRAMIN))?;
        let after_pramin = io.bar1_read(0)?;
        io.note(NOTE_PRAMIN_TO_BAR1, after_pramin);
        Ok(through_bar2 == WORD_BAR1 && through_bar1 == WORD_BAR2)
    })();
    let restored = io.pramin(page, Some(saved));
    match outcome {
        Ok(matched) => {
            restored?;
            Ok(matched)
        }
        Err(err) => Err(err),
    }
}

/// Runs the option on the bound BAR2 space of `plan`. `Ok` only when the
/// bind completed, both MMU comparisons were equal and the teardown
/// completed.
#[inline(never)]
pub(crate) fn run(
    guard: &mut LockedGpuRegisters,
    plan: &bar2_setup::Plan,
    computed: &placement::Placement,
    default_us: u32,
) -> Result<(), i32> {
    let pci = guard.pci_token();
    let note = |code, value| unsafe { nv_rs_bringup_note(pci, code, value) };
    let mut aperture = 0u64;
    let sized = unsafe { nv_rs_pci_bar1_bytes(pci, &mut aperture) };
    let pages = pool(computed);
    note(NOTE_APERTURE, (aperture >> 20) as u32);
    let (Some(pages), 0) = (pages, sized) else {
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-95);
    };
    let before = guard.read(bar1_setup::BAR1_BLOCK)?;
    note(NOTE_BLOCK_BEFORE, before);
    let data_page = pages[POOL - 1];
    note(NOTE_DATA_PAGE, (data_page >> 12) as u32);
    let mut used = [false; POOL];
    // The last page is the proof's data page, never a level.
    used[POOL - 1] = true;
    let mut io = Bar1Io {
        registers: guard,
        default_us,
        deadline_ns: 0,
        pool: pages,
        used,
        placed: 0,
        bar2_base: BAR2_BASE,
    };
    // The space lives in zeroed kernel storage: it is too large for a
    // stack frame of this module.
    let storage = Storage::zeroed(core::mem::size_of::<Space>())
        .filter(|storage| storage.aligned_for::<Space>());
    let Some(storage) = storage else {
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-12);
    };
    // Every field of `Space` is an integer, a bool or an array of them and
    // the all-zero pattern is `Space::new` of zeroed inputs (core
    // `mmu::bar1_setup`, note above its structs); the storage is zeroed,
    // aligned, large enough, owned by this function and outlives `space`.
    let space = unsafe { &mut *storage.pointer.cast::<Space>().as_ptr() };
    // No registry override is read (the original's RMBar1ApertureSizeMB),
    // and the GV100 KernelBif properties +331 and +332 are 0, +350 is not
    // the BAR1 peer type on one GPU: the mailbox range is reserved.
    let inputs = space.set_inputs(bar1_setup::Inputs {
        aperture: bar1_setup::aperture_bytes(aperture, None),
        instance_block: computed.bar1_instance_block(),
        mailbox: bar1_setup::mailbox_reserved(false, false, 0),
    });
    if inputs.is_err() {
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-95);
    }
    // Space::map / unmap issue NV_PFB_PRI_MMU_INVALIDATE with SYS_MEMBAR_TRUE
    // (0x8000_00c5), which requires a live sysmem flush page at 0x100c10 and
    // PCI bus mastering to complete on hardware. Program our own 32-bit DMA
    // flush page before enabling bus mastering, and restore both before
    // releasing the page.
    const PCI_COMMAND: u32 = 0x88004;
    const PCI_BUS_MASTER: u32 = 0x4;
    let Ok(mut dma) = (unsafe { LinuxDma::from_owned_pci(pci, 32) }) else {
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-12);
    };
    let Ok(flush_backing) = dma.allocate(FLUSH_BYTES, PAGE) else {
        let _ = dma.close_in_place();
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-12);
    };
    let Ok(flush_mapping) = dma.map(&flush_backing) else {
        let _ = dma.release(&flush_backing);
        let _ = dma.close_in_place();
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-12);
    };
    let Ok(saved_flush) = io.registers.read32(FLUSH_ADDRESS_REGISTER) else {
        let _ = dma.unmap(&flush_backing, &flush_mapping);
        let _ = dma.release(&flush_backing);
        let _ = dma.close_in_place();
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-5);
    };
    if io
        .registers
        .write32(
            FLUSH_ADDRESS_REGISTER,
            (flush_mapping.address >> FLUSH_ADDRESS_SHIFT) as u32,
        )
        .is_err()
    {
        let _ = dma.unmap(&flush_backing, &flush_mapping);
        let _ = dma.release(&flush_backing);
        let _ = dma.close_in_place();
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-5);
    }
    let master_was_on = match io.registers.read32(PCI_COMMAND) {
        Ok(cmd) if cmd != u32::MAX => cmd & PCI_BUS_MASTER != 0,
        _ => {
            let _ = io.registers.write32(FLUSH_ADDRESS_REGISTER, saved_flush);
            let _ = dma.unmap(&flush_backing, &flush_mapping);
            let _ = dma.release(&flush_backing);
            let _ = dma.close_in_place();
            note(NOTE_STAGE, STAGE_INPUTS | 1);
            note(NOTE_RESULT, RESULT_INPUTS);
            return Err(-5);
        }
    };
    if !master_was_on && unsafe { nv_rs_pci_bus_master(pci, true) } != 0 {
        let _ = io.registers.write32(FLUSH_ADDRESS_REGISTER, saved_flush);
        let _ = dma.unmap(&flush_backing, &flush_mapping);
        let _ = dma.release(&flush_backing);
        let _ = dma.close_in_place();
        note(NOTE_STAGE, STAGE_INPUTS | 1);
        note(NOTE_RESULT, RESULT_INPUTS);
        return Err(-5);
    }
    let mut result = RESULT_PASS;
    // KernelBus InitLocked tail: the instance block's zero fill.
    let zeroed = space.instance_block_zero(&mut io, plan);
    note(NOTE_STAGE, STAGE_ZERO | u32::from(zeroed.is_err()));
    let initialized = match zeroed {
        Ok(()) => space.init(&mut io, plan),
        Err(status) => Err(status),
    };
    note(
        NOTE_INIT,
        match initialized {
            Ok(status) => status.0,
            Err(status) => failure(status),
        },
    );
    note(
        NOTE_STAGE,
        STAGE_INIT | u32::from(initialized != Ok(NvStatus::OK)),
    );
    if let Some(root) = space.root() {
        note(NOTE_ROOT, (root >> 12) as u32);
    }
    if let Ok(block) = io.registers.read32(bar1_setup::BAR1_BLOCK) {
        note(NOTE_BLOCK, block);
    }
    if let Ok(status) = io.registers.read32(bar1_setup::BIND_STATUS) {
        note(NOTE_BIND_STATUS, status);
    }
    if initialized != Ok(NvStatus::OK) {
        result = RESULT_INIT;
    }
    let mut mapped = None;
    if result == RESULT_PASS {
        let outcome = space.map(
            &mut io,
            plan,
            Mapping {
                address: data_page,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        );
        match outcome {
            Ok(Ok(va)) => {
                note(NOTE_MAP, (va >> 12) as u32);
                mapped = Some(va);
            }
            Ok(Err(status)) => note(NOTE_MAP, 0x4000_0000 | status.0),
            Err(status) => note(NOTE_MAP, failure(status)),
        }
        note(NOTE_STAGE, STAGE_MAP | u32::from(mapped.is_none()));
        if mapped.is_none() {
            result = RESULT_MAP;
        }
    }
    if let Some(va) = mapped {
        // The same page at a BAR2 offset, and the CPU mapping of the BAR1
        // address.
        let compared = bar1_setup::Io::bar2_place(&mut io, PAGE as u32)
            .and_then(|offset| {
                let entry =
                    bar2_setup::page_entry(data_page).map_err(|_| NvStatus::INVALID_ARGUMENT)?;
                let at = plan
                    .entry_offset(u64::from(offset))
                    .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
                bar1_setup::Io::bar2_write64(&mut io, at, entry)?;
                bar2_setup::flush_page_read(&mut io, plan).map_err(|_| bar2_setup::TIMEOUT)?;
                bar2_setup::invalidate_bar(&mut io, plan).map_err(|_| bar2_setup::TIMEOUT)?;
                Ok(offset)
            })
            .and_then(|offset| {
                match unsafe { nv_rs_pci_bar1_map(pci, va, PAGE) } {
                    0 => {}
                    _ => return Err(NvStatus(0xffff)),
                }
                let outcome = proof(&mut io, data_page, offset);
                unsafe { nv_rs_pci_bar1_unmap(pci) };
                outcome
            });
        note(NOTE_STAGE, STAGE_PROOF | u32::from(compared != Ok(true)));
        if compared != Ok(true) {
            result = RESULT_COMPARE;
        }
        let unmapped = space.unmap(&mut io, plan, va);
        note(
            NOTE_UNMAP,
            match unmapped {
                Ok(status) => status.0,
                Err(status) => failure(status),
            },
        );
        note(
            NOTE_STAGE,
            STAGE_UNMAP | u32::from(unmapped != Ok(NvStatus::OK)),
        );
        if unmapped != Ok(NvStatus::OK) && result == RESULT_PASS {
            result = RESULT_TEARDOWN;
        }
    }
    // KernelBus PreUnload: the space, when one exists, then the unbind. The
    // unbind is attempted whatever happened before.
    if space.root().is_some() {
        let destroyed = space.destroy(&mut io, plan);
        note(
            NOTE_DESTROY,
            match destroyed {
                Ok(()) => 0,
                Err(status) => failure(status),
            },
        );
        note(NOTE_STAGE, STAGE_DESTROY | u32::from(destroyed.is_err()));
        if destroyed.is_err() && result == RESULT_PASS {
            result = RESULT_TEARDOWN;
        }
    }
    let unbound = bar1_setup::unbind(&mut io);
    space.unbound();
    note(NOTE_STAGE, STAGE_UNBIND | u32::from(unbound.is_err()));
    match io.registers.read32(bar1_setup::BAR1_BLOCK) {
        Ok(block) => {
            note(NOTE_BLOCK_AFTER, block);
            if block & 0x8000_0000 != 0 && result == RESULT_PASS {
                result = RESULT_TEARDOWN;
            }
        }
        Err(status) => note(NOTE_BLOCK_AFTER, failure(status)),
    }
    if unbound.is_err() && result == RESULT_PASS {
        result = RESULT_TEARDOWN;
    }
    // The BAR2 entries of this option become sparse again.
    let mut slot = 0;
    let mut cleaned = Ok(());
    while slot < io.placed {
        let offset = u64::from(BAR2_BASE) + u64::from(slot) * PAGE;
        if let Ok(at) = plan.entry_offset(offset) {
            if let Err(status) = bar1_setup::Io::bar2_write64(&mut io, at, bar2_setup::SPARSE_PTE) {
                cleaned = Err(status);
            }
        }
        slot += 1;
    }
    if io.placed != 0 {
        let flushed = bar2_setup::flush_page_read(&mut io, plan)
            .and_then(|()| bar2_setup::invalidate_bar(&mut io, plan));
        if flushed.is_err() {
            cleaned = Err(bar2_setup::TIMEOUT);
        }
    }
    if cleaned.is_err() && result == RESULT_PASS {
        result = RESULT_TEARDOWN;
    }
    let mastering_quiesced = if !master_was_on {
        let rc = unsafe { nv_rs_pci_bus_master(pci, false) };
        rc == 0
    } else {
        true
    };
    let flush_restored = io
        .registers
        .write32(FLUSH_ADDRESS_REGISTER, saved_flush)
        .is_ok();
    if (!mastering_quiesced || !flush_restored) && result == RESULT_PASS {
        result = RESULT_TEARDOWN;
    }
    if mastering_quiesced && flush_restored {
        let _ = dma.unmap(&flush_backing, &flush_mapping);
        let _ = dma.release(&flush_backing);
        let _ = dma.close_in_place();
    }
    // Otherwise `dma` drops open: `LinuxDma::drop` logs the leak and retains the
    // mapping, backing page, and PCI lease rather than freeing DMA memory the
    // device may still reach.
    note(NOTE_RESULT, result);
    if result == RESULT_PASS {
        Ok(())
    } else {
        Err(-5)
    }
}

/// Persistent BAR1 bring-up + runtime hold inside Level 9 (`runtime_engines=1`).
/// Uses BAR2 offsets starting at `0x10_0000` (1 MiB) so PMU's low BAR2 mappings
/// remain untouched. Maps a 128 MiB 1:1 identity window (`0..0x0800_0000`) with
/// 2 MiB huge pages so CPU `mmap` of `0x40` VRAM allocations works directly.
#[cfg(not(nv_rs_edu_guest))]
#[inline(never)]
pub(crate) fn run_runtime_hold(
    guard: &mut LockedGpuRegisters,
    plan: &bar2_setup::Plan,
    computed: &placement::Placement,
    default_us: u32,
    main_ctx_size: u64,
    nvlink_ready: bool,
    golden: &nv_rs_core::gpu::gr_golden::GoldenRegions<'_>,
    on_gr_reset: &mut dyn FnMut(&mut LockedGpuRegisters) -> bool,
    on_tick: &mut dyn FnMut(&mut LockedGpuRegisters),
    on_hshub_update: &mut dyn FnMut(&mut LockedGpuRegisters, u32, u32, u32, u32) -> bool,
) {
    const BAR2_BASE_RUNTIME: u32 = 0x10_0000;
    const IDENTITY_BYTES: u64 = 0x7fe0_0000; // 2 GiB - 2 MiB (4 PDE0s starting at VA 0x20_0000)
    let pci = guard.pci_token();
    let mut aperture = 0u64;
    if unsafe { nv_rs_pci_bar1_bytes(pci, &mut aperture) } != 0 || aperture == 0 {
        return;
    }
    let Some(pages) = pool(computed) else {
        return;
    };
    let mut io = Bar1Io {
        registers: guard,
        default_us,
        deadline_ns: 0,
        pool: pages,
        used: [false; POOL],
        placed: 0,
        bar2_base: BAR2_BASE_RUNTIME,
    };
    let Some(storage) = Storage::zeroed(core::mem::size_of::<Space>())
        .filter(|storage| storage.aligned_for::<Space>())
    else {
        return;
    };
    let space = unsafe { &mut *storage.pointer.cast::<Space>().as_ptr() };
    let inputs = space.set_inputs(bar1_setup::Inputs {
        aperture: bar1_setup::aperture_bytes(aperture, None),
        instance_block: computed.bar1_instance_block(),
        mailbox: bar1_setup::mailbox_reserved(false, false, 0),
    });
    if inputs.is_err() {
        return;
    }
    let mapped_va = if space.instance_block_zero(&mut io, plan).is_ok()
        && space.init(&mut io, plan) == Ok(NvStatus::OK)
    {
        // Map up to 2 GiB - 2 MiB (4 PDE0s starting at VA 0x20_0000). On 256 MiB
        // BAR1 SKUs (Quadro GV100 / TITAN V), reserve 2 MiB at the bottom for the
        // 512 KiB mailbox and 2 MiB at the top (`heap_limit = aperture - 4 KiB - 1`),
        // yielding 252 MiB (`0x0fc0_0000`) of 2 MiB huge-page 1:1 VRAM identity map.
        let map_bytes = IDENTITY_BYTES.min(aperture.saturating_sub(0x40_0000)) & !0x1f_ffff;
        let mapped = if map_bytes != 0 {
            space
                .map(
                    &mut io,
                    plan,
                    Mapping {
                        address: 0,
                        bytes: map_bytes,
                        page: PageSize::Huge,
                        downward: false,
                        read_only: false,
                    },
                )
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        io.note(NOTE_MAP, mapped.map_or(u32::MAX, |va| (va >> 12) as u32));
        unsafe {
            crate::rmapi_node::activate_runtime(
                pci,
                main_ctx_size,
                mapped.unwrap_or(0),
                if mapped.is_some() { map_bytes } else { 0 },
                computed.usable,
                nvlink_ready,
                golden,
                plan,
            );
            loop {
                match nv_rs_runtime_park_wait(pci) {
                    rc if rc <= 0 => break,
                    1 => {
                        let ok = on_gr_reset(io.registers);
                        nv_rs_runtime_gr_reset_complete(pci, if ok { 0 } else { -5 });
                    }
                    3 => {
                        let mut cfg = [0u32; 4];
                        nv_rs_runtime_hshub_get_args(pci, cfg.as_mut_ptr());
                        let ok = on_hshub_update(io.registers, cfg[0], cfg[1], cfg[2], cfg[3]);
                        nv_rs_runtime_hshub_complete(pci, if ok { 0 } else { -5 });
                    }
                    _ => {
                        on_tick(io.registers);
                    }
                }
            }
            crate::rmapi_node::deactivate_runtime(pci);
        }
        mapped
    } else {
        None
    };
    if let Some(va) = mapped_va {
        let _ = space.unmap(&mut io, plan, va);
    }
    if space.root().is_some() {
        let _ = space.destroy(&mut io, plan);
    }
    let _ = bar1_setup::unbind(&mut io);
    space.unbound();
    for slot in 0..io.placed {
        let offset = u64::from(BAR2_BASE_RUNTIME) + u64::from(slot) * PAGE;
        if let Ok(at) = plan.entry_offset(offset) {
            let _ = bar1_setup::Io::bar2_write64(&mut io, at, bar2_setup::SPARSE_PTE);
        }
    }
    if io.placed != 0 {
        let _ = bar2_setup::flush_page_read(&mut io, plan)
            .and_then(|()| bar2_setup::invalidate_bar(&mut io, plan));
    }
}
