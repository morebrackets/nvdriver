//! GP106 page-table access through a bound BAR2 space.
//!
//! The original removes a SEC2 mapping in two halves. `_nv044025rm` maps a
//! memdesc into the bound BAR2 space, the caller writes or reads it as plain
//! CPU memory, and `_nv044031rm` unmaps it again; `_nv043773rm` is that
//! unmapping and writes a sparse entry when the mapping is released. There is
//! no second path: with BAR2 unbound the original's `_nv039492rm` predicate
//! refuses the transfer instead of falling back to the PRAMIN window, so this
//! module refuses too and never touches register `0x1700`.
//!
//! Everything here is device-visible only through `bar2_setup::Io`; the BAR2
//! page entry, the write-combine flush, the flush read and the BAR-space
//! invalidate are the ones `bar2_setup` already models, including the GP106
//! case where `flush_page_read` is the register flush (`0x70000 = 1` + poll)
//! because the chip binds no bus-flush pointer.
//!
//! The reservation half (`Reservation`) keeps the plan and its two framebuffer
//! allocations together so the kernel owner can hold it in CPU storage, hand
//! out `&Plan` to the adapter and release the tokens only after a clean
//! teardown.
use super::bar2_setup::{self, Plan};
use super::gp106_bootstrap::{Allocation, Heap};
use super::gp106_sec2::Mapping;
use super::gp106_sec2_remove::Tables;
use super::pramin;
use nv_rs_abi::NvStatus;

const PAGE: u64 = 0x1000;
/// `Mapping` indices: instance, root, PD2, PD1, dual PD0, PT.
pub const SLOTS: usize = super::gp106_sec2::PAGES;
/// `NV_ERR_INVALID_STATE`: the same status the removal walker uses for a
/// service that is asked to work outside its admitted state.
pub const INVALID_STATE: NvStatus = NvStatus(0x40);

/// Whether the BAR2 space is bound. The bring-up publishes `Bound` only after
/// `commit` succeeded; every mapping operation is refused otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Binding {
    #[default]
    Unbound,
    Bound,
}

/// Lifecycle of one GP106 BAR2 owner. `Failed` means an operation stopped with
/// resources still held; nothing is reused until an explicit teardown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Unmapped,
    Mapped,
    Bound,
    Failed,
}
impl State {
    /// The owner retains the backing until teardown completes.
    pub const fn retained(self) -> bool {
        !matches!(self, Self::Unmapped)
    }
    pub const fn bound(self) -> bool {
        matches!(self, Self::Bound)
    }
    pub const fn binding(self) -> Binding {
        if self.bound() {
            Binding::Bound
        } else {
            Binding::Unbound
        }
    }
}

/// The address inputs the caller derives from the board; the two framebuffer
/// pages the plan needs are allocated here, not supplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub visible_limit: u64,
    pub hidden_base: u64,
    pub hidden_limit: u64,
    pub rm_aperture_limit: u64,
    /// `_nv039600rm`: framebuffer megabytes less 1 MiB, in bytes.
    pub default_window: u64,
}

/// Bytes the page levels occupy behind the two instance blocks, before the
/// plan knows where the reservation lands. `Plan` derives the same numbers
/// from `level_sizes`; this is only used to size the allocation.
pub fn reserved_bytes(inputs: &Inputs) -> Result<u64, NvStatus> {
    let levels = bar2_setup::level_sizes(
        inputs.visible_limit,
        inputs.hidden_base,
        inputs.hidden_limit,
    )
    .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
    let directory_offset = 0x2000u64;
    let table_offset = (directory_offset + levels.directory_bytes).next_multiple_of(PAGE);
    Ok((table_offset + levels.tables_bytes).next_multiple_of(PAGE))
}

