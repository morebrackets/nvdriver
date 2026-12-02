//! The BAR2 page-table backend against a register/BAR2 model, plus the
//! nine-step removal walker it serves.
extern crate std;
use super::super::gp106_sec2_remove::Removal;
use super::super::pramin::Registers;
use super::super::vram::Probe;
use super::*;
use std::collections::{BTreeMap, VecDeque};
use std::vec::Vec;

/// Register and BAR2 words of one bound GP106 space, with the access log the
/// assertions read. `fail_at` aborts the n-th BAR2 store, which is how the
/// walker's partial progress is exercised.
struct Model {
    bar2: BTreeMap<u32, u32>,
    window: u32,
    flush: VecDeque<u32>,
    mmu: VecDeque<u32>,
    log: Vec<(char, u32, u32)>,
    stores: usize,
    fail_at: Option<usize>,
    fail_flush: bool,
    wait_status: NvStatus,
}
impl Model {
    fn new() -> Self {
        Self {
            bar2: BTreeMap::new(),
            window: 0x17ff0,
            flush: VecDeque::new(),
            mmu: VecDeque::new(),
            log: Vec::new(),
            stores: 0,
            fail_at: None,
            fail_flush: false,
            wait_status: NvStatus::OK,
        }
    }
    fn words(&self, offset: u32, count: u32) -> Vec<u32> {
        (0..count)
            .map(|index| self.bar2.get(&(offset + index * 4)).copied().unwrap_or(0))
            .collect()
    }
    fn stores(&self) -> Vec<u32> {
        self.log
            .iter()
            .filter(|&&(kind, _, _)| kind == 'W')
            .map(|&(_, offset, _)| offset)
            .collect()
    }
    fn count(&self, kind: char, offset: u32, value: u32) -> usize {
        self.log
            .iter()
            .filter(|&&entry| entry == (kind, offset, value))
            .count()
    }
    fn entry(&self, offset: u32) -> u64 {
        let low = u64::from(self.bar2.get(&offset).copied().unwrap_or(0));
        let high = u64::from(self.bar2.get(&(offset + 4)).copied().unwrap_or(0));
        low | high << 32
    }
    fn touched_pramin(&self) -> bool {
        self.log
            .iter()
            .any(|&(_, offset, _)| offset == 0x1700 || (0x70_0000..0x80_0000).contains(&offset))
    }
}
impl bar2_setup::Io for Model {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = match offset {
            0x1700 => self.window,
            0x1710 => 0,
            0x70000 => self.flush.pop_front().unwrap_or(0),
            0x10_0c80 => self.mmu.pop_front().unwrap_or(0x20_8001),
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        };
        self.log.push(('r', offset, value));
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        if offset == 0x70000 && core::mem::take(&mut self.fail_flush) {
            return Err(INVALID_STATE);
        }
        match offset {
            0x1700 => self.window = value,
            0x1714 => {}
            0x70000 | 0x10_0cb8 | 0x10_0cec | 0x10_0cbc => {}
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        }
        self.log.push(('w', offset, value));
        Ok(())
    }
    fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = self.bar2.get(&offset).copied().unwrap_or(0);
        self.log.push(('R', offset, value));
        Ok(value)
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.stores += 1;
        if self.fail_at == Some(self.stores) {
            self.log.push(('X', offset, value));
            return Err(NvStatus(0xffff));
        }
        self.bar2.insert(offset, value);
        self.log.push(('W', offset, value));
        Ok(())
    }
    fn write_combine_flush(&mut self) {
        self.log.push(('c', 0, 0));
    }
    fn timeout_start(&mut self, _wait: bar2_setup::Wait) {}
    fn timeout_check(&mut self, _wait: bar2_setup::Wait) -> NvStatus {
        self.wait_status
    }
    fn l2_invalidate_evict(&mut self, _flags: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}

/// A 6 GiB card with the measured GP106 existing WPR.
struct Card {
    wpr: u32,
    vpr: u32,
}
impl Registers for Card {
    fn read32(&mut self, register: u32) -> Result<u32, NvStatus> {
        Ok(match register {
            0x100ce0 => 0x6a,
            0x12006c => 6,
            0x100cd0 => self.vpr,
            0x100cd4 => match self.wpr {
                2 => ((0x4000_0000u64 >> 12) as u32) << 4 | 2,
                3 => (((0x4200_0000u64 - 0x2_0000) >> 12) as u32) << 4 | 3,
                4 => (((0x1_8000_0000u64 - 0xe_0000) >> 12) as u32) << 4 | 4,
                selector => selector,
            },
            other => panic!("unexpected register {other:x}"),
        })
    }
    fn write32(&mut self, register: u32, value: u32) -> Result<(), NvStatus> {
        match register {
            0x100cd0 => self.vpr = value,
            0x100cd4 => self.wpr = value,
            other => panic!("unexpected write {other:x}"),
        }
        Ok(())
    }
}

