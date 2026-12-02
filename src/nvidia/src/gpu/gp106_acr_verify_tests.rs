//! The mailbox and WPR acceptance against register models that record the
//! exact access order the two original functions issue.
extern crate std;
use super::*;
use std::vec::Vec;

/// A register file that answers the mailboxes from a script and records every
/// access, so the read order of `_nv016730rm`/`_nv016938rm` is asserted.
struct Bus {
    mailboxes: [u32; 2],
    reads: Vec<u32>,
    writes: Vec<(u32, u32)>,
    fail_at: Option<u32>,
}
impl Bus {
    fn new(first: u32, second: u32) -> Self {
        Self {
            mailboxes: [first, second],
            reads: Vec::new(),
            writes: Vec::new(),
            fail_at: None,
        }
    }
}
impl RegisterIo for Bus {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        if self.fail_at == Some(offset) {
            return Err(NvStatus(0x43));
        }
        self.reads.push(offset);
        Ok(match offset {
            MAILBOX0 => self.mailboxes[0],
            MAILBOX1 => self.mailboxes[1],
            other => panic!("unexpected read {other:x}"),
        })
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.writes.push((offset, value));
        Ok(())
    }
}

#[test]
fn mailbox_zero_is_the_only_success_and_reads_both_mailboxes_once() {
    let mut bus = Bus::new(0, 0x1234);
    let (status, seen) = check_mailbox(&mut bus).unwrap();
    assert_eq!(status, NvStatus::OK);
    assert_eq!(
        bus.reads.as_slice(),
        &[MAILBOX0, MAILBOX1],
        "one read of each mailbox"
    );
    assert_eq!((seen.first, seen.second, seen.secondary), (0, 0x1234, None));
    assert!(bus.writes.is_empty());
}

#[test]
fn zero_b_reads_mailbox1_again_and_still_fails() {
    let mut bus = Bus::new(SECONDARY, 0x7);
    let (status, seen) = check_mailbox(&mut bus).unwrap();
    assert_eq!(status, GENERIC);
    assert_eq!(
        bus.reads.as_slice(),
        &[MAILBOX0, MAILBOX1, MAILBOX1],
        "the secondary branch reads MAILBOX1 twice"
    );
    assert_eq!(seen.secondary, Some(0x7));
    assert_eq!(seen.second, 0x7);
}

#[test]
fn every_other_nonzero_mailbox_reads_mailbox1_once_and_fails() {
    for value in [0xfe, 1, 0xffff_ffffu32, 0xcafe_beef] {
        let mut bus = Bus::new(value, 0);
        let (status, seen) = check_mailbox(&mut bus).unwrap();
        // Nouveau's 0xcafebeef sentinel is not a success here either.
        assert_eq!(status, GENERIC, "{value:x}");
        assert_eq!(bus.reads.as_slice(), &[MAILBOX0, MAILBOX1]);
        assert_eq!(seen.secondary, None);
        assert_eq!(seen.first, value);
    }
}

#[test]
fn a_register_failure_is_a_transport_error_not_an_executed_status() {
    let mut bus = Bus::new(0, 0);
    bus.fail_at = Some(MAILBOX0);
    assert_eq!(check_mailbox(&mut bus), Err(NvStatus(0x43)));
    let mut bus = Bus::new(0, 0);
    bus.fail_at = Some(MAILBOX1);
    assert_eq!(check_mailbox(&mut bus), Err(NvStatus(0x43)));
}

/// The indexed `0x100cd4` view of `acr_wpr_region::read_region`.
#[derive(Default)]
struct Indexed {
    data: [u32; 6],
    index: u32,
    check: u32,
    log: Vec<u32>,
    reads: Vec<u32>,
}
impl Indexed {
    /// Program one region exactly as the four stored values would read back.
    fn set_region(&mut self, region: u32, start: u64, end_inclusive: u64, third: u32, fourth: u32) {
        let shift = region * 4 - 4;
        self.data[(region * 2) as usize] = (start >> 12) as u32;
        self.data[(region * 2 + 1) as usize] = ((end_inclusive - 0x1_ffff) >> 12) as u32;
        self.data[0] = (self.data[0] & !(0xf << shift)) | (third & 0xf) << shift;
        self.data[1] = (self.data[1] & !(0xf << shift)) | (fourth & 0xf) << shift;
    }
}
impl RegisterIo for Indexed {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        assert_eq!(offset, acr_wpr_region::INDEXED_REGISTER);
        self.reads.push(self.index);
        Ok((self.data[self.index as usize] << 4) | self.index)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        assert_eq!(offset, acr_wpr_region::INDEXED_REGISTER);
        self.index = value & 0xf;
        Ok(())
    }
}
impl RegionServices for Indexed {
    fn nv031156(&mut self) -> Result<NvStatus, NvStatus> {
        Ok(NvStatus(self.check))
    }
    fn log_region(&mut self, _module: u32, _location: u32, region: u32) -> Result<(), NvStatus> {
        self.log.push(region);
        Ok(())
    }
}