/// A GP106 BAR2 plan with the framebuffer backing it owns.
pub struct Reservation {
    plan: Plan,
    /// `None` once the token went back to the heap.
    reserved: Option<Allocation>,
    verify: Option<Allocation>,
    window: pramin::Window,
    state: State,
}
impl Reservation {
    /// Build the plan and take both framebuffer ranges from `heap`.
    ///
    /// The plan is built twice: `level_sizes` sizes the reservation, then the
    /// real addresses go back in so the plan validates the exact placement it
    /// will use. Both allocations come from the owner's one heap, so the
    /// reservation cannot overlap VGA, the existing WPR, the HS image, the WPR
    /// primary/shadow or the SEC2 pages.
    pub fn allocate(heap: &mut Heap, inputs: Inputs) -> Result<Self, NvStatus> {
        let bytes = reserved_bytes(&inputs)?;
        let reserved = heap
            .allocate(bytes, PAGE)
            .map_err(|_| NvStatus::INSUFFICIENT_RESOURCES)?;
        let verify = match heap.allocate(PAGE, PAGE) {
            Ok(allocation) => allocation,
            Err(_) => {
                let _ = heap.release(reserved);
                return Err(NvStatus::INSUFFICIENT_RESOURCES);
            }
        };
        let plan = match Plan::build(
            bar2_setup::Inputs {
                visible_limit: inputs.visible_limit,
                hidden_base: inputs.hidden_base,
                hidden_limit: inputs.hidden_limit,
                rm_aperture_limit: inputs.rm_aperture_limit,
                reserved_base: reserved.address(),
                default_window: inputs.default_window,
                // 039578 binds no bus-flush pointer on this chip, so the plan
                // must not reserve or read a flush page.
                flush_page: 0,
                verify_page: verify.address(),
            },
            bar2_setup::FlushPointer::Absent,
        ) {
            Ok(plan) => plan,
            Err(_) => {
                let _ = heap.release(verify);
                let _ = heap.release(reserved);
                return Err(NvStatus::INVALID_ARGUMENT);
            }
        };
        if plan.reserved_end_offset() != reserved.bytes() {
            let _ = heap.release(verify);
            let _ = heap.release(reserved);
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(Self {
            plan,
            reserved: Some(reserved),
            verify: Some(verify),
            window: pramin::Window::new(),
            state: State::Unmapped,
        })
    }
    pub const fn plan(&self) -> &Plan {
        &self.plan
    }
    pub const fn state(&self) -> State {
        self.state
    }
    pub fn set_state(&mut self, state: State) {
        self.state = state;
    }
    /// The window cache the bring-up and teardown share.
    pub fn window(&mut self) -> &mut pramin::Window {
        &mut self.window
    }
    /// The plan and the window cache together, so a caller can drive the
    /// bring-up without borrowing the reservation twice.
    pub fn parts(&mut self) -> (&Plan, &mut pramin::Window) {
        (&self.plan, &mut self.window)
    }
    pub const fn reserved(&self) -> Option<&Allocation> {
        self.reserved.as_ref()
    }
    pub const fn verify(&self) -> Option<&Allocation> {
        self.verify.as_ref()
    }
    /// Give both ranges back. The caller must have torn the BAR2 space down and
    /// released the PCI mapping first; this only retires the tokens.
    pub fn release(&mut self, heap: &mut Heap) -> Result<(), NvStatus> {
        if self.state.retained() {
            return Err(INVALID_STATE);
        }
        let mut outcome = Ok(());
        if let Some(allocation) = self.verify.take() {
            if let Err((_, allocation)) = heap.release(allocation) {
                self.verify = Some(allocation);
                outcome = Err(INVALID_STATE);
            }
        }
        if let Some(allocation) = self.reserved.take() {
            if let Err((_, allocation)) = heap.release(allocation) {
                self.reserved = Some(allocation);
                outcome = Err(INVALID_STATE);
            }
        }
        outcome
    }
}

/// What `root_removed` may report about the FIFO half of `_nv013511rm`.
///
/// The original runs the channel PDB loop only when `OBJFIFO` (`GPU+0x22d8`)
/// exists; with `obj2 == NULL` it returns true without touching any channel
/// (`reports/gp106-sec2-wiring-spec.md`, section E). During early bootstrap no
/// FIFO object exists yet, and the KernelFifo slot that would answer the
/// "already handled" question (`+0x1e0`, `_nv040359rm` on both chips) cannot be
/// called without one. The policy makes that explicit instead of guessing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FifoRootPolicy {
    /// No admission about the FIFO half: refuse, as before.
    #[default]
    Unsupported,
    /// The owner states that no OBJFIFO exists yet, so the original's
    /// `obj2 == NULL => return true` path applies: nothing to notify.
    NoFifoConstructed,
    /// An OBJFIFO exists; the channel loop is not implemented yet, so this
    /// still refuses rather than claiming a change it did not make.
    FifoPresent,
}

/// One BAR2 slot, including offsets with an uncertain PTE or translation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Slot {
    #[default]
    Empty,
    PendingMap(u32),
    Mapped(u32),
    PendingUnmap(u32),
}
impl Slot {
    const fn owned_offset(self) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::PendingMap(offset) | Self::Mapped(offset) | Self::PendingUnmap(offset) => {
                Some(offset)
            }
        }
    }
}

/// Persistent BAR2 slot assignments across split `unmap` / `unpin` calls and
/// retries. Pending slots keep ownership of their offsets until either
/// publication or removal completes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar2Slots {
    entries: [Slot; SLOTS],
}
impl Bar2Slots {
    pub const fn empty() -> Self {
        Self {
            entries: [Slot::Empty; SLOTS],
        }
    }
    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(|slot| *slot == Slot::Empty)
    }
    pub fn offset(&self, index: usize) -> Option<u32> {
        match self.entries.get(index) {
            Some(Slot::Mapped(offset)) => Some(*offset),
            _ => None,
        }
    }
}