fn inputs() -> Inputs {
    // The measured GP106 6 GiB board class.
    Inputs {
        visible_limit: 0x1ff_ffff,
        hidden_base: 0x200_0000,
        hidden_limit: 0x200_0fff,
        rm_aperture_limit: 0xff_ffff,
        default_window: 0x0001_7ff0_0000,
    }
}
fn heap() -> Heap<8> {
    let mut card = Card { wpr: 7, vpr: 0 };
    let facts = Probe::new().discover(&mut card).unwrap();
    let mut heap = Heap::<8>::empty();
    heap.initialize(facts).unwrap();
    heap
}
fn reservation() -> (Heap<8>, Reservation) {
    let mut heap = heap();
    let reservation = Reservation::allocate(&mut heap, inputs()).unwrap();
    (heap, reservation)
}
const BASE: u32 = 0x2000;

/// The SEC2 mapping: the image at 0x4001_0000 and five page levels.
fn mapping() -> Mapping {
    Mapping::new(
        [
            0x4000_1000,
            0x4000_2000,
            0x4000_3000,
            0x4000_4000,
            0x4000_5000,
            0x4000_6000,
        ],
        0x4001_0000,
        0x1000,
    )
    .unwrap()
}

#[test]
fn reservation_takes_two_tokens_and_refuses_release_while_retained() {
    let (mut heap, mut reservation) = reservation();
    let reserved = reservation.reserved().unwrap();
    let (reserved_address, reserved_bytes) = (reserved.address(), reserved.bytes());
    let verify = reservation.verify().unwrap();
    let (verify_address, verify_bytes) = (verify.address(), verify.bytes());
    assert_eq!(reserved_bytes, reservation.plan().reserved_end_offset());
    assert_eq!(reserved_address & 0xfff, 0);
    assert_eq!(verify_bytes, 0x1000);
    assert_eq!(verify_address & 0xfff, 0);
    assert!(
        verify_address >= reserved_address + reserved_bytes
            || verify_address + verify_bytes <= reserved_address
    );
    assert_eq!(
        reservation.plan().flush_pointer(),
        bar2_setup::FlushPointer::Absent
    );
    // Retained state refuses to give the tokens back.
    reservation.set_state(State::Mapped);
    assert_eq!(reservation.release(&mut heap), Err(INVALID_STATE));
    assert_eq!(reservation.state(), State::Mapped);
    reservation.set_state(State::Bound);
    assert_eq!(reservation.release(&mut heap), Err(INVALID_STATE));
    reservation.set_state(State::Failed);
    let before = heap.free_ranges().to_vec();
    assert_eq!(reservation.release(&mut heap), Err(INVALID_STATE));
    assert_eq!(heap.free_ranges(), before);
    assert!(reservation.reserved().is_some() && reservation.verify().is_some());
    reservation.set_state(State::Unmapped);
    reservation.release(&mut heap).unwrap();
    assert!(reservation.reserved().is_none() && reservation.verify().is_none());
    // A second release is a no-op and the heap is back to its starting state.
    reservation.release(&mut heap).unwrap();
}

#[test]
fn an_input_set_the_chip_cannot_use_is_refused_without_keeping_tokens() {
    let mut heap = heap();
    let before = heap.free_ranges().to_vec();
    // An RM aperture larger than the visible range is a contradiction.
    let bad = Inputs {
        rm_aperture_limit: 0x3ff_ffff,
        ..inputs()
    };
    assert!(Reservation::allocate(&mut heap, bad).is_err());
    assert_eq!(heap.free_ranges(), &before[..]);
}

#[test]
fn overflowing_aperture_limits_are_rejected_before_reserving() {
    assert_eq!(
        bar2_setup::level_sizes(u64::MAX, 0, 0),
        Err(bar2_setup::Error::Layout)
    );
    assert_eq!(
        bar2_setup::level_sizes(0x1ff_ffff, 0x200_0000, u64::MAX),
        Err(bar2_setup::Error::Layout)
    );
    let mut heap = heap();
    let before = heap.free_ranges().to_vec();
    let oversized = Inputs {
        visible_limit: u64::MAX,
        ..inputs()
    };
    assert!(matches!(
        Reservation::allocate(&mut heap, oversized),
        Err(NvStatus::INVALID_ARGUMENT)
    ));
    assert_eq!(heap.free_ranges(), before);
}

