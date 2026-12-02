//! 580.178.04 ACR post-run acceptance: the SEC2 mailboxes and both WPR regions.
//!
//! Evidence is `reports/gp106-sec2-wiring-spec.md` section F, which closed both
//! halves by executing the original functions:
//!
//! * `_nv016730rm` (`OBJACR+0x158`) reads `MAILBOX0` and then `MAILBOX1`,
//!   returns 0 only when `MAILBOX0 == 0`, and for `0xb` calls `_nv016938rm`
//!   (`OBJACR+0x1a0`) which reads `MAILBOX1` a second time and only logs it.
//!   The final status stays `0xffff`; the extra read cannot turn a failure into
//!   success and Nouveau's `0xcafebeef` is not used.
//! * `_nv016974rm` reads region 1 and 2 through `0x100cd4`
//!   (`acr_wpr_region::read_region`, pinned by its own binary oracle) and
//!   compares them the way `acr_load::check_regions` does: an inclusive range
//!   for region 1 plus the write mask, and an empty region 2.
use super::acr_wpr_region::{self, Region, Services as RegionServices};
use super::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// SEC2 Falcon base on GP106.
pub const BASE: u32 = 0x87000;
/// `MAILBOX0` / `MAILBOX1` of that Falcon.
pub const MAILBOX0: u32 = BASE + 0x40;
pub const MAILBOX1: u32 = BASE + 0x44;
/// The value that makes the original read `MAILBOX1` again.
pub const SECONDARY: u32 = 0xb;
/// `NV_ERR_GENERIC`, the status `_nv016730rm` returns for any nonzero mailbox.
pub const GENERIC: NvStatus = NvStatus(0xffff);

/// Everything the two reads observed, for the owner's diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mailbox {
    pub first: u32,
    /// The `MAILBOX1` value read before the branch.
    pub second: u32,
    /// The second `MAILBOX1` read of the `0xb` branch (`_nv016938rm`).
    pub secondary: Option<u32>,
}

/// `_nv016730rm` with `_nv016938rm` folded in.
///
/// The outer result is the register transport, the inner one the executed
/// status: `Ok(OK)` only when `MAILBOX0 == 0`, `Ok(0xffff)` for every other
/// value. Both mailboxes are read before the branch, exactly as the original
/// does, so the read order does not depend on the value.
pub fn check_mailbox<R: RegisterIo>(io: &mut R) -> Result<(NvStatus, Mailbox), NvStatus> {
    let first = io.read32(MAILBOX0)?;
    let second = io.read32(MAILBOX1)?;
    let mut observed = Mailbox {
        first,
        second,
        secondary: None,
    };
    if first == 0 {
        return Ok((NvStatus::OK, observed));
    }
    if first == SECONDARY {
        observed.secondary = Some(io.read32(MAILBOX1)?);
    }
    Ok((GENERIC, observed))
}

/// The region-1 expectation: the WPR primary and its write mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WprExpectation {
    /// `metadata.primary.address()`.
    pub primary: u64,
    /// `metadata.request.allocation_bytes`.
    pub allocation_bytes: u32,
    /// `metadata.request.attributes[1]`.
    pub write_mask: u32,
}
impl WprExpectation {
    /// The inclusive end of region 1, as `_nv016974rm` compares it.
    /// Returns `None` when `allocation_bytes == 0` or the range overflows `u64`.
    pub const fn end(self) -> Option<u64> {
        if self.allocation_bytes == 0 {
            return None;
        }
        match self.primary.checked_add(self.allocation_bytes as u64) {
            Some(limit) => limit.checked_sub(1),
            None => None,
        }
    }
}

/// `_nv016974rm` over `acr_wpr_region::read_region`.
///
/// A nonzero executed status from `nv031156` is returned as it came back, and a
/// field mismatch is `0xffff`; only a full match is `OK`. Region 2 has no
/// allocation, so it must read as empty.
pub fn check_regions<S: RegionServices>(
    io: &mut S,
    expect: WprExpectation,
) -> Result<NvStatus, NvStatus> {
    let first = match acr_wpr_region::read_region(io, 1)? {
        Ok(region) => region,
        Err(status) => return Ok(status),
    };
    if !region_one_matches(first, expect) {
        return Ok(GENERIC);
    }
    let second = match acr_wpr_region::read_region(io, 2)? {
        Ok(region) => region,
        Err(status) => return Ok(status),
    };
    if !region_two_matches(second) {
        return Ok(GENERIC);
    }
    Ok(NvStatus::OK)
}

fn region_one_matches(read: Region, expect: WprExpectation) -> bool {
    let Some(expected_end) = expect.end() else {
        return false;
    };
    read.start == expect.primary && read.end == expected_end && read.fourth == expect.write_mask
}

fn region_two_matches(read: Region) -> bool {
    read.start == 0 && read.end == 0 && read.fourth == 0
}

#[cfg(test)]
#[path = "gp106_acr_verify_tests.rs"]
mod tests;