/// The original's own status for a failed flush or invalidate, as
/// `acr_load_bar2` already maps them.
fn status(error: bar2_setup::Error) -> NvStatus {
    match error {
        bar2_setup::Error::Register(status)
        | bar2_setup::Error::Wait(_, status)
        | bar2_setup::Error::Cache(status) => status,
        bar2_setup::Error::Timeout(_) => bar2_setup::TIMEOUT,
        _ => INVALID_STATE,
    }
}

/// A `gp106_sec2_remove::Tables` backend on a bound BAR2 space.
///
/// Each `clear` maps the page when it is not mapped yet, writes only the
/// requested byte range and leaves the mapping in place, because the walker
/// clears a page and releases it later. A failed transfer keeps whatever
/// offsets were already established, so the next call continues instead of
/// restarting, and nothing reports success that did not happen.
pub struct Bar2Tables<'a, I: bar2_setup::Io> {
    io: &'a mut I,
    plan: &'a Plan,
    mapping: Mapping,
    binding: Binding,
    base: u32,
    slots: Bar2Slots,
    fifo: FifoRootPolicy,
}
impl<'a, I: bar2_setup::Io> Bar2Tables<'a, I> {
    /// `bar2_base` is the lowest free BAR2 offset of the space (the bring-up
    /// leaves the page levels at the top of the RM aperture).
    pub fn new(
        io: &'a mut I,
        plan: &'a Plan,
        mapping: Mapping,
        binding: Binding,
        bar2_base: u32,
    ) -> Result<Self, NvStatus> {
        Self::with_slots(io, plan, mapping, binding, bar2_base, Bar2Slots::empty())
    }
    /// Resume a `Bar2Tables` adapter with slot mappings preserved from a prior
    /// phase (such as `unmap_image` -> `unpin_space` or a retry after failure).
    pub fn with_slots(
        io: &'a mut I,
        plan: &'a Plan,
        mapping: Mapping,
        binding: Binding,
        bar2_base: u32,
        slots: Bar2Slots,
    ) -> Result<Self, NvStatus> {
        let usable_limit = plan.flush_pointer_va().unwrap_or(plan.page_levels_va());
        if bar2_base & 0xfff != 0 || u64::from(bar2_base) >= usable_limit {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let upper = u64::from(bar2_base) + (SLOTS as u64) * PAGE;
        if mapping.image_bytes() == 0 || upper > usable_limit {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        for (index, slot) in slots.entries.iter().enumerate() {
            let Some(offset) = slot.owned_offset() else {
                continue;
            };
            if offset & 0xfff != 0
                || offset < bar2_base
                || u64::from(offset) + PAGE > upper
                || slots.entries[..index]
                    .iter()
                    .any(|other| other.owned_offset() == Some(offset))
            {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
        }
        Ok(Self {
            io,
            plan,
            mapping,
            binding,
            base: bar2_base,
            slots,
            fifo: FifoRootPolicy::Unsupported,
        })
    }
    /// Snapshot the currently live BAR2 slot mappings so the caller can hand
    /// them to the next phase or keep them across a retry.
    pub const fn slots(&self) -> Bar2Slots {
        self.slots
    }
    /// Consume the adapter and return its live BAR2 slot mappings.
    pub const fn into_slots(self) -> Bar2Slots {
        self.slots
    }
    /// The space can be bound after construction (the owner activates later).
    pub fn rebind(&mut self, binding: Binding) {
        self.binding = binding;
    }
    pub const fn binding(&self) -> Binding {
        self.binding
    }
    /// Admit (or refuse) the FIFO half of `root_removed` explicitly.
    pub fn set_fifo_root_policy(&mut self, policy: FifoRootPolicy) {
        self.fifo = policy;
    }
    pub const fn fifo_root_policy(&self) -> FifoRootPolicy {
        self.fifo
    }
    pub fn offset(&self, index: usize) -> Option<u32> {
        self.slots.offset(index)
    }
    fn bound(&self) -> Result<(), NvStatus> {
        if self.binding == Binding::Bound {
            Ok(())
        } else {
            // No PRAMIN fallback: register 0x1700 is never touched on this path.
            Err(INVALID_STATE)
        }
    }
    /// The lowest offset no live slot covers, from the space's base.
    fn lowest_free(&self) -> u32 {
        let mut offset = self.base;
        loop {
            if self
                .slots
                .entries
                .iter()
                .all(|slot| slot.owned_offset() != Some(offset))
            {
                return offset;
            }
            offset += PAGE as u32;
        }
    }
    /// Entries of one page: the PTE for the framebuffer page, or sparse when
    /// the mapping is being released; then flush, flush read and invalidate.
    fn entries(&mut self, offset: u32, page: Option<u64>, bytes: u64) -> Result<(), NvStatus> {
        let pages = bytes.div_ceil(PAGE);
        for index in 0..pages {
            let entry = match page {
                Some(address) => bar2_setup::page_entry(address + index * PAGE)
                    .map_err(|_| NvStatus::INVALID_ARGUMENT)?,
                None => bar2_setup::SPARSE_PTE,
            };
            let at = self
                .plan
                .entry_offset(u64::from(offset) + index * PAGE)
                .map_err(|_| NvStatus::INVALID_ARGUMENT)?;
            self.io.bar2_write32(at, entry as u32)?;
            self.io.bar2_write32(at + 4, (entry >> 32) as u32)?;
        }
        self.io.write_combine_flush();
        bar2_setup::flush_page_read(self.io, self.plan).map_err(status)?;
        bar2_setup::invalidate_bar(self.io, self.plan).map_err(status)
    }
    /// Map one page-table page and return its published BAR2 offset.
    /// Retry a pending map or unmap by rewriting and invalidating that slot.
    pub fn map(&mut self, index: usize) -> Result<u32, NvStatus> {
        self.bound()?;
        let Some(slot) = self.slots.entries.get(index).copied() else {
            return Err(NvStatus::INVALID_ARGUMENT);
        };
        if let Slot::Mapped(offset) = slot {
            return Ok(offset);
        }
        let address = self.mapping.address(index);
        let offset = slot.owned_offset().unwrap_or_else(|| self.lowest_free());
        self.slots.entries[index] = Slot::PendingMap(offset);
        self.entries(offset, Some(address), PAGE)?;
        self.slots.entries[index] = Slot::Mapped(offset);
        Ok(offset)
    }
    /// Write zero bytes into `[offset, offset + bytes)` of the mapped page.
    ///
    /// The range is validated against the page before the first store, and
    /// each store stays inside it, so a clear can never cover a neighbour.
    pub fn clear_range(&mut self, index: usize, offset: u32, bytes: u32) -> Result<(), NvStatus> {
        self.bound()?;
        let end = u64::from(offset)
            .checked_add(u64::from(bytes))
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if bytes == 0 || end > PAGE {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if offset & 3 != 0 || bytes & 3 != 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let base = self.map(index)?;
        let mut at = u64::from(offset);
        while at < end {
            self.io.bar2_write32((u64::from(base) + at) as u32, 0)?;
            at += 4;
        }
        // _nv043773rm without the release flag: write-combine flush, then the
        // bus flush so the zeroed entries are visible before returning.
        self.io.write_combine_flush();
        bar2_setup::flush_page_read(self.io, self.plan).map_err(status)
    }
    /// Release one mapping: sparse entries, flush, flush read, invalidate.
    pub fn unmap(&mut self, index: usize) -> Result<(), NvStatus> {
        self.bound()?;
        let Some(slot) = self.slots.entries.get(index).copied() else {
            return Err(NvStatus::INVALID_ARGUMENT);
        };
        let Some(offset) = slot.owned_offset() else {
            return Ok(());
        };
        self.slots.entries[index] = Slot::PendingUnmap(offset);
        self.entries(offset, None, PAGE)?;
        self.slots.entries[index] = Slot::Empty;
        Ok(())
    }
}
impl<I: bar2_setup::Io> Tables for Bar2Tables<'_, I> {
    fn clear(&mut self, page: usize, offset: u32, bytes: u32) -> Result<(), NvStatus> {
        self.clear_range(page, offset, bytes)
    }
    fn release(&mut self, page: usize) -> Result<(), NvStatus> {
        self.unmap(page)
    }
    /// Root removal executes the selected root-change callback, which on this
    /// path is the channel notification of a bound FIFO. The admitted policy
    /// decides what can honestly be reported; the walker keeps its progress
    /// either way, so a refusal is retryable.
    fn root_removed(&mut self) -> Result<(), NvStatus> {
        match self.fifo {
            // Early bootstrap: the original's `OBJFIFO == NULL` branch returns
            // true without touching a channel.
            FifoRootPolicy::NoFifoConstructed => Ok(()),
            // Unsupported and FifoPresent: never fake a notification.
            FifoRootPolicy::Unsupported | FifoRootPolicy::FifoPresent => {
                Err(NvStatus::NOT_SUPPORTED)
            }
        }
    }
}

#[cfg(test)]
#[path = "gp106_bar2_tables_tests.rs"]
mod tests;