#[test]
fn a_failed_publication_keeps_its_offset_for_map_or_unmap() {
    let (_heap, reservation) = reservation();
    let plan = reservation.plan();
    let pte = plan.entry_offset(u64::from(BASE)).unwrap();
    let mapped = bar2_setup::page_entry(mapping().address(5)).unwrap();
    for remove_pending in [false, true] {
        let mut model = Model::new();
        model.fail_flush = true;
        let slots = {
            let mut tables =
                Bar2Tables::new(&mut model, plan, mapping(), Binding::Bound, BASE).unwrap();
            assert_eq!(tables.map(5), Err(INVALID_STATE));
            assert_eq!(tables.offset(5), None);
            assert!(!tables.slots().is_empty());
            tables.into_slots()
        };
        assert_eq!(model.entry(pte), mapped);
        let mut tables =
            Bar2Tables::with_slots(&mut model, plan, mapping(), Binding::Bound, BASE, slots)
                .unwrap();
        assert_eq!(tables.map(4), Ok(BASE + 0x1000));
        if remove_pending {
            tables.unmap(5).unwrap();
            assert_eq!(tables.offset(5), None);
            assert_eq!(model.entry(pte), bar2_setup::SPARSE_PTE);
        } else {
            assert_eq!(tables.map(5), Ok(BASE));
            assert_eq!(tables.offset(5), Some(BASE));
            assert_eq!(model.entry(pte), mapped);
            assert_eq!(model.count('w', 0x10_0cbc, 0x8000_0005), 2);
        }
    }
}

#[test]
fn clear_republishes_a_slot_after_its_sparse_pte_fails_invalidation() {
    let (_heap, reservation) = reservation();
    let plan = reservation.plan();
    let pte = plan.entry_offset(u64::from(BASE)).unwrap();
    let mut model = Model::new();
    let slots = {
        let mut tables =
            Bar2Tables::new(&mut model, plan, mapping(), Binding::Bound, BASE).unwrap();
        assert_eq!(tables.map(5), Ok(BASE));
        tables.into_slots()
    };
    model.mmu.push_back(0);
    model.wait_status = bar2_setup::TIMEOUT;
    let slots = {
        let mut tables =
            Bar2Tables::with_slots(&mut model, plan, mapping(), Binding::Bound, BASE, slots)
                .unwrap();
        assert_eq!(tables.unmap(5), Err(bar2_setup::TIMEOUT));
        assert_eq!(tables.offset(5), None);
        assert!(!tables.slots().is_empty());
        tables.into_slots()
    };
    assert_eq!(model.entry(pte), bar2_setup::SPARSE_PTE);
    let retry = model.log.len();
    let mut tables =
        Bar2Tables::with_slots(&mut model, plan, mapping(), Binding::Bound, BASE, slots).unwrap();
    tables.clear_range(5, 8, 4).unwrap();
    assert_eq!(tables.offset(5), Some(BASE));
    let mapped = bar2_setup::page_entry(mapping().address(5)).unwrap();
    assert_eq!(model.entry(pte), mapped);
    let log = &model.log[retry..];
    assert_eq!(log[0], ('W', pte, mapped as u32));
    let invalidate = log
        .iter()
        .position(|entry| *entry == ('w', 0x10_0cbc, 0x8000_0005))
        .unwrap();
    let clear = log
        .iter()
        .position(|entry| *entry == ('W', BASE + 8, 0))
        .unwrap();
    assert!(invalidate < clear);
}