const PRIMARY: u64 = 0x7_fde8_0000;
const BYTES: u32 = 0xe_0000;
const MASK: u32 = 0x1;
fn expect() -> WprExpectation {
    WprExpectation {
        primary: PRIMARY,
        allocation_bytes: BYTES,
        write_mask: MASK,
    }
}
fn matching() -> Indexed {
    let mut model = Indexed::default();
    model.set_region(1, PRIMARY, PRIMARY + u64::from(BYTES) - 1, MASK, MASK);
    // An unused region reads a start above zero and a lower end, which the
    // original turns into (0, 0) rather than (0, 0x1ffff).
    model.data[4] = 1;
    model.data[5] = 0;
    model
}

#[test]
fn the_expected_region_one_end_is_the_inclusive_last_byte() {
    assert_eq!(expect().end(), Some(PRIMARY + u64::from(BYTES) - 1));
    assert_ne!(expect().end(), Some(PRIMARY + u64::from(BYTES)));
    assert_eq!(
        WprExpectation {
            allocation_bytes: 0,
            ..expect()
        }
        .end(),
        None
    );
    assert_eq!(
        WprExpectation {
            primary: u64::MAX - 0x100,
            allocation_bytes: 0x200,
            write_mask: MASK,
        }
        .end(),
        None
    );
}

#[test]
fn zero_length_expectation_never_matches() {
    let mut model = matching();
    let zero = WprExpectation {
        allocation_bytes: 0,
        ..expect()
    };
    assert_eq!(check_regions(&mut model, zero), Ok(GENERIC));
}

#[test]
fn matching_regions_pass_with_an_inclusive_region_one() {
    let mut model = matching();
    assert_eq!(check_regions(&mut model, expect()), Ok(NvStatus::OK));
    // Both regions are read through the index register, region 1 first.
    assert_eq!(model.reads, [2, 3, 0, 1, 4, 5, 0, 1]);
    assert!(model.log.is_empty());
}

#[test]
fn a_wrong_start_end_mask_or_region_two_fails() {
    // Wrong start.
    let mut model = matching();
    model.data[2] += 1;
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    // Wrong end. The register carries 0x1000-granular data and the original
    // adds 0x1ffff, so one step of the stored value is what a mismatch can be;
    // the inclusive-last-byte requirement itself is asserted on `end()` below.
    let mut model = matching();
    model.data[3] += 1;
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    let mut model = matching();
    model.data[3] -= 1;
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    // Wrong write mask.
    let mut model = matching();
    model.set_region(1, PRIMARY, PRIMARY + u64::from(BYTES) - 1, 0, 0);
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    // Region 2 must read as empty: a start, a non-zero fourth nibble, and the
    // zero start with a raised end are all refused.
    let mut model = matching();
    model.set_region(2, 0x10_0000, 0x1f_ffff, 0, 0);
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    let mut model = matching();
    model.data[5] = 1;
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
    // Region 2's `fourth` nibble (index 1, bits 4..8) must be zero as well.
    let mut model = matching();
    model.data[1] |= 0x10;
    assert_eq!(check_regions(&mut model, expect()), Ok(GENERIC));
}

#[test]
fn a_nonzero_check_status_is_returned_unchanged() {
    for status in [0x11u32, 0x65, 0xffff] {
        let mut model = matching();
        model.check = status;
        assert_eq!(check_regions(&mut model, expect()), Ok(NvStatus(status)));
        assert!(model.reads.is_empty(), "no region read after the refusal");
    }
}

#[test]
fn out_of_range_regions_still_report_the_original_argument_error() {
    let mut model = matching();
    // The public helper refuses anything outside 1..=REGIONS through the log,
    // and check_regions only ever asks for 1 and 2.
    assert_eq!(
        acr_wpr_region::read_region(&mut model, 3),
        Ok(Err(NvStatus::INVALID_ARGUMENT))
    );
    assert_eq!(model.log.as_slice(), &[3]);
}