#[test]
fn clear_zeroes_only_the_requested_range_and_flushes_with_the_register() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    for word in 0..4u32 {
        model.bar2.insert(BASE + word * 4, 0xdead_beef);
    }
    model.bar2.insert(BASE + 0x1000 - 4, 0xfeed_face);
    let entry = bar2_setup::page_entry(mapping().address(5)).unwrap();
    let entry_at = reservation.plan().entry_offset(u64::from(BASE)).unwrap();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        tables.clear_range(5, 8, 24).unwrap();
        assert_eq!(
            tables.offset(5),
            Some(BASE),
            "the page is mapped at the space's base"
        );
    }
    // Only bytes 8..32 of the page are zero.
    assert_eq!(model.words(BASE, 4), [0xdead_beef, 0xdead_beef, 0, 0]);
    assert_eq!(model.words(BASE + 8, 6), [0, 0, 0, 0, 0, 0]);
    assert_eq!(
        model.words(BASE + 0x1000 - 4, 1),
        [0xfeed_face],
        "the last word of the page is untouched"
    );
    // The page entry went to the mapping's level word.
    assert_eq!(
        model.words(entry_at, 2),
        [entry as u32, (entry >> 32) as u32]
    );
    // GP106 binds no bus-flush pointer: every flush is the register one and no
    // flush page is ever read through BAR2. One flush publishes the PTE in
    // `map`; a second flush makes the cleared zero words visible before
    // `clear_range` returns.
    assert_eq!(model.count('w', 0x70000, 1), 2);
    assert_eq!(model.count('w', 0x10_0cbc, 0x8000_0005), 1);
    let last_store = model
        .log
        .iter()
        .rposition(|&(kind, _, _)| kind == 'W')
        .expect("zero stores logged");
    assert_eq!(
        &model.log[last_store + 1..],
        &[('c', 0, 0), ('w', 0x70000, 1), ('r', 0x70000, 0)],
        "clear_range must flush write-combining and the bus after its last store"
    );
    assert!(
        !model.log.iter().any(|&(kind, _, _)| kind == 'R'),
        "no BAR2 read at all"
    );
}

#[test]
fn a_second_clear_reuses_the_mapping_and_rewrites_no_entry() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        tables.clear_range(5, 0, 8).unwrap();
        let offset = tables.offset(5);
        assert_eq!(offset, Some(BASE));
        tables.clear_range(5, 8, 8).unwrap();
        let _ = offset;
    }
    // Two zero words per clear and exactly one page entry for the two calls.
    let entries_at = model.stores().len();
    assert_eq!(model.words(BASE, 4), [0, 0, 0, 0]);
    assert_eq!(entries_at, 2 + 2 + 2, "entry plus four zero words");
    assert_eq!(
        model.count('w', 0x10_0cbc, 0x8000_0005),
        1,
        "only one PTE invalidate across both clears"
    );
    assert_eq!(
        model.count('w', 0x70000, 1),
        3,
        "one flush for map plus one visibility flush per clear"
    );
}

#[test]
fn unmap_writes_a_sparse_entry_and_frees_the_offset() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let entry_at = reservation.plan().entry_offset(u64::from(BASE)).unwrap();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        tables.clear_range(2, 0, 8).unwrap();
        assert_eq!(tables.offset(2), Some(BASE));
        tables.unmap(2).unwrap();
        assert_eq!(tables.offset(2), None);
        // A released slot is a no-op, not an error.
        tables.unmap(2).unwrap();
        tables.unmap(4).unwrap();
    }
    assert_eq!(
        model.words(entry_at, 2),
        [
            bar2_setup::SPARSE_PTE as u32,
            (bar2_setup::SPARSE_PTE >> 32) as u32
        ],
        "releasing the mapping writes the sparse entry"
    );
    {
        // The freed offset is reused by the next mapping.
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        tables.clear_range(3, 0, 8).unwrap();
        assert_eq!(tables.offset(3), Some(BASE));
    }
}

#[test]
fn unbound_space_refuses_and_never_touches_the_pramin_window() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Unbound,
            BASE,
        )
        .unwrap();
        assert_eq!(tables.map(1), Err(INVALID_STATE));
        assert_eq!(tables.clear_range(1, 0, 8), Err(INVALID_STATE));
        assert_eq!(tables.unmap(1), Err(INVALID_STATE));
        // Binding later lets the same adapter work.
        tables.rebind(Binding::Bound);
        tables.clear_range(1, 0, 8).unwrap();
        assert!(tables.offset(1).is_some());
    }
    // The three refused calls produced no access at all, in particular none to
    // the PRAMIN window register or its aperture.
    assert_eq!(
        model.count('w', 0x70000, 1),
        2,
        "only the bound call flushed (map + clear)"
    );
    assert_eq!(
        model.stores().len(),
        4,
        "only the bound call wrote PTE and zero words"
    );
    assert!(!model.touched_pramin());
}

#[test]
fn bar2_tables_rejects_base_that_overlaps_bar2_page_levels() {
    let (_heap, reservation) = reservation();
    let plan = reservation.plan();
    let page_levels = plan.page_levels_va();
    assert!(plan.flush_pointer_va().is_none());
    let span = (SLOTS as u64) * 0x1000;
    let highest_ok = (page_levels - span) as u32;

    let mut model = Model::new();
    assert!(Bar2Tables::new(&mut model, plan, mapping(), Binding::Bound, highest_ok).is_ok());
    assert!(matches!(
        Bar2Tables::new(
            &mut model,
            plan,
            mapping(),
            Binding::Bound,
            highest_ok + 0x1000,
        ),
        Err(NvStatus::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        Bar2Tables::new(
            &mut model,
            plan,
            mapping(),
            Binding::Bound,
            page_levels as u32,
        ),
        Err(NvStatus::INVALID_ARGUMENT)
    ));
    assert!(matches!(
        Bar2Tables::new(&mut model, plan, mapping(), Binding::Bound, BASE + 4),
        Err(NvStatus::INVALID_ARGUMENT)
    ));
}

#[test]
fn ranges_outside_the_page_are_refused_before_any_store() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        assert_eq!(
            tables.clear_range(5, 0xff8, 16),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(tables.clear_range(5, 0, 0), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(tables.clear_range(5, 2, 8), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(
            tables.clear_range(SLOTS, 0, 8),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(tables.map(SLOTS), Err(NvStatus::INVALID_ARGUMENT));
    }
    assert_eq!(model.stores, 0);
}

#[test]
fn walker_runs_its_nine_steps_through_bar2() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let mut removal = Removal::new();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        removal.unmap(&mapping(), &mut tables).unwrap();
        assert!(removal.unmapped());
        // Steps 2,4,6,8 release PT, PD0, PD1 and PD2; the root is cleared by
        // step 7 and released by `unpin`, which this stage does not perform.
        for page in 2..SLOTS {
            assert_eq!(tables.offset(page), None, "page {page} released");
        }
        assert_eq!(tables.offset(1), Some(tables.offset(1).unwrap()));
        assert!(tables.offset(1).is_some(), "the root stays mapped");
    }
    // Each of the nine steps maps (or reuses) one page; four releases follow.
    // Five clears map a page, four releases unmap one: nine invalidates, and
    // fourteen register flushes (nine PTE flushes + five post-clear flushes).
    assert_eq!(model.count('w', 0x10_0cbc, 0x8000_0005), 9);
    assert_eq!(model.count('w', 0x70000, 1), 14);
    // The order of the walker: PT cleared at its low words, dual PD0 cleared
    // as 16 bytes at offset 0, then the release chain from PT up to PD2.
    let pt_clear: Vec<_> = model
        .log
        .split(|&(kind, _, _)| kind == 'c')
        .nth(1)
        .unwrap()
        .iter()
        .copied()
        .filter(|&(kind, _, _)| kind == 'W')
        .collect();
    assert_eq!(pt_clear, [('W', BASE + 8, 0), ('W', BASE + 12, 0)]);
}

#[test]
fn a_failed_step_keeps_progress_and_the_retry_finishes() {
    let mut finished = 0;
    let mut recovered_pt = false;
    for fail_at in 1..=40 {
        let (_heap, reservation) = reservation();
        let mut model = Model::new();
        model.fail_at = Some(fail_at);
        let mut removal = Removal::new();
        let (outcome, slots) = {
            let mut tables = Bar2Tables::new(
                &mut model,
                reservation.plan(),
                mapping(),
                Binding::Bound,
                BASE,
            )
            .unwrap();
            let outcome = removal.unmap(&mapping(), &mut tables);
            (outcome, tables.into_slots())
        };
        if outcome.is_err() {
            assert!(!removal.unmapped(), "stopped before the last step");
            model.fail_at = None;
            let pt_entry = reservation.plan().entry_offset(u64::from(BASE)).unwrap();
            let mapped = bar2_setup::page_entry(mapping().address(5)).unwrap();
            let first_sparse_failed = model.entry(pt_entry) == mapped
                && model.log.last() == Some(&('X', pt_entry, bar2_setup::SPARSE_PTE as u32));
            let retry_at = model.log.len();
            let mut tables = Bar2Tables::with_slots(
                &mut model,
                reservation.plan(),
                mapping(),
                Binding::Bound,
                BASE,
                slots,
            )
            .unwrap();
            removal.unmap(&mapping(), &mut tables).unwrap();
            assert!(removal.unmapped());
            if first_sparse_failed {
                // Later steps may reuse the offset. The retry retires its
                // original PTE before doing any more work.
                assert_eq!(
                    model.log[retry_at..retry_at + 2],
                    [
                        ('W', pt_entry, bar2_setup::SPARSE_PTE as u32),
                        ('W', pt_entry + 4, (bar2_setup::SPARSE_PTE >> 32) as u32),
                    ]
                );
                recovered_pt = true;
            }
            finished += 1;
        } else {
            assert!(removal.unmapped());
        }
    }
    assert!(finished >= 30, "{finished} injected failures were retried");
    assert!(recovered_pt, "retried the first sparse store for the PT");
}

#[test]
fn root_removal_is_refused_rather_than_faked() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let mut tables = Bar2Tables::new(
        &mut model,
        reservation.plan(),
        mapping(),
        Binding::Bound,
        BASE,
    )
    .unwrap();
    assert_eq!(tables.root_removed(), Err(NvStatus::NOT_SUPPORTED));
}

#[test]
fn an_admitted_absent_fifo_lets_the_walker_unpin() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let mut removal = Removal::new();
    // The root page is mapped at the space's base, so its entry is the level
    // word of that offset.
    let root_entry_at = reservation.plan().entry_offset(u64::from(BASE)).unwrap();
    {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        // Early bootstrap: no OBJFIFO exists, so the original's `obj2 == NULL`
        // branch reports "nothing to notify".
        tables.set_fifo_root_policy(FifoRootPolicy::NoFifoConstructed);
        assert_eq!(tables.fifo_root_policy(), FifoRootPolicy::NoFifoConstructed);
        removal.unmap(&mapping(), &mut tables).unwrap();
        removal.unpin(&mut tables).unwrap();
        assert!(removal.unmapped() && removal.unpinned());
        for page in 1..SLOTS {
            assert_eq!(tables.offset(page), None, "page {page} released");
        }
    }
    // The root's page-table entry is sparse again and the walker ran 11 steps.
    assert_eq!(model.entry(root_entry_at), bar2_setup::SPARSE_PTE);
    // Nine invalidates for the walker's map/release pairs plus one for the
    // root release in `unpin`; the root-change callback itself has no access.
    assert_eq!(model.count('w', 0x10_0cbc, 0x8000_0005), 10);
    assert!(!model.touched_pramin());
}

#[test]
fn a_present_fifo_is_still_refused_rather_than_faked() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let mut removal = Removal::new();
    let mut tables = Bar2Tables::new(
        &mut model,
        reservation.plan(),
        mapping(),
        Binding::Bound,
        BASE,
    )
    .unwrap();
    tables.set_fifo_root_policy(FifoRootPolicy::FifoPresent);
    removal.unmap(&mapping(), &mut tables).unwrap();
    assert_eq!(removal.unpin(&mut tables), Err(NvStatus::NOT_SUPPORTED));
    // The walker kept the step it reached, so a retry resumes at root removal.
    assert!(removal.unmapped());
    assert!(!removal.unpinned());
}

#[test]
fn slots_survive_across_separate_unmap_and_unpin_adapters() {
    let (_heap, reservation) = reservation();
    let mut model = Model::new();
    let mut removal = Removal::new();
    let root_entry_at = reservation.plan().entry_offset(u64::from(BASE)).unwrap();

    // Phase 1 (`unmap_image`): leaves root page mapped at BASE in hardware.
    let saved = {
        let mut tables = Bar2Tables::new(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
        )
        .unwrap();
        tables.set_fifo_root_policy(FifoRootPolicy::NoFifoConstructed);
        removal.unmap(&mapping(), &mut tables).unwrap();
        assert_eq!(tables.offset(1), Some(BASE));
        tables.into_slots()
    };
    assert_eq!(saved.offset(1), Some(BASE));
    assert!(!saved.is_empty());
    assert_ne!(
        model.entry(root_entry_at),
        bar2_setup::SPARSE_PTE,
        "root PTE is still live after unmap_image"
    );

    // Phase 2 (`unpin_space`): resumes with `saved` and scrubs the root PTE.
    let after = {
        let mut tables = Bar2Tables::with_slots(
            &mut model,
            reservation.plan(),
            mapping(),
            Binding::Bound,
            BASE,
            saved,
        )
        .unwrap();
        tables.set_fifo_root_policy(FifoRootPolicy::NoFifoConstructed);
        removal.unpin(&mut tables).unwrap();
        tables.into_slots()
    };
    assert!(after.is_empty());
    assert_eq!(
        model.entry(root_entry_at),
        bar2_setup::SPARSE_PTE,
        "root PTE scrubbed back to SPARSE_PTE across adapter split"
    );
    assert_eq!(model.count('w', 0x10_0cbc, 0x8000_0005), 10);
}
