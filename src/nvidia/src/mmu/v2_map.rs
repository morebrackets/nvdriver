//! Pure MMU v2 (Pascal–Ampere 49-bit dual-PDE) GPU page-table mapping, demotion,
//! and unmapping helpers for GSP-RM SplitVAS and BAR1 setup.
//!
//! Uses only scalar `u64`/`u32`/`u8` operations (zero SIMD, zero `memcpy`/`memset`/`memmove`).

use crate::rmapi::status;
use nv_rs_abi::NvStatus;

pub const PAGE_4K: u64 = 0x1000;
pub const PAGE_64K: u64 = 0x1_0000;
pub const PAGE_2M: u64 = 0x20_0000;
pub const VA_LIMIT: u64 = 1u64 << 49;
pub const VIDMEM_PHYS_LIMIT: u64 = 1u64 << 37;
pub const SYSMEM_PHYS_LIMIT: u64 = 1u64 << 58;
pub const APERTURE_VIDMEM: u64 = 0;
pub const APERTURE_SYSMEM_COHERENT: u64 = 2;
pub const KIND_PITCH: u8 = 0x00;
pub const KIND_GENERIC_MEMORY: u8 = 0x06;
pub const KIND_GENERIC_MEMORY_COMPRESSIBLE_DISABLE_PLC: u8 = 0x09;
pub const KIND_SMSKED_MESSAGE: u8 = 0x0f;

/// Record of a page-table block whose parent link could not be confirmed cleared
/// (or restored) due to an MMIO/PRAMIN error.
///
/// Unlike ordinary deferred-free records queued via `V2TableHost::defer_table_free`,
/// an `UnresolvedDetach` MUST NOT be freed by `drain_deferred_table_frees` until
/// `parent_addr` is confirmed no longer linking `phys`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnresolvedDetach {
    pub pde3: u64,
    pub parent_addr: u64,
    pub expected_entry: u64,
    pub phys: u64,
    pub bytes: u64,
    /// `true` when `parent_addr` may hold a mismatched/corrupt PDE pointer (e.g.
    /// a torn two-part write for a table above 64 GiB) or an unreadable/unknown
    /// state rather than a confirmed valid link to `phys`.
    /// Ordinary traversal (`prepare_v2_tables`, `map_*`, `unmap_range`) MUST be
    /// refused until quiesced `reclaim_v2_tables` reconciles every corrupt link.
    pub link_corrupt: bool,
}

/// Backing access abstraction for 5-level MMU v2 page-table operations (PRAMIN in
/// kernel mode, or an in-memory mock table in unit tests).
pub trait V2TableHost {
    fn read32(&mut self, phys: u64) -> u32;
    fn write32(&mut self, phys: u64, val: u32);
    fn zero(&mut self, phys: u64, bytes: u64);
    fn try_read32(&mut self, phys: u64) -> Result<u32, NvStatus> {
        Ok(self.read32(phys))
    }
    fn try_write32(&mut self, phys: u64, val: u32) -> Result<(), NvStatus> {
        self.write32(phys, val);
        Ok(())
    }
    fn try_zero(&mut self, phys: u64, bytes: u64) -> Result<(), NvStatus> {
        self.zero(phys, bytes);
        Ok(())
    }
    fn try_read64(&mut self, phys: u64) -> Result<u64, NvStatus> {
        let lo = u64::from(self.try_read32(phys)?);
        let hi = u64::from(self.try_read32(phys + 4)?);
        Ok(lo | (hi << 32))
    }
    fn try_write64(&mut self, phys: u64, val: u64) -> Result<(), NvStatus> {
        self.try_write32(phys, val as u32)?;
        self.try_write32(phys + 4, (val >> 32) as u32)
    }
    fn try_is_zero_table(&mut self, base: u64, u64_count: u64) -> Result<bool, NvStatus> {
        let mut i = 0u64;
        while i < u64_count {
            if self.try_read64(base + i * 8)? != 0 {
                return Ok(false);
            }
            i += 1;
        }
        Ok(true)
    }
    fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64>;
    fn free_vram(&mut self, _phys: u64, _bytes: u64) {}
    fn sysmem_dma(&mut self, page_index: u64) -> Option<u64>;
    /// Optional batch lookup that resolves `page_count` consecutive sysmem DMA addresses
    /// starting at `start_page` into the host's DMA journal. Returns `Ok(true)` if handled,
    /// `Ok(false)` to fall back to per-page `sysmem_dma`, or `Err(status)` on failure.
    fn sysmem_dma_batch(&mut self, _start_page: u64, _page_count: u64) -> Result<bool, NvStatus> {
        Ok(false)
    }
    /// Hint that a host-owned page table `[base, base + u64_count * 8)` was just zeroed.
    fn pt_mark_zero_table(&mut self, _base: u64, _u64_count: u16) {}
    /// Returns `true` only when the host positively knows the 64-bit entry at `phys` is zero.
    fn pt_entry_known_zero(&self, _phys: u64) -> bool {
        false
    }
    fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus;
    /// Reserves capacity for at least `additional` deferred table-free records before
    /// detaching empty page tables from their parent entries.
    ///
    /// Defaults to `false` because the default `defer_table_free` is a no-op; hosts that
    /// support deferred table reclamation must override `reserve_deferred_table_frees`,
    /// `defer_table_free`, and `drain_deferred_table_frees` together.
    fn reserve_deferred_table_frees(&mut self, _additional: usize) -> bool {
        false
    }
    /// Records a detached page-table VRAM block whose parent entry is already cleared,
    /// to be freed once a subsequent TLB invalidation or MMU teardown succeeds.
    fn defer_table_free(&mut self, _pde3: u64, _phys: u64, _bytes: u64) {}
    /// Drains any previously deferred detached page-table blocks for `pde3` after
    /// a successful invalidation.
    fn drain_deferred_table_frees(&mut self, _pde3: u64) {}
    /// Reserves capacity for at least `additional` unresolved-detach recovery
    /// records before any fallible parent-link mutation.
    ///
    /// Defaults to `false` so hosts cannot silently drop unresolved-detach records;
    /// hosts supporting table publication/unmapping/reclamation must override
    /// `reserve_unresolved_detaches`, `record_unresolved_detach`,
    /// `peek_unresolved_detach`, `pop_unresolved_detach_for_parent`,
    /// `retire_unresolved_detach`, `has_corrupt_unresolved_detach`, and
    /// `has_unresolved_detach_in_range` together.
    fn reserve_unresolved_detaches(&mut self, _additional: usize) -> bool {
        false
    }
    /// Records a page-table block whose parent link could not be confirmed cleared
    /// after an I/O error. Must NOT be freed by `drain_deferred_table_frees`.
    /// Implementations MUST deduplicate by `(pde3, parent_addr, phys)` while
    /// preserving `link_corrupt |= record.link_corrupt` so each allocation is
    /// reclaimed at most once.
    fn record_unresolved_detach(&mut self, _record: UnresolvedDetach) {}
    /// Returns the `index`-th previously recorded unresolved detach for `pde3`
    /// without removing it from host-owned storage, so quiesced teardown
    /// (`reclaim_v2_tables`) can keep live records in host storage (preserving host
    /// capacity reservations and avoiding fixed-size local staging buffers).
    fn peek_unresolved_detach(&self, _pde3: u64, _index: usize) -> Option<UnresolvedDetach> {
        None
    }
    /// Pops one unresolved detach for `(pde3, parent_addr)` so
    /// `reclaim_v2_tables` can reconcile all records sharing the same parent slot
    /// together regardless of host storage order (FIFO, LIFO, etc.).
    fn pop_unresolved_detach_for_parent(
        &mut self,
        _pde3: u64,
        _parent_addr: u64,
    ) -> Option<UnresolvedDetach> {
        None
    }
    /// Retires any matching unresolved-detach record once a retry takes ownership
    /// of freeing `phys` from `parent_addr`, preventing later double-free or writes
    /// to a recycled `parent_addr` at teardown.
    fn retire_unresolved_detach(&mut self, _pde3: u64, _parent_addr: u64, _phys: u64) {}
    /// Returns `true` if `pde3` currently has any unresolved-detach record whose
    /// parent link is corrupt or unknown (`link_corrupt == true`).
    ///
    /// Defaults to `true` (fail-closed) so a host cannot silently permit ordinary
    /// page-table walks across a potentially corrupt directory pointer.
    fn has_corrupt_unresolved_detach(&self, _pde3: u64) -> bool {
        true
    }
    /// Returns `true` if `pde3` currently has any unresolved-detach record whose
    /// `parent_addr` lies within `[base, base + bytes)`.
    ///
    /// Defaults to `true` (fail-closed) so a host cannot silently free a parent
    /// container table while child recovery records still reference addresses in it.
    fn has_unresolved_detach_in_range(&self, _pde3: u64, _base: u64, _bytes: u64) -> bool {
        true
    }
    fn journal_clear(&mut self) {}
    fn journal_reserve_ptes(&mut self, _count: usize) -> bool {
        false
    }
    fn journal_push_pte(&mut self, _addr: u64, _old_val: u64) -> bool {
        false
    }
    fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
        None
    }
    fn journal_push_dma(&mut self, _phys: u64) -> bool {
        false
    }
    fn journal_get_dma(&self, _index: usize) -> Option<u64> {
        None
    }
    fn set_map_unconfirmed(&mut self, _unconfirmed: bool) {}
}

#[inline(never)]
fn try_read64(host: &mut impl V2TableHost, phys: u64) -> Result<u64, NvStatus> {
    host.try_read64(phys)
}

#[inline(never)]
fn try_write64(host: &mut impl V2TableHost, phys: u64, val: u64) -> Result<(), NvStatus> {
    host.try_write64(phys, val)
}

#[inline(never)]
fn write64_journaled(host: &mut impl V2TableHost, phys: u64, val: u64) -> Result<(), NvStatus> {
    let old = if host.pt_entry_known_zero(phys) {
        0
    } else {
        try_read64(host, phys)?
    };
    if !host.journal_push_pte(phys, old) {
        return Err(status::NO_MEMORY);
    }
    try_write64(host, phys, val)
}

#[inline(never)]
fn rollback_journaled_ptes(host: &mut impl V2TableHost, pde3: u64) -> bool {
    let mut io_ok = true;
    while let Some((addr, old)) = host.journal_pop_pte() {
        if try_write64(host, addr, old).is_err() {
            io_ok = false;
        }
    }
    let inv_st = host.flush_and_invalidate(pde3);
    host.journal_clear();
    if io_ok && inv_st == NvStatus::OK {
        host.drain_deferred_table_frees(pde3);
        host.set_map_unconfirmed(false);
        true
    } else {
        host.set_map_unconfirmed(true);
        false
    }
}

/// Encodes an MMU v2 64-bit PTE (`gp100/dev_mmu.h` `NV_MMU_VER2_PTE_*`):
/// - bit 0: `VALID`
/// - bits 2:1: `APERTURE` (`0` = VIDMEM, `2` = SYSMEM_COHERENT)
/// - bit 3: `VOL`
/// - bit 6: `READ_ONLY`
/// - bits 53:8 / 35:8: `phys >> 12`
/// - bits 63:56: `KIND`
#[inline(never)]
pub const fn encode_v2_pte(
    phys: u64,
    aperture: u64,
    pte_kind: u8,
    read_only: bool,
    volatile: bool,
) -> u64 {
    let mut pte = ((pte_kind as u64) << 56) | ((phys >> 12) << 8) | ((aperture & 3) << 1) | 0x01;
    if volatile {
        pte |= 1 << 3;
    }
    if read_only {
        pte |= 1 << 6;
    }
    pte
}

#[inline(never)]
fn entry_phys(entry: u64) -> u64 {
    let aperture = (entry >> 1) & 3;
    let mask = if aperture == 0 {
        0x0fff_ffffu64
    } else {
        0x3fff_ffff_ffffu64
    };
    ((entry >> 8) & mask) << 12
}

#[inline(never)]
fn pte_meta(entry: u64) -> u64 {
    entry & ((0xffu64 << 56) | 0xffu64)
}

#[inline]
fn parent_still_links(val: u64) -> bool {
    (val & 0x7) == 2
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnlinkOutcome {
    /// Both dwords of `target_entry` were written cleanly.
    ConfirmedClean,
    /// Writing `target_entry` failed partway, but readback confirmed `parent_addr`
    /// is no longer a live PDE link (e.g., low dword cleared, high dword failed).
    DetachedPartial(NvStatus),
    /// Readback confirmed `parent_addr` still holds a live PDE link pointing to `child_phys`.
    StillLinkedExact(NvStatus),
    /// Readback confirmed `parent_addr` holds a live PDE link pointing to a different
    /// physical address (e.g., partial low-dword write for a table above 64 GiB).
    StillLinkedMismatch(NvStatus),
    /// Both the write and the verification readback failed.
    Unknown(NvStatus),
}

#[inline(never)]
fn unlink_or_restore_parent(
    host: &mut impl V2TableHost,
    parent_addr: u64,
    target_entry: u64,
    child_phys: u64,
) -> UnlinkOutcome {
    match try_write64(host, parent_addr, target_entry) {
        Ok(()) => UnlinkOutcome::ConfirmedClean,
        Err(st) => match try_read64(host, parent_addr) {
            Ok(cur) => {
                if !parent_still_links(cur) {
                    UnlinkOutcome::DetachedPartial(st)
                } else if entry_phys(cur) == child_phys {
                    UnlinkOutcome::StillLinkedExact(st)
                } else {
                    UnlinkOutcome::StillLinkedMismatch(st)
                }
            }
            Err(_) => UnlinkOutcome::Unknown(st),
        },
    }
}

#[inline(never)]
fn publish_table_or_recover(
    host: &mut impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    old_entry: u64,
    new_entry: u64,
    table_phys: u64,
    bytes: u64,
) -> Result<(), NvStatus> {
    if !host.reserve_deferred_table_frees(1) || !host.reserve_unresolved_detaches(1) {
        host.free_vram(table_phys, bytes);
        return Err(status::NO_MEMORY);
    }
    if let Err(st) = try_write64(host, parent_addr, new_entry) {
        // `try_write64` may have already written the low dword, exposing `table_phys`
        // to the GPU. Only free or defer-free `table_phys` once we confirm `parent_addr`
        // no longer links `table_phys`; otherwise retain an unresolved-detach record
        // outside the ordinary drainable queue.
        match unlink_or_restore_parent(host, parent_addr, old_entry, table_phys) {
            UnlinkOutcome::ConfirmedClean => {
                if host.flush_and_invalidate(pde3) == NvStatus::OK {
                    host.free_vram(table_phys, bytes);
                } else {
                    host.defer_table_free(pde3, table_phys, bytes);
                    host.set_map_unconfirmed(true);
                }
            }
            UnlinkOutcome::DetachedPartial(_) => {
                host.defer_table_free(pde3, table_phys, bytes);
                host.set_map_unconfirmed(true);
            }
            UnlinkOutcome::StillLinkedExact(_) => {
                host.record_unresolved_detach(UnresolvedDetach {
                    pde3,
                    parent_addr,
                    expected_entry: new_entry,
                    phys: table_phys,
                    bytes,
                    link_corrupt: false,
                });
                host.set_map_unconfirmed(true);
            }
            UnlinkOutcome::StillLinkedMismatch(_) | UnlinkOutcome::Unknown(_) => {
                host.record_unresolved_detach(UnresolvedDetach {
                    pde3,
                    parent_addr,
                    expected_entry: new_entry,
                    phys: table_phys,
                    bytes,
                    link_corrupt: true,
                });
                host.set_map_unconfirmed(true);
            }
        }
        return Err(st);
    }
    Ok(())
}

#[inline(never)]
fn walk_or_alloc_pde0(host: &mut impl V2TableHost, pde3: u64, va: u64) -> Result<u64, NvStatus> {
    let i3 = (va >> 47) & 0x3;
    let pde2 = read_or_alloc_pde(host, pde3, pde3 + i3 * 8, PAGE_4K)?;
    let i2 = (va >> 38) & 0x1ff;
    let pde1 = read_or_alloc_pde(host, pde3, pde2 + i2 * 8, PAGE_4K)?;
    let i1 = (va >> 29) & 0x1ff;
    read_or_alloc_pde(host, pde3, pde1 + i1 * 8, 0x2000)
}

#[inline(never)]
fn read_or_alloc_pde(
    host: &mut impl V2TableHost,
    pde3: u64,
    entry_addr: u64,
    bytes: u64,
) -> Result<u64, NvStatus> {
    let existing = try_read64(host, entry_addr)?;
    if (existing & 0x6) == 2 {
        Ok(entry_phys(existing))
    } else {
        let page = host.alloc_vram(bytes, PAGE_4K).ok_or(status::NO_MEMORY)?;
        if let Err(st) = host.try_zero(page, bytes) {
            host.free_vram(page, bytes);
            return Err(st);
        }
        host.pt_mark_zero_table(page, 512);
        publish_table_or_recover(
            host,
            pde3,
            entry_addr,
            existing,
            ((page >> 12) << 8) | 2,
            page,
            bytes,
        )?;
        Ok(page)
    }
}

#[inline(never)]
fn walk_pde0_existing(
    host: &mut impl V2TableHost,
    pde3: u64,
    va: u64,
) -> Result<Option<u64>, NvStatus> {
    let i3 = (va >> 47) & 0x3;
    let e3 = try_read64(host, pde3 + i3 * 8)?;
    if (e3 & 0x6) != 2 {
        return Ok(None);
    }
    let pde2 = entry_phys(e3);
    let i2 = (va >> 38) & 0x1ff;
    let e2 = try_read64(host, pde2 + i2 * 8)?;
    if (e2 & 0x6) != 2 {
        return Ok(None);
    }
    let pde1 = entry_phys(e2);
    let i1 = (va >> 29) & 0x1ff;
    let e1 = try_read64(host, pde1 + i1 * 8)?;
    if (e1 & 0x6) != 2 {
        return Ok(None);
    }
    Ok(Some(entry_phys(e1)))
}

/// Pops and coalesces any existing unresolved-detach record(s) for `(pde3, parent_addr, phys)`
/// without losing unrelated records stored at `parent_addr`.
///
/// Used by `demote_2m_to_4k` so a retry that reuses an already-linked replacement table reuses
/// its own recovery slot (even when capacity is 1) and never appends duplicate records on an
/// append-only host.
#[inline(never)]
fn take_matching_unresolved_detach(
    host: &mut impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    phys: u64,
) -> Option<UnresolvedDetach> {
    let mut matched: Option<UnresolvedDetach> = None;
    let mut others: [Option<UnresolvedDetach>; 4] = [None; 4];
    let mut other_len = 0usize;
    while let Some(rec) = host.pop_unresolved_detach_for_parent(pde3, parent_addr) {
        if rec.phys == phys {
            match &mut matched {
                Some(existing) => existing.link_corrupt |= rec.link_corrupt,
                None => matched = Some(rec),
            }
        } else if other_len < others.len() {
            others[other_len] = Some(rec);
            other_len += 1;
        } else {
            host.record_unresolved_detach(rec);
            break;
        }
    }
    for slot in &mut others[..other_len] {
        if let Some(rec) = slot.take() {
            host.record_unresolved_detach(rec);
        }
    }
    matched
}

#[inline(never)]
fn demote_2m_to_4k(
    host: &mut impl V2TableHost,
    pde3: u64,
    slot_addr: u64,
    big_entry: u64,
) -> Result<u64, NvStatus> {
    let base_phys = entry_phys(big_entry);
    let meta = pte_meta(big_entry);
    // If an earlier failed demotion restored `big_entry` while leaving its
    // replacement 4 KiB table linked in `slot_addr + 8`, reuse that table
    // (and any recovery slot it already owns) instead of requiring an extra
    // recovery slot or stacking duplicate records on the slot.
    let existing_small = try_read64(host, slot_addr + 8)?;
    let (pte4k, reused, owned_rec) = if (existing_small & 0x6) == 2 {
        let existing_phys = entry_phys(existing_small);
        let owned = take_matching_unresolved_detach(host, pde3, slot_addr + 8, existing_phys);
        (existing_phys, true, owned)
    } else {
        (0u64, false, None)
    };
    if !host.reserve_deferred_table_frees(1)
        || (owned_rec.is_none() && !host.reserve_unresolved_detaches(1))
    {
        if let Some(rec) = owned_rec {
            host.record_unresolved_detach(rec);
        }
        return Err(status::NO_MEMORY);
    }
    let pte4k = if reused {
        pte4k
    } else {
        match host.alloc_vram(PAGE_4K, PAGE_4K) {
            Some(p) => p,
            None => return Err(status::NO_MEMORY),
        }
    };
    for k in 0..512u64 {
        let phys = base_phys + k * PAGE_4K;
        if let Err(st) = try_write64(host, pte4k + k * 8, meta | ((phys >> 12) << 8)) {
            if let Some(rec) = owned_rec {
                host.record_unresolved_detach(rec);
            }
            if !reused {
                host.free_vram(pte4k, PAGE_4K);
            }
            return Err(st);
        }
    }
    let small_entry = ((pte4k >> 12) << 8) | 2;
    if !reused {
        publish_table_or_recover(
            host,
            pde3,
            slot_addr + 8,
            existing_small,
            small_entry,
            pte4k,
            PAGE_4K,
        )?;
    }
    if let Err(st) = try_write64(host, slot_addr, 0) {
        let prev_corrupt = owned_rec.is_some_and(|r| r.link_corrupt);
        // Clearing `slot_addr` may have cleared its low dword (unmapping the 2 MiB
        // leaf). Restore `big_entry` FIRST before removing the replacement 4 KiB
        // table; if `big_entry` cannot be confirmed restored, keep `pte4k` linked
        // so the 2 MiB range stays mapped and owned by the page-table tree.
        if try_write64(host, slot_addr, big_entry).is_ok() {
            match unlink_or_restore_parent(host, slot_addr + 8, 0, pte4k) {
                UnlinkOutcome::ConfirmedClean => {
                    host.retire_unresolved_detach(pde3, slot_addr + 8, pte4k);
                    if host.flush_and_invalidate(pde3) == NvStatus::OK {
                        host.free_vram(pte4k, PAGE_4K);
                    } else {
                        host.defer_table_free(pde3, pte4k, PAGE_4K);
                        host.set_map_unconfirmed(true);
                    }
                }
                UnlinkOutcome::DetachedPartial(_) => {
                    host.retire_unresolved_detach(pde3, slot_addr + 8, pte4k);
                    host.defer_table_free(pde3, pte4k, PAGE_4K);
                    host.set_map_unconfirmed(true);
                }
                UnlinkOutcome::StillLinkedExact(_) => {
                    host.record_unresolved_detach(UnresolvedDetach {
                        pde3,
                        parent_addr: slot_addr + 8,
                        expected_entry: small_entry,
                        phys: pte4k,
                        bytes: PAGE_4K,
                        link_corrupt: prev_corrupt,
                    });
                    host.set_map_unconfirmed(true);
                }
                UnlinkOutcome::StillLinkedMismatch(_) | UnlinkOutcome::Unknown(_) => {
                    host.record_unresolved_detach(UnresolvedDetach {
                        pde3,
                        parent_addr: slot_addr + 8,
                        expected_entry: small_entry,
                        phys: pte4k,
                        bytes: PAGE_4K,
                        link_corrupt: true,
                    });
                    host.set_map_unconfirmed(true);
                }
            }
        } else {
            if let Some(rec) = owned_rec {
                host.record_unresolved_detach(rec);
            }
            host.set_map_unconfirmed(true);
        }
        return Err(st);
    }
    if reused {
        host.retire_unresolved_detach(pde3, slot_addr + 8, pte4k);
    }
    Ok(pte4k)
}

#[inline(never)]
fn demote_2m_to_64k(
    host: &mut impl V2TableHost,
    pde3: u64,
    slot_addr: u64,
    big_entry: u64,
) -> Result<u64, NvStatus> {
    let base_phys = entry_phys(big_entry);
    let meta = pte_meta(big_entry);
    let pt_big = host.alloc_vram(PAGE_4K, PAGE_4K).ok_or(status::NO_MEMORY)?;
    if let Err(st) = host.try_zero(pt_big, PAGE_4K) {
        host.free_vram(pt_big, PAGE_4K);
        return Err(st);
    }
    host.pt_mark_zero_table(pt_big, 32);
    for k in 0..32u64 {
        let phys = base_phys + k * PAGE_64K;
        if let Err(st) = try_write64(host, pt_big + k * 8, meta | ((phys >> 12) << 8)) {
            host.free_vram(pt_big, PAGE_4K);
            return Err(st);
        }
    }
    publish_table_or_recover(
        host,
        pde3,
        slot_addr,
        big_entry,
        ((pt_big >> 12) << 8) | 2,
        pt_big,
        PAGE_4K,
    )?;
    Ok(pt_big)
}

#[inline(never)]
fn ensure_slot_pte4k(
    host: &mut impl V2TableHost,
    pde3: u64,
    slot_addr: u64,
) -> Result<u64, NvStatus> {
    let big = try_read64(host, slot_addr)?;
    if (big & 0x1) != 0 {
        return demote_2m_to_4k(host, pde3, slot_addr, big);
    }
    let small = try_read64(host, slot_addr + 8)?;
    if (small & 0x6) == 2 {
        Ok(entry_phys(small))
    } else {
        let page = host.alloc_vram(PAGE_4K, PAGE_4K).ok_or(status::NO_MEMORY)?;
        if let Err(st) = host.try_zero(page, PAGE_4K) {
            host.free_vram(page, PAGE_4K);
            return Err(st);
        }
        host.pt_mark_zero_table(page, 512);
        publish_table_or_recover(
            host,
            pde3,
            slot_addr + 8,
            small,
            ((page >> 12) << 8) | 2,
            page,
            PAGE_4K,
        )?;
        Ok(page)
    }
}

#[inline(never)]
fn demote_64k_entry_to_4k(
    host: &mut impl V2TableHost,
    pde3: u64,
    slot_addr: u64,
    pt_big: u64,
    big_idx: u64,
) -> Result<u64, NvStatus> {
    let pte64 = try_read64(host, pt_big + big_idx * 8)?;
    let pte4k = ensure_slot_pte4k(host, pde3, slot_addr)?;
    if (pte64 & 0x1) != 0 {
        let base_phys = entry_phys(pte64);
        let meta = pte_meta(pte64);
        let start = big_idx * 16;
        for k in 0..16u64 {
            let phys = base_phys + k * PAGE_4K;
            try_write64(host, pte4k + (start + k) * 8, meta | ((phys >> 12) << 8))?;
        }
        try_write64(host, pt_big + big_idx * 8, 0)?;
    }
    Ok(pte4k)
}

fn validate_va_span(va_base: u64, size: u64) -> Result<u64, NvStatus> {
    let page_count = size.div_ceil(PAGE_4K);
    if page_count == 0 {
        return Ok(0);
    }
    if (va_base & (PAGE_4K - 1)) != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let total_bytes = page_count
        .checked_mul(PAGE_4K)
        .ok_or(status::INVALID_ARGUMENT)?;
    let va_end = va_base
        .checked_add(total_bytes)
        .ok_or(status::INVALID_ARGUMENT)?;
    if va_end > VA_LIMIT {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(total_bytes)
}

fn is_zero_region(
    host: &mut impl V2TableHost,
    base: u64,
    u64_count: u64,
) -> Result<bool, NvStatus> {
    host.try_is_zero_table(base, u64_count)
}

struct FreeBatch {
    entries: [(u64, u64); 4],
    len: usize,
    unresolved: Option<UnresolvedDetach>,
    failed: Option<NvStatus>,
}

impl FreeBatch {
    fn new() -> Self {
        Self {
            entries: [
                (core::hint::black_box(0), core::hint::black_box(0)),
                (core::hint::black_box(0), core::hint::black_box(0)),
                (core::hint::black_box(0), core::hint::black_box(0)),
                (core::hint::black_box(0), core::hint::black_box(0)),
            ],
            len: 0,
            unresolved: None,
            failed: None,
        }
    }

    fn flush_and_free(&mut self, host: &mut impl V2TableHost, pde3: u64) -> NvStatus {
        if let Some(unres) = self.unresolved.take() {
            host.record_unresolved_detach(unres);
        }
        if let Some(st) = self.failed {
            let mut i = 0usize;
            while i < self.len {
                let (phys, bytes) = self.entries[i];
                host.defer_table_free(pde3, phys, bytes);
                i += 1;
            }
            self.len = 0;
            return st;
        }
        let st = host.flush_and_invalidate(pde3);
        if st != NvStatus::OK {
            // Retain confirmed-detached tables in owner-managed pending-free list until a
            // later invalidation or MMU teardown succeeds.
            let mut i = 0usize;
            while i < self.len {
                let (phys, bytes) = self.entries[i];
                host.defer_table_free(pde3, phys, bytes);
                i += 1;
            }
            self.len = 0;
            self.failed = Some(st);
            return st;
        }
        let mut i = 0usize;
        while i < self.len {
            let (phys, bytes) = self.entries[i];
            host.free_vram(phys, bytes);
            i += 1;
        }
        host.drain_deferred_table_frees(pde3);
        self.len = 0;
        NvStatus::OK
    }

    fn detach_empty_table(
        &mut self,
        host: &mut impl V2TableHost,
        pde3: u64,
        parent_addr: u64,
        old_entry: u64,
        phys: u64,
        bytes: u64,
    ) -> Result<bool, NvStatus> {
        if self.failed.is_some() {
            return Ok(false);
        }
        if self.len == self.entries.len() {
            let _ = self.flush_and_free(host, pde3);
            if self.failed.is_some() {
                return Ok(false);
            }
        }
        if !host.reserve_deferred_table_frees(self.len.saturating_add(1))
            || !host.reserve_unresolved_detaches(1)
        {
            return Ok(false);
        }
        // Only place `phys` into the ordinary deferred-free batch once the parent link
        // is confirmed cleared. Retire any prior unresolved-detach record for this
        // `(parent_addr, phys)` once this batch takes ownership of releasing `phys`.
        match unlink_or_restore_parent(host, parent_addr, 0, phys) {
            UnlinkOutcome::ConfirmedClean => {
                host.retire_unresolved_detach(pde3, parent_addr, phys);
                let slot = self.len;
                self.entries[slot] = (phys, bytes);
                self.len += 1;
                Ok(true)
            }
            UnlinkOutcome::DetachedPartial(st) => {
                host.retire_unresolved_detach(pde3, parent_addr, phys);
                let slot = self.len;
                self.entries[slot] = (phys, bytes);
                self.len += 1;
                self.failed = Some(st);
                host.set_map_unconfirmed(true);
                Err(st)
            }
            UnlinkOutcome::StillLinkedExact(st) => {
                self.unresolved = Some(UnresolvedDetach {
                    pde3,
                    parent_addr,
                    expected_entry: old_entry,
                    phys,
                    bytes,
                    link_corrupt: false,
                });
                self.failed = Some(st);
                host.set_map_unconfirmed(true);
                Err(st)
            }
            UnlinkOutcome::StillLinkedMismatch(st) | UnlinkOutcome::Unknown(st) => {
                self.unresolved = Some(UnresolvedDetach {
                    pde3,
                    parent_addr,
                    expected_entry: old_entry,
                    phys,
                    bytes,
                    link_corrupt: true,
                });
                self.failed = Some(st);
                host.set_map_unconfirmed(true);
                Err(st)
            }
        }
    }
}

const SPLITVAS_RESERVED_START: u64 = 0x1_0000_0000;
const SPLITVAS_RESERVED_END: u64 = 0x1_2000_0000;

#[inline]
const fn overlaps_splitvas_reserved(va_base: u64, total_bytes: u64) -> bool {
    va_base < SPLITVAS_RESERVED_END && va_base.saturating_add(total_bytes) > SPLITVAS_RESERVED_START
}

/// Pre-allocates intermediate PDE2/PDE1/PDE0 tables covering `[va_base, va_base + ceil_4k(size))`
/// without modifying any leaf PTEs or forcing 4 KiB leaf tables.
#[inline(never)]
pub fn prepare_v2_tables(
    host: &mut impl V2TableHost,
    pde3: u64,
    va_base: u64,
    size: u64,
) -> NvStatus {
    if pde3 == 0 || host.has_corrupt_unresolved_detach(pde3) {
        return status::INVALID_STATE;
    }
    let total_bytes = match validate_va_span(va_base, size) {
        Ok(0) => return NvStatus::OK,
        Ok(b) => b,
        Err(st) => return st,
    };
    if overlaps_splitvas_reserved(va_base, total_bytes) {
        return status::INVALID_ARGUMENT;
    }
    let mut off = 0u64;
    while off < total_bytes {
        let cur_va = va_base + off;
        if let Err(st) = walk_or_alloc_pde0(host, pde3, cur_va) {
            return st;
        }
        let step = (PAGE_2M - (cur_va & (PAGE_2M - 1))).min(total_bytes - off);
        off += step;
    }
    NvStatus::OK
}

/// Maps `[va_base, va_base + ceil_4k(size))` to contiguous VRAM starting at `vram_phys`
/// using the largest aligned MMU v2 page size (`2 MiB`, `64 KiB`, `4 KiB`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn map_vram_range(
    host: &mut impl V2TableHost,
    pde3: u64,
    va_base: u64,
    vram_phys: u64,
    size: u64,
    pte_kind: u8,
    read_only: bool,
    volatile: bool,
) -> NvStatus {
    if pde3 == 0 || host.has_corrupt_unresolved_detach(pde3) {
        return status::INVALID_STATE;
    }
    let total_bytes = match validate_va_span(va_base, size) {
        Ok(0) => return NvStatus::OK,
        Ok(b) => b,
        Err(st) => return st,
    };
    if (vram_phys & (PAGE_4K - 1)) != 0
        || vram_phys
            .checked_add(total_bytes)
            .is_none_or(|end| end > VIDMEM_PHYS_LIMIT)
        || overlaps_splitvas_reserved(va_base, total_bytes)
    {
        return status::INVALID_ARGUMENT;
    }

    host.set_map_unconfirmed(false);
    host.journal_clear();

    // Pass 1: allocate all required page tables and demote any overlapping large/big
    // pages before installing any new translations.
    let mut dirty_demote = false;
    let mut pass2_writes = 0usize;
    let mut off = 0u64;
    let mut p1_pde0_key: u64 = u64::MAX;
    let mut p1_pde0_val: u64 = 0;
    while off < total_bytes {
        let cur_va = va_base + off;
        let cur_phys = vram_phys + off;
        let rem = total_bytes - off;
        let pde0_key = cur_va >> 29;
        let pde0 = if p1_pde0_key == pde0_key {
            p1_pde0_val
        } else {
            match walk_or_alloc_pde0(host, pde3, cur_va) {
                Ok(p) => {
                    p1_pde0_key = pde0_key;
                    p1_pde0_val = p;
                    p
                }
                Err(st) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
            }
        };
        let i0 = (cur_va >> 21) & 0xff;
        let slot_addr = pde0 + i0 * 16;
        let (big_entry, small_entry) =
            match (try_read64(host, slot_addr), try_read64(host, slot_addr + 8)) {
                (Ok(b), Ok(s)) => (b, s),
                (Err(st), _) | (_, Err(st)) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
            };

        if rem >= PAGE_2M
            && (cur_va & (PAGE_2M - 1)) == 0
            && (cur_phys & (PAGE_2M - 1)) == 0
            && (big_entry & 0x6) != 2
            && (small_entry & 0x6) == 0
        {
            pass2_writes += 1;
            off += PAGE_2M;
            continue;
        }

        if rem >= PAGE_64K && (cur_va & (PAGE_64K - 1)) == 0 && (cur_phys & (PAGE_64K - 1)) == 0 {
            if (big_entry & 0x1) != 0 {
                if let Err(st) = demote_2m_to_64k(host, pde3, slot_addr, big_entry) {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
                dirty_demote = true;
            } else if (big_entry & 0x6) != 2 {
                let Some(pb) = host.alloc_vram(PAGE_4K, PAGE_4K) else {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return status::NO_MEMORY;
                };
                if let Err(st) = host.try_zero(pb, PAGE_4K) {
                    host.free_vram(pb, PAGE_4K);
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
                host.pt_mark_zero_table(pb, 32);
                if let Err(st) = publish_table_or_recover(
                    host,
                    pde3,
                    slot_addr,
                    big_entry,
                    ((pb >> 12) << 8) | 2,
                    pb,
                    PAGE_4K,
                ) {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
            }
            let big_idx = (cur_va >> 16) & 0x1f;
            let count = (32 - big_idx).min(rem / PAGE_64K);
            // Reserve worst-case PTE journal slots (pt_big + cleared pte4k) in case a later
            // 4 KiB tail in this same 2 MiB slot allocates `pte4k` before Pass 2 runs.
            pass2_writes += (count * 17) as usize;
            off += count * PAGE_64K;
            continue;
        }

        let has_pt_big = (big_entry & 0x6) == 2;
        if has_pt_big {
            let pt_big = entry_phys(big_entry);
            let big_idx = (cur_va >> 16) & 0x1f;
            if let Err(st) = demote_64k_entry_to_4k(host, pde3, slot_addr, pt_big, big_idx) {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                return st;
            }
            dirty_demote = true;
        } else {
            let had_2m = (big_entry & 0x1) != 0;
            if let Err(st) = ensure_slot_pte4k(host, pde3, slot_addr) {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                return st;
            }
            if had_2m {
                dirty_demote = true;
            }
        }
        let pte_start = (cur_va >> 12) & 0x1ff;
        let rem_pages = rem / PAGE_4K;
        let mut chunk = (512 - pte_start).min(rem_pages);
        if has_pt_big
            || (((cur_va ^ cur_phys) & (PAGE_64K - 1)) == 0 && (pte_start & 15) != 0)
            || (((cur_va ^ cur_phys) & (PAGE_2M - 1)) == 0 && rem >= PAGE_2M)
        {
            chunk = chunk.min(16 - (pte_start & 15));
        }
        pass2_writes += chunk as usize;
        off += chunk * PAGE_4K;
    }

    if !host.journal_reserve_ptes(pass2_writes) {
        if dirty_demote {
            let _ = host.flush_and_invalidate(pde3);
        }
        return status::NO_MEMORY;
    }

    // Pass 2: all required page tables are allocated; write leaf PTEs atomically.
    let mut off = 0u64;
    let mut p2_pde0_key: u64 = u64::MAX;
    let mut p2_pde0_val: u64 = 0;
    while off < total_bytes {
        let cur_va = va_base + off;
        let cur_phys = vram_phys + off;
        let rem = total_bytes - off;
        let pde0_key = cur_va >> 29;
        let pde0 = if p2_pde0_key == pde0_key {
            p2_pde0_val
        } else {
            match walk_pde0_existing(host, pde3, cur_va) {
                Ok(Some(p)) => {
                    p2_pde0_key = pde0_key;
                    p2_pde0_val = p;
                    p
                }
                Ok(None) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return status::INVALID_STATE;
                }
                Err(st) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
            }
        };
        let i0 = (cur_va >> 21) & 0xff;
        let slot_addr = pde0 + i0 * 16;
        let (big_entry, small_entry) =
            match (try_read64(host, slot_addr), try_read64(host, slot_addr + 8)) {
                (Ok(b), Ok(s)) => (b, s),
                (Err(st), _) | (_, Err(st)) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
            };

        if rem >= PAGE_2M
            && (cur_va & (PAGE_2M - 1)) == 0
            && (cur_phys & (PAGE_2M - 1)) == 0
            && (big_entry & 0x6) != 2
            && (small_entry & 0x6) == 0
        {
            let pte_2m = encode_v2_pte(cur_phys, APERTURE_VIDMEM, pte_kind, read_only, volatile);
            if let Err(st) = write64_journaled(host, slot_addr, pte_2m) {
                let _ = rollback_journaled_ptes(host, pde3);
                return st;
            }
            off += PAGE_2M;
            continue;
        }

        if rem >= PAGE_64K && (cur_va & (PAGE_64K - 1)) == 0 && (cur_phys & (PAGE_64K - 1)) == 0 {
            if (big_entry & 0x6) != 2 {
                let _ = rollback_journaled_ptes(host, pde3);
                return status::INVALID_STATE;
            }
            let pt_big = entry_phys(big_entry);
            let big_idx = (cur_va >> 16) & 0x1f;
            let count = (32 - big_idx).min(rem / PAGE_64K);
            if (small_entry & 0x6) == 2 {
                let pte4k = entry_phys(small_entry);
                let s_start = big_idx * 16;
                let s_end = (big_idx + count) * 16;
                for s in s_start..s_end {
                    if let Err(st) = write64_journaled(host, pte4k + s * 8, 0) {
                        let _ = rollback_journaled_ptes(host, pde3);
                        return st;
                    }
                }
            }
            for i in 0..count {
                let phys = cur_phys + i * PAGE_64K;
                let pte_64k = encode_v2_pte(phys, APERTURE_VIDMEM, pte_kind, read_only, volatile);
                if let Err(st) = write64_journaled(host, pt_big + (big_idx + i) * 8, pte_64k) {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
            }
            off += count * PAGE_64K;
            continue;
        }

        let has_pt_big = (big_entry & 0x6) == 2;
        if (small_entry & 0x6) != 2 {
            let _ = rollback_journaled_ptes(host, pde3);
            return status::INVALID_STATE;
        }
        let pte4k = entry_phys(small_entry);
        let pte_start = (cur_va >> 12) & 0x1ff;
        let rem_pages = rem / PAGE_4K;
        let mut chunk = (512 - pte_start).min(rem_pages);
        if has_pt_big
            || (((cur_va ^ cur_phys) & (PAGE_64K - 1)) == 0 && (pte_start & 15) != 0)
            || (((cur_va ^ cur_phys) & (PAGE_2M - 1)) == 0 && rem >= PAGE_2M)
        {
            chunk = chunk.min(16 - (pte_start & 15));
        }
        for i in 0..chunk {
            let phys = cur_phys + i * PAGE_4K;
            let pte = encode_v2_pte(phys, APERTURE_VIDMEM, pte_kind, read_only, volatile);
            if let Err(st) = write64_journaled(host, pte4k + (pte_start + i) * 8, pte) {
                let _ = rollback_journaled_ptes(host, pde3);
                return st;
            }
        }
        off += chunk * PAGE_4K;
    }
    let st = host.flush_and_invalidate(pde3);
    if st != NvStatus::OK {
        let _ = rollback_journaled_ptes(host, pde3);
        return st;
    }
    host.drain_deferred_table_frees(pde3);
    host.journal_clear();
    NvStatus::OK
}

#[inline]
fn sysmem_dma_at(host: &impl V2TableHost, idx: u64) -> Option<u64> {
    host.journal_get_dma(idx as usize)
}

#[inline(never)]
fn sysmem_contiguous_run(
    host: &impl V2TableHost,
    idx: u64,
    pages: u64,
    align_mask: u64,
) -> Option<u64> {
    let base = sysmem_dma_at(host, idx)?;
    if (base & align_mask) != 0 {
        return None;
    }
    let mut k = 1u64;
    while k < pages {
        if sysmem_dma_at(host, idx + k) != Some(base.wrapping_add(k * PAGE_4K)) {
            return None;
        }
        k += 1;
    }
    Some(base)
}

#[inline(never)]
fn sysmem_count_64k_blocks(host: &impl V2TableHost, idx: u64, max_blocks: u64) -> u64 {
    let mut count = 0u64;
    while count < max_blocks {
        if sysmem_contiguous_run(host, idx + count * 16, 16, PAGE_64K - 1).is_none() {
            break;
        }
        count += 1;
    }
    count
}

/// Maps `page_count` 4 KiB coherent system-memory pages starting at `start_page` onto
/// `[va_base, va_base + page_count * 4096)`, using 2 MiB and 64 KiB `APERTURE_SYSMEM_COHERENT`
/// PTEs whenever consecutive DMA addresses (e.g. IOMMU-coalesced buffers) are aligned and
/// physically contiguous.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn map_sysmem_range(
    host: &mut impl V2TableHost,
    pde3: u64,
    va_base: u64,
    start_page: u64,
    page_count: u64,
    pte_kind: u8,
    read_only: bool,
    volatile: bool,
) -> NvStatus {
    if pde3 == 0 || host.has_corrupt_unresolved_detach(pde3) {
        return status::INVALID_STATE;
    }
    if page_count == 0 {
        return NvStatus::OK;
    }
    if (va_base & (PAGE_4K - 1)) != 0 {
        return status::INVALID_ARGUMENT;
    }
    let Some(total_bytes) = page_count.checked_mul(PAGE_4K) else {
        return status::INVALID_ARGUMENT;
    };
    let Some(va_end) = va_base.checked_add(total_bytes) else {
        return status::INVALID_ARGUMENT;
    };
    if va_end > VA_LIMIT
        || start_page.checked_add(page_count).is_none()
        || overlaps_splitvas_reserved(va_base, total_bytes)
    {
        return status::INVALID_ARGUMENT;
    }
    host.set_map_unconfirmed(false);
    host.journal_clear();
    match host.sysmem_dma_batch(start_page, page_count) {
        Ok(true) => {}
        Ok(false) => {
            for k in 0..page_count {
                let Some(phys) = host.sysmem_dma(start_page + k) else {
                    host.journal_clear();
                    return status::INVALID_ADDRESS;
                };
                if (phys & (PAGE_4K - 1)) != 0 || phys >= SYSMEM_PHYS_LIMIT {
                    host.journal_clear();
                    return status::INVALID_ARGUMENT;
                }
                if !host.journal_push_dma(phys) {
                    host.journal_clear();
                    return status::NO_MEMORY;
                }
            }
        }
        Err(st) => {
            host.journal_clear();
            return st;
        }
    }
    // Verify the host preserved the complete DMA snapshot and every page fits the
    // 58-bit sysmem PTE address field before Pass 1 prepares any page tables.
    for k in 0..page_count {
        let Some(phys) = host.journal_get_dma(k as usize) else {
            host.journal_clear();
            return status::NO_MEMORY;
        };
        if (phys & (PAGE_4K - 1)) != 0 || phys >= SYSMEM_PHYS_LIMIT {
            host.journal_clear();
            return status::INVALID_ARGUMENT;
        }
    }

    // Pass 1: prepare all PDE0 / PT_BIG / PTE4K tables and demote overlapping entries
    // before writing any sysmem leaf PTE.
    let mut dirty_demote = false;
    let mut pass2_writes = 0usize;
    let mut idx = 0u64;
    let mut s1_pde0_key: u64 = u64::MAX;
    let mut s1_pde0_val: u64 = 0;
    while idx < page_count {
        let va = va_base + idx * PAGE_4K;
        let rem_pages = page_count - idx;
        let pde0_key = va >> 29;
        let pde0 = if s1_pde0_key == pde0_key {
            s1_pde0_val
        } else {
            match walk_or_alloc_pde0(host, pde3, va) {
                Ok(p) => {
                    s1_pde0_key = pde0_key;
                    s1_pde0_val = p;
                    p
                }
                Err(st) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    host.journal_clear();
                    return st;
                }
            }
        };
        let i0 = (va >> 21) & 0xff;
        let slot_addr = pde0 + i0 * 16;
        let (big_entry, small_entry) =
            match (try_read64(host, slot_addr), try_read64(host, slot_addr + 8)) {
                (Ok(b), Ok(s)) => (b, s),
                (Err(st), _) | (_, Err(st)) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    host.journal_clear();
                    return st;
                }
            };

        if rem_pages >= 512
            && (va & (PAGE_2M - 1)) == 0
            && (big_entry & 0x6) != 2
            && (small_entry & 0x6) == 0
            && sysmem_contiguous_run(host, idx, 512, PAGE_2M - 1).is_some()
        {
            pass2_writes += 1;
            idx += 512;
            continue;
        }

        if rem_pages >= 16 && (va & (PAGE_64K - 1)) == 0 {
            let big_idx = (va >> 16) & 0x1f;
            let max_blocks = (32 - big_idx).min(rem_pages / 16);
            let count = sysmem_count_64k_blocks(host, idx, max_blocks);
            if count > 0 {
                if (big_entry & 0x1) != 0 {
                    if let Err(st) = demote_2m_to_64k(host, pde3, slot_addr, big_entry) {
                        if dirty_demote {
                            let _ = host.flush_and_invalidate(pde3);
                        }
                        host.journal_clear();
                        return st;
                    }
                    dirty_demote = true;
                } else if (big_entry & 0x6) != 2 {
                    let Some(pb) = host.alloc_vram(PAGE_4K, PAGE_4K) else {
                        if dirty_demote {
                            let _ = host.flush_and_invalidate(pde3);
                        }
                        host.journal_clear();
                        return status::NO_MEMORY;
                    };
                    if let Err(st) = host.try_zero(pb, PAGE_4K) {
                        host.free_vram(pb, PAGE_4K);
                        if dirty_demote {
                            let _ = host.flush_and_invalidate(pde3);
                        }
                        host.journal_clear();
                        return st;
                    }
                    host.pt_mark_zero_table(pb, 32);
                    if let Err(st) = publish_table_or_recover(
                        host,
                        pde3,
                        slot_addr,
                        big_entry,
                        ((pb >> 12) << 8) | 2,
                        pb,
                        PAGE_4K,
                    ) {
                        if dirty_demote {
                            let _ = host.flush_and_invalidate(pde3);
                        }
                        host.journal_clear();
                        return st;
                    }
                }
                // Reserve worst-case PTE journal slots (pt_big + cleared pte4k) in case a later
                // 4 KiB tail in this same 2 MiB slot allocates `pte4k` before Pass 2 runs.
                pass2_writes += (count * 17) as usize;
                idx += count * 16;
                continue;
            }
        }

        let has_pt_big = (big_entry & 0x6) == 2;
        if has_pt_big {
            let pt_big = entry_phys(big_entry);
            let big_idx = (va >> 16) & 0x1f;
            if let Err(st) = demote_64k_entry_to_4k(host, pde3, slot_addr, pt_big, big_idx) {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                host.journal_clear();
                return st;
            }
            dirty_demote = true;
        } else {
            let had_2m = (big_entry & 0x1) != 0;
            if let Err(st) = ensure_slot_pte4k(host, pde3, slot_addr) {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                host.journal_clear();
                return st;
            }
            if had_2m {
                dirty_demote = true;
            }
        }
        let pte_start = (va >> 12) & 0x1ff;
        let mut chunk = (512 - pte_start).min(rem_pages);
        if has_pt_big || (pte_start & 15) != 0 || rem_pages >= 16 {
            chunk = chunk.min(16 - (pte_start & 15));
        }
        pass2_writes += chunk as usize;
        idx += chunk;
    }

    if !host.journal_reserve_ptes(pass2_writes) {
        if dirty_demote {
            let _ = host.flush_and_invalidate(pde3);
        }
        host.journal_clear();
        return status::NO_MEMORY;
    }

    // Pass 2: write leaf PTEs.
    let mut idx = 0u64;
    let mut s2_pde0_key: u64 = u64::MAX;
    let mut s2_pde0_val: u64 = 0;
    while idx < page_count {
        let va = va_base + idx * PAGE_4K;
        let rem_pages = page_count - idx;
        let pde0_key = va >> 29;
        let pde0 = if s2_pde0_key == pde0_key {
            s2_pde0_val
        } else {
            match walk_pde0_existing(host, pde3, va) {
                Ok(Some(p)) => {
                    s2_pde0_key = pde0_key;
                    s2_pde0_val = p;
                    p
                }
                Ok(None) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return status::INVALID_STATE;
                }
                Err(st) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
            }
        };
        let i0 = (va >> 21) & 0xff;
        let slot_addr = pde0 + i0 * 16;
        let (big_entry, small_entry) =
            match (try_read64(host, slot_addr), try_read64(host, slot_addr + 8)) {
                (Ok(b), Ok(s)) => (b, s),
                (Err(st), _) | (_, Err(st)) => {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
            };

        if rem_pages >= 512
            && (va & (PAGE_2M - 1)) == 0
            && (big_entry & 0x6) != 2
            && (small_entry & 0x6) == 0
        {
            if let Some(base_phys) = sysmem_contiguous_run(host, idx, 512, PAGE_2M - 1) {
                let pte_2m = encode_v2_pte(
                    base_phys,
                    APERTURE_SYSMEM_COHERENT,
                    pte_kind,
                    read_only,
                    volatile,
                );
                if let Err(st) = write64_journaled(host, slot_addr, pte_2m) {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return st;
                }
                idx += 512;
                continue;
            }
        }

        if rem_pages >= 16 && (va & (PAGE_64K - 1)) == 0 {
            let big_idx = (va >> 16) & 0x1f;
            let max_blocks = (32 - big_idx).min(rem_pages / 16);
            let count = sysmem_count_64k_blocks(host, idx, max_blocks);
            if count > 0 {
                if (big_entry & 0x6) != 2 {
                    let _ = rollback_journaled_ptes(host, pde3);
                    return status::INVALID_STATE;
                }
                let pt_big = entry_phys(big_entry);
                if (small_entry & 0x6) == 2 {
                    let pte4k = entry_phys(small_entry);
                    let s_start = big_idx * 16;
                    let s_end = (big_idx + count) * 16;
                    for s in s_start..s_end {
                        if let Err(st) = write64_journaled(host, pte4k + s * 8, 0) {
                            let _ = rollback_journaled_ptes(host, pde3);
                            return st;
                        }
                    }
                }
                for i in 0..count {
                    let Some(phys) = sysmem_dma_at(host, idx + i * 16) else {
                        let _ = rollback_journaled_ptes(host, pde3);
                        return status::INVALID_ADDRESS;
                    };
                    let pte_64k = encode_v2_pte(
                        phys,
                        APERTURE_SYSMEM_COHERENT,
                        pte_kind,
                        read_only,
                        volatile,
                    );
                    if let Err(st) = write64_journaled(host, pt_big + (big_idx + i) * 8, pte_64k) {
                        let _ = rollback_journaled_ptes(host, pde3);
                        return st;
                    }
                }
                idx += count * 16;
                continue;
            }
        }

        let has_pt_big = (big_entry & 0x6) == 2;
        if (small_entry & 0x6) != 2 {
            let _ = rollback_journaled_ptes(host, pde3);
            return status::INVALID_STATE;
        }
        let pte4k = entry_phys(small_entry);
        let pte_start = (va >> 12) & 0x1ff;
        let mut chunk = (512 - pte_start).min(rem_pages);
        if has_pt_big || (pte_start & 15) != 0 || rem_pages >= 16 {
            chunk = chunk.min(16 - (pte_start & 15));
        }
        for i in 0..chunk {
            let Some(phys) = sysmem_dma_at(host, idx + i) else {
                let _ = rollback_journaled_ptes(host, pde3);
                return status::INVALID_ADDRESS;
            };
            let pte = encode_v2_pte(
                phys,
                APERTURE_SYSMEM_COHERENT,
                pte_kind,
                read_only,
                volatile,
            );
            if let Err(st) = write64_journaled(host, pte4k + (pte_start + i) * 8, pte) {
                let _ = rollback_journaled_ptes(host, pde3);
                return st;
            }
        }
        idx += chunk;
    }
    let st = host.flush_and_invalidate(pde3);
    if st != NvStatus::OK {
        let _ = rollback_journaled_ptes(host, pde3);
        return st;
    }
    host.drain_deferred_table_frees(pde3);
    host.journal_clear();
    NvStatus::OK
}

/// Unmaps `[va_base, va_base + ceil_4k(size))` across 2 MiB, 64 KiB, and 4 KiB PTEs,
/// splitting 2 MiB or 64 KiB entries when only part of a large/big page is unmapped,
/// and reclaims empty leaf page tables after TLB invalidation.
#[inline(never)]
pub fn unmap_range(host: &mut impl V2TableHost, pde3: u64, va_base: u64, size: u64) -> NvStatus {
    if pde3 == 0 || host.has_corrupt_unresolved_detach(pde3) {
        return status::INVALID_STATE;
    }
    let total_bytes = match validate_va_span(va_base, size) {
        Ok(0) => return NvStatus::OK,
        Ok(b) => b,
        Err(st) => return st,
    };

    // Pass 1: demote any partially unmapped 2M / 64K entries before clearing any PTEs.
    // Full 2M / 64K unmaps require no demotion allocation.
    let mut dirty_demote = false;
    let mut off = 0u64;
    let mut p1_pde0_key: u64 = u64::MAX;
    let mut p1_pde0_val: Option<u64> = None;
    while off < total_bytes {
        let cur_va = va_base + off;
        let rem = total_bytes - off;
        let pde0_key = cur_va >> 29;
        // Skip the SplitVAS server-reserved PDE0 slot (`0x1_0000_0000..0x1_2000_0000`),
        // whose leaf entries and descendant tables are owned by GSP-RM.
        if pde0_key == 8 {
            let skip = ((1u64 << 29) - (cur_va & ((1u64 << 29) - 1))).min(rem);
            off += skip;
            continue;
        }
        let i0 = (cur_va >> 21) & 0xff;
        let pde0 = if p1_pde0_key == pde0_key {
            match p1_pde0_val {
                Some(p) => p,
                None => {
                    let skip = (PAGE_2M - (cur_va & (PAGE_2M - 1))).min(rem);
                    off += skip;
                    continue;
                }
            }
        } else {
            match walk_pde0_existing(host, pde3, cur_va) {
                Ok(opt) => {
                    p1_pde0_key = pde0_key;
                    p1_pde0_val = opt;
                    match opt {
                        Some(p) => p,
                        None => {
                            let skip = (PAGE_2M - (cur_va & (PAGE_2M - 1))).min(rem);
                            off += skip;
                            continue;
                        }
                    }
                }
                Err(st) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
            }
        };
        let slot_addr = pde0 + i0 * 16;
        let big_entry = match try_read64(host, slot_addr) {
            Ok(b) => b,
            Err(st) => {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                return st;
            }
        };
        if (big_entry & 0x1) != 0 {
            if (cur_va & (PAGE_2M - 1)) == 0 && rem >= PAGE_2M {
                off += PAGE_2M;
                continue;
            }
            if let Err(st) = demote_2m_to_4k(host, pde3, slot_addr, big_entry) {
                if dirty_demote {
                    let _ = host.flush_and_invalidate(pde3);
                }
                return st;
            }
            dirty_demote = true;
            // After demotion big_entry is 0 and small_entry holds the new PTE4K table;
            // advance past the 4 KiB chunk without re-reading big_entry.
            let pte_start = (cur_va >> 12) & 0x1ff;
            let chunk = (512 - pte_start).min(rem / PAGE_4K);
            off += chunk * PAGE_4K;
            continue;
        }
        let has_pt_big = (big_entry & 0x6) == 2;
        if has_pt_big {
            let pt_big = entry_phys(big_entry);
            let big_idx = (cur_va >> 16) & 0x1f;
            if (cur_va & (PAGE_64K - 1)) == 0 && rem >= PAGE_64K {
                let count = (32 - big_idx).min(rem / PAGE_64K);
                off += count * PAGE_64K;
                continue;
            }
            let pte64 = match try_read64(host, pt_big + big_idx * 8) {
                Ok(v) => v,
                Err(st) => {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
            };
            if (pte64 & 0x1) != 0 {
                if let Err(st) = demote_64k_entry_to_4k(host, pde3, slot_addr, pt_big, big_idx) {
                    if dirty_demote {
                        let _ = host.flush_and_invalidate(pde3);
                    }
                    return st;
                }
                dirty_demote = true;
            }
        }
        let pte_start = (cur_va >> 12) & 0x1ff;
        let mut chunk = (512 - pte_start).min(rem / PAGE_4K);
        if has_pt_big {
            chunk = chunk.min(16 - (pte_start & 15));
        }
        off += chunk * PAGE_4K;
    }

    // Pass 2: clear leaf PTEs and queue empty leaf/non-reserved PDE0 tables for free after TLB flush.
    let mut batch = FreeBatch::new();
    fn defer_batch<H: V2TableHost>(
        batch: &mut FreeBatch,
        host: &mut H,
        pde3: u64,
        st: NvStatus,
    ) -> NvStatus {
        batch.failed = Some(st);
        let _ = batch.flush_and_free(host, pde3);
        st
    }
    let mut off = 0u64;
    let mut pending_pde0: Option<(u64, u64)> = None; // (cur_va_in_pde0, pde0_phys)
    fn try_reclaim_pde0<H: V2TableHost>(
        pending: &mut Option<(u64, u64)>,
        batch: &mut FreeBatch,
        host: &mut H,
        pde3: u64,
    ) -> Result<(), NvStatus> {
        let Some((p_va, p_phys)) = pending.take() else {
            return Ok(());
        };
        if (p_va >> 29) == 8 {
            return Ok(());
        }
        // Keep the PDE0 container allocated while any unresolved child recovery
        // record still references an address inside `[p_phys, p_phys + 0x2000)`.
        if host.has_unresolved_detach_in_range(pde3, p_phys, 0x2000) {
            return Ok(());
        }
        let pde0_zeroed = is_zero_region(host, p_phys, 512)?;
        if pde0_zeroed {
            let i3 = (p_va >> 47) & 0x3;
            let i2 = (p_va >> 38) & 0x1ff;
            let i1 = (p_va >> 29) & 0x1ff;
            let pde2 = entry_phys(try_read64(host, pde3 + i3 * 8)?);
            let pde1 = entry_phys(try_read64(host, pde2 + i2 * 8)?);
            let parent_addr = pde1 + i1 * 8;
            let old_e1 = try_read64(host, parent_addr)?;
            let _ = batch.detach_empty_table(host, pde3, parent_addr, old_e1, p_phys, 0x2000)?;
        }
        Ok(())
    }
    let mut cached_pde0_key: u64 = u64::MAX;
    let mut cached_pde0_val: Option<u64> = None;
    while off < total_bytes {
        let cur_va = va_base + off;
        let rem = total_bytes - off;
        let pde0_key = cur_va >> 29;
        if let Some((p_va, _)) = pending_pde0 {
            if (p_va >> 29) != pde0_key {
                if let Err(st) = try_reclaim_pde0(&mut pending_pde0, &mut batch, host, pde3) {
                    return defer_batch(&mut batch, host, pde3, st);
                }
            }
        }
        if pde0_key == 8 {
            let skip = ((1u64 << 29) - (cur_va & ((1u64 << 29) - 1))).min(rem);
            off += skip;
            continue;
        }
        let i0 = (cur_va >> 21) & 0xff;
        let pde0 = if cached_pde0_key == pde0_key {
            match cached_pde0_val {
                Some(p) => p,
                None => {
                    let skip = (PAGE_2M - (cur_va & (PAGE_2M - 1))).min(rem);
                    off += skip;
                    continue;
                }
            }
        } else {
            match walk_pde0_existing(host, pde3, cur_va) {
                Ok(opt) => {
                    cached_pde0_key = pde0_key;
                    cached_pde0_val = opt;
                    match opt {
                        Some(p) => p,
                        None => {
                            let skip = (PAGE_2M - (cur_va & (PAGE_2M - 1))).min(rem);
                            off += skip;
                            continue;
                        }
                    }
                }
                Err(st) => return defer_batch(&mut batch, host, pde3, st),
            }
        };
        let slot_addr = pde0 + i0 * 16;
        let big_entry = match try_read64(host, slot_addr) {
            Ok(b) => b,
            Err(st) => return defer_batch(&mut batch, host, pde3, st),
        };
        let slot_emptied;
        if (big_entry & 0x1) != 0 && (cur_va & (PAGE_2M - 1)) == 0 && rem >= PAGE_2M {
            if let Err(st) = try_write64(host, slot_addr, 0) {
                return defer_batch(&mut batch, host, pde3, st);
            }
            // If an earlier failed 2 MiB demotion restored `big_entry` while leaving
            // the replacement 4 KiB table linked in `slot_addr + 8`, clear and detach
            // the small table too so the full-slot unmap leaves no active translation.
            let small_entry = match try_read64(host, slot_addr + 8) {
                Ok(s) => s,
                Err(st) => return defer_batch(&mut batch, host, pde3, st),
            };
            if (small_entry & 0x6) == 2 {
                let pte4k = entry_phys(small_entry);
                if let Err(st) = host.try_zero(pte4k, PAGE_4K) {
                    return defer_batch(&mut batch, host, pde3, st);
                }
                match batch.detach_empty_table(
                    host,
                    pde3,
                    slot_addr + 8,
                    small_entry,
                    pte4k,
                    PAGE_4K,
                ) {
                    Ok(detached) => slot_emptied = detached,
                    Err(st) => return defer_batch(&mut batch, host, pde3, st),
                }
            } else {
                slot_emptied = true;
            }
            off += PAGE_2M;
        } else {
            let has_pt_big = (big_entry & 0x6) == 2;
            if has_pt_big && (cur_va & (PAGE_64K - 1)) == 0 && rem >= PAGE_64K {
                let pt_big = entry_phys(big_entry);
                let big_idx = (cur_va >> 16) & 0x1f;
                let count = (32 - big_idx).min(rem / PAGE_64K);
                if let Err(st) = host.try_zero(pt_big + big_idx * 8, count * 8) {
                    return defer_batch(&mut batch, host, pde3, st);
                }
                let mut small_entry = match try_read64(host, slot_addr + 8) {
                    Ok(s) => s,
                    Err(st) => return defer_batch(&mut batch, host, pde3, st),
                };
                if (small_entry & 0x6) == 2 {
                    let pte4k = entry_phys(small_entry);
                    if let Err(st) = host.try_zero(pte4k + (big_idx * 16) * 8, count * 16 * 8) {
                        return defer_batch(&mut batch, host, pde3, st);
                    }
                    let zeroed = if big_idx == 0 && count == 32 {
                        true
                    } else {
                        match is_zero_region(host, pte4k, 512) {
                            Ok(z) => z,
                            Err(st) => return defer_batch(&mut batch, host, pde3, st),
                        }
                    };
                    if zeroed {
                        match batch.detach_empty_table(
                            host,
                            pde3,
                            slot_addr + 8,
                            small_entry,
                            pte4k,
                            PAGE_4K,
                        ) {
                            Ok(true) => small_entry = 0,
                            Ok(false) => {}
                            Err(st) => return defer_batch(&mut batch, host, pde3, st),
                        }
                    }
                }
                let big_zeroed = if big_idx == 0 && count == 32 {
                    true
                } else {
                    match is_zero_region(host, pt_big, 32) {
                        Ok(z) => z,
                        Err(st) => return defer_batch(&mut batch, host, pde3, st),
                    }
                };
                let mut big_cleared = false;
                if big_zeroed {
                    match batch
                        .detach_empty_table(host, pde3, slot_addr, big_entry, pt_big, PAGE_4K)
                    {
                        Ok(true) => big_cleared = true,
                        Ok(false) => {}
                        Err(st) => return defer_batch(&mut batch, host, pde3, st),
                    }
                }
                slot_emptied = big_cleared && small_entry == 0;
                off += count * PAGE_64K;
            } else {
                let pte_start = (cur_va >> 12) & 0x1ff;
                let mut chunk = (512 - pte_start).min(rem / PAGE_4K);
                if has_pt_big {
                    chunk = chunk.min(16 - (pte_start & 15));
                }
                let mut small_entry = match try_read64(host, slot_addr + 8) {
                    Ok(s) => s,
                    Err(st) => return defer_batch(&mut batch, host, pde3, st),
                };
                if (small_entry & 0x6) == 2 {
                    let pte4k = entry_phys(small_entry);
                    if let Err(st) = host.try_zero(pte4k + pte_start * 8, chunk * 8) {
                        return defer_batch(&mut batch, host, pde3, st);
                    }
                    let zeroed = if pte_start == 0 && chunk == 512 {
                        true
                    } else {
                        match is_zero_region(host, pte4k, 512) {
                            Ok(z) => z,
                            Err(st) => return defer_batch(&mut batch, host, pde3, st),
                        }
                    };
                    if zeroed {
                        match batch.detach_empty_table(
                            host,
                            pde3,
                            slot_addr + 8,
                            small_entry,
                            pte4k,
                            PAGE_4K,
                        ) {
                            Ok(true) => small_entry = 0,
                            Ok(false) => {}
                            Err(st) => return defer_batch(&mut batch, host, pde3, st),
                        }
                    }
                }
                let mut cur_big = big_entry;
                if has_pt_big {
                    let pt_big = entry_phys(big_entry);
                    let big_zeroed = match is_zero_region(host, pt_big, 32) {
                        Ok(z) => z,
                        Err(st) => return defer_batch(&mut batch, host, pde3, st),
                    };
                    if big_zeroed {
                        match batch
                            .detach_empty_table(host, pde3, slot_addr, big_entry, pt_big, PAGE_4K)
                        {
                            Ok(true) => cur_big = 0,
                            Ok(false) => {}
                            Err(st) => return defer_batch(&mut batch, host, pde3, st),
                        }
                    }
                }
                slot_emptied = cur_big == 0 && small_entry == 0;
                off += chunk * PAGE_4K;
            }
        }
        // Defer checking whether this PDE0 became completely empty until we leave its 512 MiB
        // span (or finish the loop), avoiding O(N) 512-entry PRAMIN scans per 2 MiB slot.
        if slot_emptied && (cur_va >> 29) != 8 {
            pending_pde0 = Some((cur_va, pde0));
        }
    }
    if let Err(st) = try_reclaim_pde0(&mut pending_pde0, &mut batch, host, pde3) {
        return defer_batch(&mut batch, host, pde3, st);
    }
    batch.flush_and_free(host, pde3)
}

/// Maximum number of child page-table levels below root `PDE3`:
/// `0 = PDE2`, `1 = PDE1`, `2 = PDE0`, `3 = PT_BIG / PTE4K`.
const MAX_RECLAIM_CHILD_LEVELS: u8 = 4;

fn has_unresolved_detach_exact(
    host: &impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    phys: u64,
) -> bool {
    let mut idx = 0usize;
    while let Some(rec) = host.peek_unresolved_detach(pde3, idx) {
        if rec.parent_addr == parent_addr && rec.phys == phys {
            return true;
        }
        idx += 1;
    }
    false
}

fn parent_has_other_records(
    host: &impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    keep_idx: usize,
) -> bool {
    let mut idx = 0usize;
    while let Some(rec) = host.peek_unresolved_detach(pde3, idx) {
        if idx != keep_idx && rec.parent_addr == parent_addr {
            return true;
        }
        idx += 1;
    }
    false
}

/// Temporarily borrows an exact ancestor recovery record `(pde3, parent_addr, child_phys)`
/// from host storage while quiesced `reclaim_v2_tables` descends into `child_phys`.
///
/// Releasing the slot during descent allows bounded-capacity hosts (even a 1-slot host)
/// to unlink descendants under `child_phys`. If the descent is interrupted (for example
/// by a read fault) or `child_phys` itself cannot be unlinked without being freed,
/// `restore_ancestor_record_if_needed` re-parks the borrowed record before returning so
/// another root cannot steal the slot out from under a subsequent retry.
fn take_verified_ancestor_record(
    host: &mut impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    child_phys: u64,
) -> Option<UnresolvedDetach> {
    let mut idx = 0usize;
    let mut matched: Option<UnresolvedDetach> = None;
    let mut corrupt = false;
    while let Some(rec) = host.peek_unresolved_detach(pde3, idx) {
        if rec.parent_addr == parent_addr && rec.phys == child_phys {
            corrupt |= rec.link_corrupt;
            if matched.is_none() {
                matched = Some(rec);
            }
        }
        idx += 1;
    }
    let mut rec = matched?;
    rec.link_corrupt = corrupt;
    host.retire_unresolved_detach(pde3, parent_addr, child_phys);
    Some(rec)
}

/// Restores a borrowed ancestor recovery record when `reclaim_v2_tables` exits without
/// freeing the ancestor table and no exact record (e.g. a freshly recorded `link_corrupt`
/// entry) already occupies the key.
fn restore_ancestor_record_if_needed(host: &mut impl V2TableHost, saved: Option<UnresolvedDetach>) {
    if let Some(rec) = saved {
        if !has_unresolved_detach_exact(host, rec.pde3, rec.parent_addr, rec.phys)
            && host.reserve_unresolved_detaches(1)
        {
            host.record_unresolved_detach(rec);
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ReclaimUnlinkResult {
    /// Parent slot confirmed zero and child freed.
    Clean,
    /// Child detached (low dword cleared) and freed, but parent slot high dword
    /// could not be confirmed zero; caller must keep ancestor alive and must NOT
    /// re-record the already-freed child.
    PartialDetached,
    /// Child was NOT freed (reservation failed, write left link intact, or link
    /// state became corrupt/unknown and was recorded).
    Retained,
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn reclaim_unlink_and_free(
    host: &mut impl V2TableHost,
    pde3: u64,
    parent_addr: u64,
    old_entry: u64,
    child_phys: u64,
    bytes: u64,
    first_err: &mut Option<NvStatus>,
) -> ReclaimUnlinkResult {
    // If `(parent_addr, child_phys)` already owns a host recovery slot, reuse that
    // slot directly instead of requiring additional capacity; otherwise require a
    // distinct host slot before mutating `parent_addr` so live buffered records can
    // never be evicted or overflow bounded host storage.
    let had_existing = has_unresolved_detach_exact(host, pde3, parent_addr, child_phys);
    if !had_existing && !host.reserve_unresolved_detaches(1) {
        first_err.get_or_insert(status::NO_MEMORY);
        return ReclaimUnlinkResult::Retained;
    }
    match unlink_or_restore_parent(host, parent_addr, 0, child_phys) {
        UnlinkOutcome::ConfirmedClean => {
            host.retire_unresolved_detach(pde3, parent_addr, child_phys);
            host.free_vram(child_phys, bytes);
            ReclaimUnlinkResult::Clean
        }
        UnlinkOutcome::DetachedPartial(st) => {
            // Root is quiesced and readback confirmed the parent no longer links
            // `child_phys` (low dword cleared). Free immediately so a retry does not
            // lose the child while keeping the ancestor alive until cleanly zeroed.
            host.retire_unresolved_detach(pde3, parent_addr, child_phys);
            host.free_vram(child_phys, bytes);
            first_err.get_or_insert(st);
            ReclaimUnlinkResult::PartialDetached
        }
        UnlinkOutcome::StillLinkedExact(st) => {
            // Link remains intact in the tree pointing to `child_phys`; preserve
            // ancestors (and any existing/borrowed recovery record) so retry reclaims it.
            first_err.get_or_insert(st);
            ReclaimUnlinkResult::Retained
        }
        UnlinkOutcome::StillLinkedMismatch(st) | UnlinkOutcome::Unknown(st) => {
            // Cannot confirm via readback that the tree still holds `child_phys`;
            // record the child so a subsequent retry can verify and free it safely.
            // Retire any existing exact-key record first so even a strict-capacity
            // append-only host reuses the existing slot without growing.
            if had_existing {
                host.retire_unresolved_detach(pde3, parent_addr, child_phys);
            }
            host.record_unresolved_detach(UnresolvedDetach {
                pde3,
                parent_addr,
                expected_entry: old_entry,
                phys: child_phys,
                bytes,
                link_corrupt: true,
            });
            first_err.get_or_insert(st);
            ReclaimUnlinkResult::Retained
        }
    }
}

/// Reconciles all unresolved-detach records referencing `first.parent_addr` together.
///
/// `depth` is the 0-based child table level below `PDE3` (`0 = PDE2`, `1 = PDE1`,
/// `2 = PDE0`, `3 = PT_BIG/PTE4K`).
///
/// When `container_detached` is `true`, `first.parent_addr` resides inside a container
/// that is already detached from the root tree (so the tree walk below cannot visit it);
/// any `matched_live` child is therefore unlinked and freed directly rather than kept in
/// host storage for the tree walk.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn reconcile_parent_group(
    host: &mut impl V2TableHost,
    pde3: u64,
    first: UnresolvedDetach,
    container_detached: bool,
    depth: u8,
    first_err: &mut Option<NvStatus>,
    pde3_complete: &mut bool,
) -> Result<(), NvStatus> {
    if depth >= MAX_RECLAIM_CHILD_LEVELS {
        host.record_unresolved_detach(first);
        return Err(status::INVALID_STATE);
    }
    let parent_addr = first.parent_addr;
    let cur = match try_read64(host, parent_addr) {
        Ok(v) => v,
        Err(st) => {
            host.record_unresolved_detach(first);
            return Err(st);
        }
    };
    if !parent_still_links(cur) {
        let mut seen: [u64; 8] = [0; 8];
        let mut seen_len = 0usize;
        let mut cur_rec = Some(first);
        while let Some(rec) = cur_rec {
            let dup = seen[..seen_len].contains(&rec.phys);
            if !dup {
                if let Err(st) = reclaim_detached_table(
                    host,
                    pde3,
                    rec.phys,
                    rec.bytes,
                    depth,
                    first_err,
                    pde3_complete,
                ) {
                    host.record_unresolved_detach(rec);
                    return Err(st);
                }
                if seen_len < seen.len() {
                    seen[seen_len] = rec.phys;
                    seen_len += 1;
                }
            }
            cur_rec = host.pop_unresolved_detach_for_parent(pde3, parent_addr);
        }
        if host.has_unresolved_detach_in_range(pde3, parent_addr, 8) {
            return Err(status::INVALID_STATE);
        }
        return Ok(());
    }

    let linked_phys = entry_phys(cur);
    let mut matched_live: Option<UnresolvedDetach> = None;
    let mut corrupt_holder: Option<UnresolvedDetach> = None;
    let mut seen: [u64; 8] = [0; 8];
    let mut seen_len = 0usize;
    let mut cur_rec = Some(first);
    while let Some(rec) = cur_rec {
        if rec.phys == linked_phys {
            match &mut matched_live {
                Some(m) => m.link_corrupt |= rec.link_corrupt,
                None => matched_live = Some(rec),
            }
        } else if corrupt_holder.as_ref().is_some_and(|c| c.phys == rec.phys) {
            if let Some(c) = &mut corrupt_holder {
                c.link_corrupt |= rec.link_corrupt;
            }
        } else if rec.link_corrupt && corrupt_holder.is_none() {
            corrupt_holder = Some(rec);
        } else if !seen[..seen_len].contains(&rec.phys) {
            if let Err(st) = reclaim_detached_table(
                host,
                pde3,
                rec.phys,
                rec.bytes,
                depth,
                first_err,
                pde3_complete,
            ) {
                host.record_unresolved_detach(rec);
                if let Some(m) = matched_live {
                    host.record_unresolved_detach(m);
                }
                if let Some(c) = corrupt_holder {
                    host.record_unresolved_detach(c);
                }
                return Err(st);
            }
            if seen_len < seen.len() {
                seen[seen_len] = rec.phys;
                seen_len += 1;
            }
        }
        cur_rec = host.pop_unresolved_detach_for_parent(pde3, parent_addr);
    }
    if host.has_unresolved_detach_in_range(pde3, parent_addr, 8) {
        if let Some(m) = matched_live {
            host.record_unresolved_detach(m);
        }
        if let Some(c) = corrupt_holder {
            host.record_unresolved_detach(c);
        }
        return Err(status::INVALID_STATE);
    }

    if let Some(m) = matched_live {
        if let Some(c) = corrupt_holder {
            if let Err(st) =
                reclaim_detached_table(host, pde3, c.phys, c.bytes, depth, first_err, pde3_complete)
            {
                host.record_unresolved_detach(c);
                host.record_unresolved_detach(m);
                return Err(st);
            }
        }
        if container_detached {
            // The containing table is already unlinked from the root tree, so the
            // tree walk will never reach `parent_addr`; unlink and reclaim `m` now.
            match unlink_or_restore_parent(host, parent_addr, 0, m.phys) {
                UnlinkOutcome::ConfirmedClean => {
                    if let Err(st) = reclaim_detached_table(
                        host,
                        pde3,
                        m.phys,
                        m.bytes,
                        depth,
                        first_err,
                        pde3_complete,
                    ) {
                        host.record_unresolved_detach(m);
                        return Err(st);
                    }
                }
                UnlinkOutcome::DetachedPartial(st) => {
                    if let Err(sub_st) = reclaim_detached_table(
                        host,
                        pde3,
                        m.phys,
                        m.bytes,
                        depth,
                        first_err,
                        pde3_complete,
                    ) {
                        host.record_unresolved_detach(m);
                        return Err(sub_st);
                    }
                    *pde3_complete = false;
                    first_err.get_or_insert(st);
                }
                UnlinkOutcome::StillLinkedExact(st) => {
                    host.record_unresolved_detach(m);
                    return Err(st);
                }
                UnlinkOutcome::StillLinkedMismatch(st) | UnlinkOutcome::Unknown(st) => {
                    let mut corrupt_m = m;
                    corrupt_m.link_corrupt = true;
                    host.record_unresolved_detach(corrupt_m);
                    return Err(st);
                }
            }
        } else {
            // Keep `m` in host-owned storage (reusing its own popped slot) until either
            // a detached ancestor container or the main tree walk retires it.
            host.record_unresolved_detach(m);
        }
    } else if let Some(holder) = corrupt_holder {
        match unlink_or_restore_parent(host, parent_addr, 0, holder.phys) {
            UnlinkOutcome::ConfirmedClean => {
                if let Err(st) = reclaim_detached_table(
                    host,
                    pde3,
                    holder.phys,
                    holder.bytes,
                    depth,
                    first_err,
                    pde3_complete,
                ) {
                    host.record_unresolved_detach(holder);
                    return Err(st);
                }
            }
            UnlinkOutcome::DetachedPartial(st) => {
                if let Err(sub_st) = reclaim_detached_table(
                    host,
                    pde3,
                    holder.phys,
                    holder.bytes,
                    depth,
                    first_err,
                    pde3_complete,
                ) {
                    host.record_unresolved_detach(holder);
                    return Err(sub_st);
                }
                *pde3_complete = false;
                first_err.get_or_insert(st);
            }
            UnlinkOutcome::StillLinkedExact(st)
            | UnlinkOutcome::StillLinkedMismatch(st)
            | UnlinkOutcome::Unknown(st) => {
                host.record_unresolved_detach(holder);
                return Err(st);
            }
        }
    }
    Ok(())
}

/// Frees a confirmed-detached table `(phys, bytes)` at child level `depth`
/// (`0 = PDE2`, `1 = PDE1`, `2 = PDE0`, `3 = PT_BIG/PTE4K`) during quiesced
/// `reclaim_v2_tables` ONLY after reconciling every child unresolved-detach record
/// referencing `[phys, phys + bytes)`.
///
/// Never routes pinned containers through `defer_table_free`, so neither a live
/// `drain_deferred_table_frees` nor a full deferred-free queue can prematurely free or
/// stall reclamation of a container with pending children.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn reclaim_detached_table(
    host: &mut impl V2TableHost,
    pde3: u64,
    phys: u64,
    bytes: u64,
    depth: u8,
    first_err: &mut Option<NvStatus>,
    pde3_complete: &mut bool,
) -> Result<(), NvStatus> {
    if depth >= MAX_RECLAIM_CHILD_LEVELS {
        return Err(status::INVALID_STATE);
    }
    // Reconcile any host-queued unresolved records referencing slots inside
    // `[phys, phys + bytes)` at level `depth + 1` before freeing the container.
    if host.has_unresolved_detach_in_range(pde3, phys, bytes) {
        let mut off = 0u64;
        while off < bytes {
            let slot_addr = phys + off;
            if let Some(child_first) = host.pop_unresolved_detach_for_parent(pde3, slot_addr) {
                reconcile_parent_group(
                    host,
                    pde3,
                    child_first,
                    true,
                    depth + 1,
                    first_err,
                    pde3_complete,
                )?;
            }
            off += 8;
        }
        if host.has_unresolved_detach_in_range(pde3, phys, bytes) {
            return Err(status::INVALID_STATE);
        }
    }
    host.free_vram(phys, bytes);
    Ok(())
}

/// Walks the 5-level MMU v2 table tree rooted at `pde3`, resolves any unresolved
/// detaches, drains any deferred detached-table frees for that quiesced root, and
/// frees all host-owned page tables (`PDE2`, `PDE1`, `PDE0`, `PT_BIG`, `PTE4K`)
/// plus `pde3` itself.
///
/// If a page-table read or unlink write fails at any level, parent links along
/// the failed subtree (and `pde3` itself) are preserved so a subsequent retry
/// can finish reclaiming remaining tables without double-freeing already-freed
/// branches, and the first error status is returned.
///
/// Skips descending into the SplitVAS server-reserved `PDE0` slot `(i3=0, i2=0, i1=8)`
/// (`0x1_0000_0000..0x1_1fff_ffff`), which contains GSP-owned reserved tables, while still
/// freeing the host-allocated `PDE0` container itself.
#[inline(never)]
#[must_use]
pub fn reclaim_v2_tables(host: &mut impl V2TableHost, pde3: u64) -> NvStatus {
    if pde3 == 0 {
        return NvStatus::OK;
    }
    let mut first_err: Option<NvStatus> = None;
    let mut pde3_complete = true;

    // Reconcile previously recorded unresolved detaches for this quiesced root BEFORE
    // walking the tree, keeping `matched_live` records in host-owned storage so:
    // - host recovery capacity stays reserved until each live record is retired,
    // - arbitrarily many live records can coexist without any fixed local buffer,
    // - detached containers recursively reconcile every child record inside their
    //   range (including live children kept in host storage) before freeing directly.
    let mut scan_idx = 0usize;
    while let Some(peeked) = host.peek_unresolved_detach(pde3, scan_idx) {
        let parent_addr = peeked.parent_addr;
        let cur = match try_read64(host, parent_addr) {
            Ok(v) => v,
            Err(st) => return first_err.unwrap_or(st),
        };
        if parent_still_links(cur)
            && entry_phys(cur) == peeked.phys
            && !parent_has_other_records(host, pde3, parent_addr, scan_idx)
        {
            scan_idx += 1;
            continue;
        }
        let Some(first) = host.pop_unresolved_detach_for_parent(pde3, parent_addr) else {
            return first_err.unwrap_or(status::INVALID_STATE);
        };
        if let Err(st) = reconcile_parent_group(
            host,
            pde3,
            first,
            false,
            0,
            &mut first_err,
            &mut pde3_complete,
        ) {
            return first_err.unwrap_or(st);
        }
        scan_idx = 0;
    }

    for i3 in 0..4u64 {
        let e3 = match try_read64(host, pde3 + i3 * 8) {
            Ok(v) => v,
            Err(st) => {
                pde3_complete = false;
                first_err.get_or_insert(st);
                continue;
            }
        };
        if (e3 & 0x6) != 2 {
            continue;
        }
        let pde2 = entry_phys(e3);
        let saved_pde2 = if parent_still_links(e3) {
            take_verified_ancestor_record(host, pde3, pde3 + i3 * 8, pde2)
        } else {
            None
        };
        let mut pde2_complete = true;
        for i2 in 0..512u64 {
            let e2 = match try_read64(host, pde2 + i2 * 8) {
                Ok(v) => v,
                Err(st) => {
                    pde2_complete = false;
                    first_err.get_or_insert(st);
                    continue;
                }
            };
            if (e2 & 0x6) != 2 {
                continue;
            }
            let pde1 = entry_phys(e2);
            let saved_pde1 = if parent_still_links(e2) {
                take_verified_ancestor_record(host, pde3, pde2 + i2 * 8, pde1)
            } else {
                None
            };
            let mut pde1_complete = true;
            for i1 in 0..512u64 {
                let e1 = match try_read64(host, pde1 + i1 * 8) {
                    Ok(v) => v,
                    Err(st) => {
                        pde1_complete = false;
                        first_err.get_or_insert(st);
                        continue;
                    }
                };
                if (e1 & 0x6) != 2 {
                    continue;
                }
                let pde0 = entry_phys(e1);
                let saved_pde0 = if parent_still_links(e1) {
                    take_verified_ancestor_record(host, pde3, pde1 + i1 * 8, pde0)
                } else {
                    None
                };
                let mut pde0_complete = true;
                if !(i3 == 0 && i2 == 0 && i1 == 8) {
                    for i0 in 0..256u64 {
                        match try_read64(host, pde0 + i0 * 16) {
                            Ok(big) => {
                                if (big & 0x6) == 2
                                    && reclaim_unlink_and_free(
                                        host,
                                        pde3,
                                        pde0 + i0 * 16,
                                        big,
                                        entry_phys(big),
                                        PAGE_4K,
                                        &mut first_err,
                                    ) != ReclaimUnlinkResult::Clean
                                {
                                    pde0_complete = false;
                                }
                            }
                            Err(st) => {
                                pde0_complete = false;
                                first_err.get_or_insert(st);
                            }
                        }
                        match try_read64(host, pde0 + i0 * 16 + 8) {
                            Ok(small) => {
                                if (small & 0x6) == 2
                                    && reclaim_unlink_and_free(
                                        host,
                                        pde3,
                                        pde0 + i0 * 16 + 8,
                                        small,
                                        entry_phys(small),
                                        PAGE_4K,
                                        &mut first_err,
                                    ) != ReclaimUnlinkResult::Clean
                                {
                                    pde0_complete = false;
                                }
                            }
                            Err(st) => {
                                pde0_complete = false;
                                first_err.get_or_insert(st);
                            }
                        }
                    }
                }
                if pde0_complete && !host.has_unresolved_detach_in_range(pde3, pde0, 0x2000) {
                    match reclaim_unlink_and_free(
                        host,
                        pde3,
                        pde1 + i1 * 8,
                        e1,
                        pde0,
                        0x2000,
                        &mut first_err,
                    ) {
                        ReclaimUnlinkResult::Clean => {}
                        ReclaimUnlinkResult::PartialDetached => {
                            pde1_complete = false;
                        }
                        ReclaimUnlinkResult::Retained => {
                            restore_ancestor_record_if_needed(host, saved_pde0);
                            pde1_complete = false;
                        }
                    }
                } else {
                    restore_ancestor_record_if_needed(host, saved_pde0);
                    pde1_complete = false;
                }
            }
            if pde1_complete && !host.has_unresolved_detach_in_range(pde3, pde1, PAGE_4K) {
                match reclaim_unlink_and_free(
                    host,
                    pde3,
                    pde2 + i2 * 8,
                    e2,
                    pde1,
                    PAGE_4K,
                    &mut first_err,
                ) {
                    ReclaimUnlinkResult::Clean => {}
                    ReclaimUnlinkResult::PartialDetached => {
                        pde2_complete = false;
                    }
                    ReclaimUnlinkResult::Retained => {
                        restore_ancestor_record_if_needed(host, saved_pde1);
                        pde2_complete = false;
                    }
                }
            } else {
                restore_ancestor_record_if_needed(host, saved_pde1);
                pde2_complete = false;
            }
        }
        if pde2_complete && !host.has_unresolved_detach_in_range(pde3, pde2, PAGE_4K) {
            match reclaim_unlink_and_free(
                host,
                pde3,
                pde3 + i3 * 8,
                e3,
                pde2,
                PAGE_4K,
                &mut first_err,
            ) {
                ReclaimUnlinkResult::Clean => {}
                ReclaimUnlinkResult::PartialDetached => {
                    pde3_complete = false;
                }
                ReclaimUnlinkResult::Retained => {
                    restore_ancestor_record_if_needed(host, saved_pde2);
                    pde3_complete = false;
                }
            }
        } else {
            restore_ancestor_record_if_needed(host, saved_pde2);
            pde3_complete = false;
        }
    }
    // Quiescence is established at teardown; drain any detached tables deferred for this root.
    host.drain_deferred_table_frees(pde3);
    if pde3_complete
        && !host.has_unresolved_detach_in_range(pde3, pde3, PAGE_4K)
        && !host.has_corrupt_unresolved_detach(pde3)
        && host.peek_unresolved_detach(pde3, 0).is_none()
    {
        host.free_vram(pde3, PAGE_4K);
        NvStatus::OK
    } else {
        first_err.unwrap_or(status::INVALID_STATE)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{collections::BTreeMap, vec::Vec};

    struct MockV2Host {
        vram: BTreeMap<u64, u32>,
        next_page: u64,
        sysmem_base: u64,
        flushes: Vec<u64>,
        alloc_limit: Option<usize>,
        alloc_count: usize,
        freed: Vec<(u64, u64)>,
        pending_frees: Vec<(u64, u64, u64)>,
        unresolved_detaches: Vec<UnresolvedDetach>,
        pending_free_cap: Option<usize>,
        pte_journal: Vec<(u64, u64)>,
        dma_journal: Vec<u64>,
        unconfirmed: bool,
        fail_sysmem_page: Option<u64>,
        flush_status: NvStatus,
        flush_statuses: Vec<NvStatus>,
    }

    impl MockV2Host {
        fn new() -> Self {
            Self {
                vram: BTreeMap::new(),
                next_page: 0x1_0000_0000,
                sysmem_base: 0x8_0000_0000,
                flushes: Vec::new(),
                alloc_limit: None,
                alloc_count: 0,
                freed: Vec::new(),
                pending_frees: Vec::new(),
                unresolved_detaches: Vec::new(),
                pending_free_cap: None,
                pte_journal: Vec::new(),
                dma_journal: Vec::new(),
                unconfirmed: false,
                fail_sysmem_page: None,
                flush_status: NvStatus::OK,
                flush_statuses: Vec::new(),
            }
        }

        fn alloc_pdb(&mut self) -> u64 {
            let pdb = self.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
            self.zero(pdb, PAGE_4K);
            pdb
        }

        fn read64_phys(&mut self, phys: u64) -> u64 {
            u64::from(self.read32(phys)) | (u64::from(self.read32(phys + 4)) << 32)
        }

        /// Simulates hardware MMU v2 VA translation, returning `(pte, page_size)`.
        fn translate(&mut self, pde3: u64, va: u64) -> Option<(u64, u64)> {
            let e3 = self.read64_phys(pde3 + ((va >> 47) & 0x3) * 8);
            if (e3 & 0x6) != 2 {
                return None;
            }
            let e2 = self.read64_phys(entry_phys(e3) + ((va >> 38) & 0x1ff) * 8);
            if (e2 & 0x6) != 2 {
                return None;
            }
            let e1 = self.read64_phys(entry_phys(e2) + ((va >> 29) & 0x1ff) * 8);
            if (e1 & 0x6) != 2 {
                return None;
            }
            let pde0 = entry_phys(e1);
            let slot_addr = pde0 + ((va >> 21) & 0xff) * 16;
            let big = self.read64_phys(slot_addr);
            if (big & 0x1) != 0 {
                return Some((big, PAGE_2M));
            }
            if (big & 0x6) == 2 {
                let pte64 = self.read64_phys(entry_phys(big) + ((va >> 16) & 0x1f) * 8);
                if (pte64 & 0x1) != 0 {
                    return Some((pte64, PAGE_64K));
                }
            }
            let small = self.read64_phys(slot_addr + 8);
            if (small & 0x6) == 2 {
                let pte4 = self.read64_phys(entry_phys(small) + ((va >> 12) & 0x1ff) * 8);
                if (pte4 & 0x1) != 0 {
                    return Some((pte4, PAGE_4K));
                }
            }
            None
        }
    }

    impl V2TableHost for MockV2Host {
        fn read32(&mut self, phys: u64) -> u32 {
            *self.vram.get(&phys).unwrap_or(&0)
        }
        fn write32(&mut self, phys: u64, val: u32) {
            self.vram.insert(phys, val);
        }
        fn zero(&mut self, phys: u64, bytes: u64) {
            let mut off = 0;
            while off < bytes {
                self.vram.insert(phys + off, 0);
                off += 4;
            }
        }
        fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
            if self.alloc_limit.is_some_and(|lim| self.alloc_count >= lim) {
                return None;
            }
            self.alloc_count += 1;
            let align = align.max(PAGE_4K);
            let cur = self.next_page.checked_sub(bytes)? & !(align - 1);
            self.next_page = cur;
            Some(cur)
        }
        fn free_vram(&mut self, phys: u64, bytes: u64) {
            self.freed.push((phys, bytes));
        }
        fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
            if self.fail_sysmem_page == Some(page_index) {
                return None;
            }
            Some(self.sysmem_base + page_index * PAGE_4K)
        }
        fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
            self.flushes.push(pde3);
            if !self.flush_statuses.is_empty() {
                self.flush_statuses.remove(0)
            } else {
                self.flush_status
            }
        }
        fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
            if let Some(cap) = self.pending_free_cap {
                return self
                    .pending_frees
                    .len()
                    .saturating_add(self.unresolved_detaches.len())
                    .saturating_add(additional)
                    <= cap;
            }
            true
        }
        fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
            self.pending_frees.push((pde3, phys, bytes));
        }
        fn drain_deferred_table_frees(&mut self, pde3: u64) {
            let mut keep = Vec::new();
            for (p, phys, bytes) in self.pending_frees.drain(..) {
                if p == pde3 || pde3 == 0 {
                    self.freed.push((phys, bytes));
                } else {
                    keep.push((p, phys, bytes));
                }
            }
            self.pending_frees = keep;
        }
        fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
            if let Some(cap) = self.pending_free_cap {
                return self
                    .pending_frees
                    .len()
                    .saturating_add(self.unresolved_detaches.len())
                    .saturating_add(additional)
                    <= cap;
            }
            true
        }
        fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
            if let Some(existing) = self.unresolved_detaches.iter_mut().find(|r| {
                r.pde3 == record.pde3
                    && r.parent_addr == record.parent_addr
                    && r.phys == record.phys
            }) {
                existing.link_corrupt |= record.link_corrupt;
                existing.expected_entry = record.expected_entry;
            } else {
                self.unresolved_detaches.push(record);
            }
        }
        fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
            self.unresolved_detaches
                .iter()
                .filter(|r| r.pde3 == pde3 || pde3 == 0)
                .nth(index)
                .copied()
        }
        fn pop_unresolved_detach_for_parent(
            &mut self,
            pde3: u64,
            parent_addr: u64,
        ) -> Option<UnresolvedDetach> {
            let pos = self
                .unresolved_detaches
                .iter()
                .position(|r| (r.pde3 == pde3 || pde3 == 0) && r.parent_addr == parent_addr)?;
            Some(self.unresolved_detaches.remove(pos))
        }
        fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
            self.unresolved_detaches.retain(|r| {
                !((r.pde3 == pde3 || pde3 == 0) && r.parent_addr == parent_addr && r.phys == phys)
            });
        }
        fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
            self.unresolved_detaches
                .iter()
                .any(|r| (r.pde3 == pde3 || pde3 == 0) && r.link_corrupt)
        }
        fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
            let end = base.saturating_add(bytes);
            self.unresolved_detaches.iter().any(|r| {
                (r.pde3 == pde3 || pde3 == 0) && r.parent_addr >= base && r.parent_addr < end
            })
        }
        fn journal_clear(&mut self) {
            self.pte_journal.clear();
            self.dma_journal.clear();
        }
        fn journal_reserve_ptes(&mut self, count: usize) -> bool {
            self.pte_journal.reserve(count);
            true
        }
        fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
            self.pte_journal.push((addr, old_val));
            true
        }
        fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
            self.pte_journal.pop()
        }
        fn journal_push_dma(&mut self, phys: u64) -> bool {
            self.dma_journal.push(phys);
            true
        }
        fn journal_get_dma(&self, index: usize) -> Option<u64> {
            self.dma_journal.get(index).copied()
        }
        fn set_map_unconfirmed(&mut self, unconfirmed: bool) {
            self.unconfirmed = unconfirmed;
        }
    }

    #[test]
    fn encode_v2_pte_matches_dev_mmu_bits() {
        let pte = encode_v2_pte(
            0x1234_5000,
            APERTURE_VIDMEM,
            KIND_GENERIC_MEMORY,
            true,
            false,
        );
        assert_eq!(pte & 0x1, 1); // VALID
        assert_eq!((pte >> 1) & 3, 0); // VIDMEM
        assert_eq!((pte >> 3) & 1, 0); // VOL=0
        assert_eq!((pte >> 6) & 1, 1); // READ_ONLY
        assert_eq!(((pte >> 8) & 0x0fff_ffff) << 12, 0x1234_5000);
        assert_eq!((pte >> 56) & 0xff, u64::from(KIND_GENERIC_MEMORY));

        let sys_pte = encode_v2_pte(
            0x2a_bcde_0000,
            APERTURE_SYSMEM_COHERENT,
            KIND_GENERIC_MEMORY,
            false,
            true,
        );
        assert_eq!(sys_pte & 0x1, 1);
        assert_eq!((sys_pte >> 1) & 3, 2); // SYSTEM_COHERENT
        assert_eq!((sys_pte >> 3) & 1, 1); // VOL=1
        assert_eq!((sys_pte >> 6) & 1, 0); // writable
        assert_eq!(((sys_pte >> 8) & 0x3fff_ffff_ffff) << 12, 0x2a_bcde_0000);
        assert_eq!((sys_pte >> 56) & 0xff, u64::from(KIND_GENERIC_MEMORY));
    }

    #[test]
    fn vram_map_uses_2m_64k_4k_and_demotes_across_boundaries() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // Mixed 4K lead + 2*64K pre-align + 2*2M huge + 64K tail + 4K tail, all contiguous.
        let va = 0x2_0000_0000 - PAGE_4K - 2 * PAGE_64K;
        let pa = 0x0400_0000 - PAGE_4K - 2 * PAGE_64K;
        let len = PAGE_4K + PAGE_64K * 2 + PAGE_2M * 2 + PAGE_64K + PAGE_4K;
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                va,
                pa,
                len,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );

        let (p_lead, sz_lead) = host.translate(pde3, va).unwrap();
        assert_eq!(sz_lead, PAGE_4K);
        assert_eq!(entry_phys(p_lead), pa);
        assert_eq!((p_lead >> 56) as u8, KIND_GENERIC_MEMORY);

        let (p_64, sz_64) = host.translate(pde3, 0x1_fffe_0000).unwrap();
        assert_eq!(sz_64, PAGE_64K);
        assert_eq!(entry_phys(p_64), 0x03fe_0000);

        let (p_2m, sz_2m) = host.translate(pde3, 0x2_0020_0000).unwrap();
        assert_eq!(sz_2m, PAGE_2M);
        assert_eq!(entry_phys(p_2m), 0x0420_0000);

        let (p_tail64, sz_tail64) = host.translate(pde3, 0x2_0040_0000).unwrap();
        assert_eq!(sz_tail64, PAGE_64K);
        assert_eq!(entry_phys(p_tail64), 0x0440_0000);

        let (p_tail4k, sz_tail4k) = host.translate(pde3, 0x2_0041_0000).unwrap();
        assert_eq!(sz_tail4k, PAGE_4K);
        assert_eq!(entry_phys(p_tail4k), 0x0441_0000);

        // Overwrite a 64 KiB page inside the 2M mapping -> demotes 2M to 64K cleanly.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0024_0000,
                0x1800_0000,
                PAGE_64K,
                KIND_GENERIC_MEMORY,
                true,
                true,
            ),
            NvStatus::OK
        );
        let (p_adj, sz_adj) = host.translate(pde3, 0x2_0020_0000).unwrap();
        assert_eq!(sz_adj, PAGE_64K);
        assert_eq!(entry_phys(p_adj), 0x0420_0000);
        let (p_ovr, sz_ovr) = host.translate(pde3, 0x2_0024_0000).unwrap();
        assert_eq!(sz_ovr, PAGE_64K);
        assert_eq!(entry_phys(p_ovr), 0x1800_0000);
        assert_eq!((p_ovr >> 6) & 1, 1); // RO
        assert_eq!((p_ovr >> 3) & 1, 1); // VOL

        // Map a 3-page 4K range starting at 0x2_0020_e000, crossing 0x2_0021_0000 boundary
        // between two 64K big PTEs! Both 64K entries must demote cleanly to 4K without leaving
        // stale 64K entries in pt_big.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0020_e000,
                0x1900_0000,
                3 * PAGE_4K,
                KIND_SMSKED_MESSAGE,
                false,
                false,
            ),
            NvStatus::OK
        );
        for i in 0..3u64 {
            let (p, sz) = host.translate(pde3, 0x2_0020_e000 + i * PAGE_4K).unwrap();
            assert_eq!(sz, PAGE_4K);
            assert_eq!(entry_phys(p), 0x1900_0000 + i * PAGE_4K);
            assert_eq!((p >> 56) as u8, KIND_SMSKED_MESSAGE);
        }
        // Adjacent 4K page inside the second demoted 64K group keeps original backing!
        let (p_keep, sz_keep) = host.translate(pde3, 0x2_0021_1000).unwrap();
        assert_eq!(sz_keep, PAGE_4K);
        assert_eq!(entry_phys(p_keep), 0x0421_1000);
        assert_eq!((p_keep >> 56) as u8, KIND_GENERIC_MEMORY);

        // Partial 4K unmap crossing a 64K boundary between 0x2_0022_f000 and 0x2_0023_0000.
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0022_f000, 2 * PAGE_4K),
            NvStatus::OK
        );
        assert!(host.translate(pde3, 0x2_0022_f000).is_none());
        assert!(host.translate(pde3, 0x2_0023_0000).is_none());
        let (p_after, sz_after) = host.translate(pde3, 0x2_0023_1000).unwrap();
        assert_eq!(sz_after, PAGE_4K);
        assert_eq!(entry_phys(p_after), 0x0423_1000);
        assert_eq!((p_after >> 56) as u8, KIND_GENERIC_MEMORY);
    }

    #[test]
    fn sysmem_map_demotes_existing_64k_across_boundary_and_unmap_clears() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0500_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        // Unmap 4 KiB at 0x2_0000_f000 + 2*4K crossing 0x2_0001_0000 -> demotes 2M -> 4K.
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                0x2_0000_f000,
                10,
                3,
                KIND_GENERIC_MEMORY,
                true,
                true,
            ),
            NvStatus::OK
        );
        for i in 0..3u64 {
            let (p, sz) = host.translate(pde3, 0x2_0000_f000 + i * PAGE_4K).unwrap();
            assert_eq!(sz, PAGE_4K);
            assert_eq!((p >> 1) & 3, APERTURE_SYSMEM_COHERENT);
            assert_eq!((p >> 3) & 1, 1);
            assert_eq!((p >> 6) & 1, 1);
            assert_eq!(entry_phys(p), host.sysmem_base + (10 + i) * PAGE_4K);
        }
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_2M),
            NvStatus::OK
        );
        assert!(host.translate(pde3, 0x2_0000_f000).is_none());
        assert!(host.translate(pde3, 0x2_0010_0000).is_none());
    }

    #[test]
    fn v2_map_validates_bounds_is_atomic_on_failure_and_reclaims_empty_tables() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // Bounds / VA-width / alignment validation before touching any tables.
        assert_eq!(
            map_vram_range(&mut host, pde3, 0x1001, 0x1000, PAGE_4K, 6, false, false),
            status::INVALID_ARGUMENT
        );
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                VA_LIMIT - PAGE_4K,
                0x1000,
                2 * PAGE_4K,
                6,
                false,
                false
            ),
            status::INVALID_ARGUMENT
        );
        assert_eq!(
            map_sysmem_range(&mut host, pde3, VA_LIMIT, 0, 1, 6, false, true),
            status::INVALID_ARGUMENT
        );
        assert_eq!(
            unmap_range(&mut host, pde3, VA_LIMIT - PAGE_4K, 2 * PAGE_4K),
            status::INVALID_ARGUMENT
        );
        assert!(host.flushes.is_empty());

        // Preflight sysmem lookup failure leaves zero partial PTEs and zero flushes.
        host.fail_sysmem_page = Some(1);
        assert_eq!(
            map_sysmem_range(&mut host, pde3, 0x2_0000_0000, 0, 2, 6, false, true),
            status::INVALID_ADDRESS
        );
        assert!(host.translate(pde3, 0x2_0000_0000).is_none());
        assert!(host.flushes.is_empty());
        host.fail_sysmem_page = None;

        // Multi-table map failure before Pass 2 writes zero leaf PTEs.
        let used_allocs = host.alloc_count;
        host.alloc_limit = Some(used_allocs + 4);
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                (1u64 << 29) + PAGE_4K,
                6,
                false,
                false
            ),
            status::NO_MEMORY
        );
        assert!(host.translate(pde3, 0x2_0000_0000).is_none());
        host.alloc_limit = None;

        // Full 4K map + unmap reclaims leaf PTE4K and empty PDE0 after TLB invalidation.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                6,
                false,
                false
            ),
            NvStatus::OK
        );
        assert!(host.translate(pde3, 0x2_0000_0000).is_some());
        host.freed.clear();
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus::OK
        );
        assert!(host.translate(pde3, 0x2_0000_0000).is_none());
        assert!(host.freed.iter().any(|&(_, sz)| sz == PAGE_4K));
        assert!(host.freed.iter().any(|&(_, sz)| sz == 0x2000));
    }

    #[test]
    fn v2_unmap_reclaims_empty_big_pt_after_4k_tail_and_retains_on_flush_timeout() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // Map one 64 KiB page outside SplitVAS, unmap 4 KiB (demotes 64K -> 4K, emptying pt_big),
        // then unmap the remaining 60 KiB: both pt_big, pte4k, and PDE0 must be reclaimed.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_64K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        host.freed.clear();
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus::OK
        );
        // Demoting the sole 64 KiB entry empties pt_big, which is reclaimed immediately.
        assert_eq!(
            host.freed.iter().filter(|&&(_, sz)| sz == PAGE_4K).count(),
            1
        );
        host.freed.clear();
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_1000, PAGE_64K - PAGE_4K),
            NvStatus::OK
        );
        // Should free pte4k (4K) and pde0 (8K).
        assert_eq!(
            host.freed.iter().filter(|&&(_, sz)| sz == PAGE_4K).count(),
            1
        );
        assert!(host.freed.iter().any(|&(_, sz)| sz == 0x2000));

        // If flush_and_invalidate fails/times out, unmap_range must NOT free detached tables
        // and must propagate the failure status.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        host.freed.clear();
        host.flush_status = NvStatus(0x65);
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus(0x65)
        );
        assert!(host.freed.is_empty());
        assert!(!host.pending_frees.is_empty());

        // Subsequent successful unmap/invalidate drains previously detached tables!
        host.flush_status = NvStatus::OK;
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus::OK
        );
        assert!(host.pending_frees.is_empty());
        assert!(host.freed.iter().any(|&(_, sz)| sz == PAGE_4K));
        assert!(host.freed.iter().any(|&(_, sz)| sz == 0x2000));
    }

    #[test]
    fn v2_map_rolls_back_ptes_on_invalidate_timeout_and_marks_unconfirmed_if_rollback_fails() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // Install an initial 4 KiB VRAM translation at 0x2_0000_0000 -> 0x0400_0000.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );

        // Overwrite with sysmem, but initial flush times out while rollback flush succeeds:
        // previous translation must be restored and `unconfirmed` must remain false.
        host.flush_statuses = std::vec![NvStatus(0x65), NvStatus::OK];
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                4,
                1,
                KIND_GENERIC_MEMORY,
                true,
                true,
            ),
            NvStatus(0x65)
        );
        assert!(!host.unconfirmed);
        let (restored, _) = host.translate(pde3, 0x2_0000_0000).unwrap();
        assert_eq!((restored >> 1) & 3, APERTURE_VIDMEM);
        assert_eq!(entry_phys(restored), 0x0400_0000);

        // If BOTH flush and rollback flush time out, `unconfirmed` is set so caller retains backing.
        host.flush_statuses = std::vec![NvStatus(0x65), NvStatus(0x65)];
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                4,
                1,
                KIND_GENERIC_MEMORY,
                true,
                true,
            ),
            NvStatus(0x65)
        );
        assert!(host.unconfirmed);
    }

    #[test]
    fn v2_sysmem_requires_dma_snapshot_and_verifies_pass2_slot_type() {
        struct NoDmaJournalHost {
            inner: MockV2Host,
            pte_journal: Vec<(u64, u64)>,
        }
        impl V2TableHost for NoDmaJournalHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.inner.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.inner
                    .pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.pte_journal.clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.pte_journal.reserve(count);
                true
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                self.pte_journal.push((addr, old_val));
                true
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.pte_journal.pop()
            }
        }

        // A host that does not preserve the DMA snapshot must fail before Pass 1.
        let mut host = NoDmaJournalHost {
            inner: MockV2Host::new(),
            pte_journal: Vec::new(),
        };
        let pde3 = host.inner.alloc_pdb();
        let allocs_before = host.inner.alloc_count;
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0,
                2,
                KIND_GENERIC_MEMORY,
                false,
                true,
            ),
            status::NO_MEMORY
        );
        assert_eq!(host.inner.alloc_count, allocs_before);
        assert!(host.inner.translate(pde3, 0x2_0000_0000).is_none());
    }

    #[test]
    fn v2_requires_real_pte_journal_and_preserves_tables_when_defer_reserve_fails() {
        struct NoJournalHost(MockV2Host);
        impl V2TableHost for NoJournalHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.0.read32(phys)
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.0.write32(phys, val);
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.0.zero(phys, bytes);
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.0.alloc_vram(bytes, align)
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.0.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.0.flush_and_invalidate(pde3)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.0.free_vram(phys, bytes);
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.0.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.0.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.0.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.0.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.0.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.0.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.0.pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.0.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.0.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.0.has_unresolved_detach_in_range(pde3, base, bytes)
            }
        }

        let mut no_j = NoJournalHost(MockV2Host::new());
        let pde3_nj = no_j.0.alloc_pdb();
        // Table preparation succeeds (confirming table-ownership hooks work); map_vram_range
        // must still fail with NO_MEMORY when the host lacks a PTE journal.
        assert_eq!(
            prepare_v2_tables(&mut no_j, pde3_nj, 0x2_0000_0000, PAGE_4K),
            NvStatus::OK
        );
        assert_eq!(
            map_vram_range(
                &mut no_j,
                pde3_nj,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            status::NO_MEMORY
        );
        assert!(no_j.0.translate(pde3_nj, 0x2_0000_0000).is_none());

        // When deferred-free storage cannot be reserved before detachment, unmap_range clears
        // leaf PTEs without clearing parent directory links so tables are not leaked.
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        host.pending_free_cap = Some(0);
        host.flush_status = NvStatus(0x65);
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus(0x65)
        );
        assert!(host.translate(pde3, 0x2_0000_0000).is_none());
        assert!(host.pending_frees.is_empty());
        // Retry once capacity + flush recover: the still-attached tables are reclaimed.
        host.pending_free_cap = None;
        host.flush_status = NvStatus::OK;
        host.freed.clear();
        assert_eq!(
            unmap_range(&mut host, pde3, 0x2_0000_0000, PAGE_4K),
            NvStatus::OK
        );
        assert!(host.freed.iter().any(|&(_, sz)| sz == PAGE_4K));
        assert!(host.freed.iter().any(|&(_, sz)| sz == 0x2000));
    }

    #[test]
    fn v2_reclaim_tables_frees_extra_pde1_and_skips_splitvas_reserved_pde0() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();
        let pde2 = host.alloc_pdb();
        let pde1_0 = host.alloc_pdb();
        let pde0_res = host.alloc_vram(0x2000, PAGE_4K).unwrap();
        host.zero(pde0_res, 0x2000);
        // Simulate GSP-owned reserved PT table inside SplitVAS reserved PDE0 (i3=0, i2=0, i1=8).
        let gsp_owned_pt = host.alloc_pdb();
        write64_raw(&mut host, pde0_res, ((gsp_owned_pt >> 12) << 8) | 2);
        write64_raw(&mut host, pde3, ((pde2 >> 12) << 8) | 2);
        write64_raw(&mut host, pde2, ((pde1_0 >> 12) << 8) | 2);
        write64_raw(&mut host, pde1_0 + 8 * 8, ((pde0_res >> 12) << 8) | 2);

        // Map a high VA >= 256 GiB (0x40_0000_0000 -> i2=1) and another slot in pde1_0 (0x2_0000_0000 -> i1=16).
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x40_0000_0000,
                0x0800_0000,
                PAGE_64K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );

        let e2_hi = host.read64_phys(pde2 + 8);
        assert_eq!(e2_hi & 0x6, 2);
        let pde1_hi = entry_phys(e2_hi);
        let e1_lo = host.read64_phys(pde1_0 + 16 * 8);
        let pde0_lo = entry_phys(e1_lo);
        let pt_4k = entry_phys(host.read64_phys(pde0_lo + 8));
        let e1_hi = host.read64_phys(pde1_hi);
        let pde0_hi = entry_phys(e1_hi);
        let pt_big = entry_phys(host.read64_phys(pde0_hi));

        host.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut host, pde3), NvStatus::OK);

        for expected in [
            (pde3, PAGE_4K),
            (pde2, PAGE_4K),
            (pde1_0, PAGE_4K),
            (pde1_hi, PAGE_4K),
            (pde0_res, 0x2000),
            (pde0_lo, 0x2000),
            (pde0_hi, 0x2000),
            (pt_4k, PAGE_4K),
            (pt_big, PAGE_4K),
        ] {
            assert!(
                host.freed.contains(&expected),
                "expected {:?} to be reclaimed, freed={:?}",
                expected,
                host.freed
            );
        }
        assert!(
            !host.freed.iter().any(|&(addr, _)| addr == gsp_owned_pt),
            "GSP-owned SplitVAS table must not be freed"
        );
    }

    #[test]
    fn v2_unmap_skips_splitvas_reserved_range_and_preserves_gsp_tables() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // Populate GSP-owned 2M, 64K, and 4K translations inside the SplitVAS reserved PDE0
        // (`0x1_0000_0000..0x1_2000_0000`, i.e. i3=0, i2=0, i1=8).
        let pde2 = host.alloc_pdb();
        let pde1 = host.alloc_pdb();
        let pde0_res = host.alloc_vram(0x2000, PAGE_4K).unwrap();
        host.zero(pde0_res, 0x2000);
        write64_raw(&mut host, pde3, ((pde2 >> 12) << 8) | 2);
        write64_raw(&mut host, pde2, ((pde1 >> 12) << 8) | 2);
        write64_raw(&mut host, pde1 + 8 * 8, ((pde0_res >> 12) << 8) | 2);

        let gsp_pt_big = host.alloc_pdb();
        let gsp_pt_4k = host.alloc_pdb();
        let pte_2m = encode_v2_pte(
            0x0100_0000,
            APERTURE_VIDMEM,
            KIND_GENERIC_MEMORY,
            false,
            false,
        );
        let pte_64k = encode_v2_pte(
            0x0200_0000,
            APERTURE_VIDMEM,
            KIND_GENERIC_MEMORY,
            false,
            false,
        );
        let pte_4k = encode_v2_pte(
            0x0300_0000,
            APERTURE_VIDMEM,
            KIND_GENERIC_MEMORY,
            false,
            false,
        );
        // Slot 0 (0x1_0000_0000): 2M leaf PTE
        write64_raw(&mut host, pde0_res, pte_2m);
        // Slot 1 (0x1_0020_0000): PT_BIG table with 64K leaf PTE
        write64_raw(&mut host, pde0_res + 16, ((gsp_pt_big >> 12) << 8) | 2);
        write64_raw(&mut host, gsp_pt_big, pte_64k);
        // Slot 2 (0x1_0040_0000): PTE4K table with 4K leaf PTE
        write64_raw(
            &mut host,
            pde0_res + 2 * 16 + 8,
            ((gsp_pt_4k >> 12) << 8) | 2,
        );
        write64_raw(&mut host, gsp_pt_4k, pte_4k);

        // Install normal client mappings immediately below and above the reserved slot.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x0_fffe_0000,
                0x0400_0000,
                PAGE_64K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x1_2000_0000,
                0x0500_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        host.freed.clear();
        host.pending_frees.clear();

        // Unmap a span starting below 0x1_0000_0000 and ending above 0x1_2000_0000.
        let unmap_start = 0x0_fffe_0000u64;
        let unmap_len = 0x1_2001_0000u64 - unmap_start;
        assert_eq!(
            unmap_range(&mut host, pde3, unmap_start, unmap_len),
            NvStatus::OK
        );

        // Client mappings outside the reserved range are unmapped and their tables freed.
        assert!(host.translate(pde3, 0x0_fffe_0000).is_none());
        assert!(host.translate(pde3, 0x1_2000_0000).is_none());
        assert!(!host.freed.is_empty());

        // Also test an unmap wholly inside the reserved range (attempting partial 64K/2M split).
        assert_eq!(
            unmap_range(&mut host, pde3, 0x1_0000_0000, 0x40_1000),
            NvStatus::OK
        );

        // All GSP-owned reserved translations and tables must remain completely untouched.
        assert_eq!(host.translate(pde3, 0x1_0000_0000), Some((pte_2m, PAGE_2M)));
        assert_eq!(
            host.translate(pde3, 0x1_0020_0000),
            Some((pte_64k, PAGE_64K))
        );
        assert_eq!(host.translate(pde3, 0x1_0040_0000), Some((pte_4k, PAGE_4K)));
        for protected in [pde0_res, gsp_pt_big, gsp_pt_4k] {
            assert!(
                !host.freed.iter().any(|&(addr, _)| addr == protected),
                "protected SplitVAS table {protected:#x} must never be freed"
            );
            assert!(
                !host
                    .pending_frees
                    .iter()
                    .any(|&(_, addr, _)| addr == protected),
                "protected SplitVAS table {protected:#x} must never be queued for free"
            );
        }
    }

    fn write64_raw(host: &mut MockV2Host, addr: u64, val: u64) {
        host.write32(addr, val as u32);
        host.write32(addr + 4, (val >> 32) as u32);
    }

    #[test]
    fn v2_table_write_failure_propagates_and_marks_unconfirmed_when_rollback_write_fails() {
        struct FailWriteHost {
            inner: MockV2Host,
            writes_left: Option<usize>,
        }
        impl V2TableHost for FailWriteHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn try_read32(&mut self, phys: u64) -> Result<u32, NvStatus> {
                Ok(self.inner.read32(phys))
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn try_write32(&mut self, phys: u64, val: u32) -> Result<(), NvStatus> {
                if let Some(left) = self.writes_left.as_mut() {
                    if *left == 0 {
                        return Err(NvStatus(0x65));
                    }
                    *left -= 1;
                }
                self.inner.write32(phys, val);
                Ok(())
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn try_zero(&mut self, phys: u64, bytes: u64) -> Result<(), NvStatus> {
                self.inner.zero(phys, bytes);
                Ok(())
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.inner.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.inner
                    .pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.inner.journal_clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.inner.journal_reserve_ptes(count)
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                self.inner.journal_push_pte(addr, old_val)
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.inner.journal_pop_pte()
            }
            fn set_map_unconfirmed(&mut self, unconfirmed: bool) {
                self.inner.set_map_unconfirmed(unconfirmed);
            }
        }

        let mut host = FailWriteHost {
            inner: MockV2Host::new(),
            writes_left: None,
        };
        let pde3 = host.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        // Fail mid-way through a 2-page pass-2 write (first PTE write succeeds, second fails,
        // and rollback write fails too -> error propagates and unconfirmed = true).
        host.writes_left = Some(2);
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                0x0800_0000,
                PAGE_4K * 2,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus(0x65)
        );
        assert!(host.inner.unconfirmed);
    }

    #[test]
    fn sysmem_contiguous_uses_2m_and_64k_and_demotes_cleanly() {
        let mut host = MockV2Host::new();
        host.sysmem_base = 0x4000_0000;
        let pde3 = host.alloc_pdb();
        let va = 0x2_0000_0000;
        // 512 contiguous 4K pages (2 MiB) aligned to 2 MiB + 16 contiguous pages (64 KiB) aligned to 64 KiB.
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                va,
                0,
                528,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );
        // First 2 MiB must be a single 2M SYSMEM PTE.
        let (pte_2m, sz_2m) = host.translate(pde3, va).expect("2M sysmem mapping");
        assert_eq!(sz_2m, PAGE_2M);
        assert_eq!(entry_phys(pte_2m), 0x4000_0000);
        assert_eq!((pte_2m >> 1) & 3, APERTURE_SYSMEM_COHERENT);
        let (_, sz_2m_tail) = host
            .translate(pde3, va + PAGE_2M - PAGE_4K)
            .expect("2M tail");
        assert_eq!(sz_2m_tail, PAGE_2M);
        // Trailing 64 KiB must be a 64K SYSMEM PTE.
        let (pte_64k, sz_64k) = host
            .translate(pde3, va + PAGE_2M)
            .expect("64K sysmem mapping");
        assert_eq!(sz_64k, PAGE_64K);
        assert_eq!(entry_phys(pte_64k), 0x4000_0000 + PAGE_2M);
        assert_eq!((pte_64k >> 1) & 3, APERTURE_SYSMEM_COHERENT);
        // Partial 4 KiB unmap inside the 2 MiB SYSMEM page must demote cleanly and keep neighbors.
        assert_eq!(
            unmap_range(&mut host, pde3, va + PAGE_4K, PAGE_4K),
            NvStatus::OK
        );
        let (pte0, sz0) = host.translate(pde3, va).expect("demoted page 0");
        assert_eq!(sz0, PAGE_4K);
        assert_eq!(entry_phys(pte0), 0x4000_0000);
        assert_eq!((pte0 >> 1) & 3, APERTURE_SYSMEM_COHERENT);
        assert_eq!(host.translate(pde3, va + PAGE_4K), None);
        let (pte2, sz2) = host
            .translate(pde3, va + 2 * PAGE_4K)
            .expect("demoted page 2");
        assert_eq!(sz2, PAGE_4K);
        assert_eq!(entry_phys(pte2), 0x4000_0000 + 2 * PAGE_4K);
        // Full unmap cleans everything.
        assert_eq!(
            unmap_range(&mut host, pde3, va, 528 * PAGE_4K),
            NvStatus::OK
        );
        assert_eq!(host.translate(pde3, va), None);
        assert_eq!(host.translate(pde3, va + PAGE_2M), None);
    }

    #[test]
    fn mixed_64k_then_4k_sysmem_and_vram_with_strict_bitmap_and_journal() {
        // Reproduces 64K-run followed by 4K-tail in the same 2 MiB slot with strict
        // journal capacity (no silent realloc beyond Pass-1 reservation) and a bitmap
        // oracle that asserts exact agreement with VRAM contents on every query.
        struct StrictBitmapHost {
            inner: MockV2Host,
            journal_cap: usize,
            sysmem_pages: Vec<u64>,
            bitmaps: std::collections::BTreeMap<u64, (u16, [u64; 8])>,
        }
        impl StrictBitmapHost {
            fn new() -> Self {
                Self {
                    inner: MockV2Host::new(),
                    journal_cap: 0,
                    sysmem_pages: Vec::new(),
                    bitmaps: std::collections::BTreeMap::new(),
                }
            }
            fn assert_bitmap_slot_matches(&self, base: u64, idx: usize) {
                let Some(&(cnt, bits)) = self.bitmaps.get(&base) else {
                    return;
                };
                if idx >= usize::from(cnt) {
                    return;
                }
                let phys = base + (idx as u64) * 8;
                let lo = u64::from(*self.inner.vram.get(&phys).unwrap_or(&0));
                let hi = u64::from(*self.inner.vram.get(&(phys + 4)).unwrap_or(&0));
                let actual_nz = (lo | (hi << 32)) != 0;
                let bm_nz = ((bits[idx >> 6] >> (idx & 63)) & 1) != 0;
                assert_eq!(
                    bm_nz, actual_nz,
                    "bitmap mismatch at base={base:#x} idx={idx} phys={phys:#x}"
                );
            }
            fn assert_bitmap_matches(&self, base: u64) {
                let Some(&(cnt, _)) = self.bitmaps.get(&base) else {
                    return;
                };
                for idx in 0..usize::from(cnt) {
                    self.assert_bitmap_slot_matches(base, idx);
                }
            }
            fn assert_all_bitmaps_match(&self) {
                for &base in self.bitmaps.keys() {
                    self.assert_bitmap_matches(base);
                }
            }
        }
        impl V2TableHost for StrictBitmapHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
                let base = phys & !0xfff;
                let idx = ((phys & 0xfff) >> 3) as usize;
                let mut check_slot = false;
                if let Some((cnt, bits)) = self.bitmaps.get_mut(&base) {
                    if idx < usize::from(*cnt) {
                        if val != 0 {
                            bits[idx >> 6] |= 1u64 << (idx & 63);
                            check_slot = true;
                        } else {
                            self.bitmaps.remove(&base);
                        }
                    }
                }
                if check_slot {
                    self.assert_bitmap_slot_matches(base, idx);
                }
            }
            fn try_write64(&mut self, phys: u64, val: u64) -> Result<(), NvStatus> {
                self.inner.write32(phys, val as u32);
                self.inner.write32(phys + 4, (val >> 32) as u32);
                let base = phys & !0xfff;
                let off = phys & 0xfff;
                let idx = (off >> 3) as usize;
                if (off & 7) != 0 {
                    self.bitmaps.remove(&base);
                    let hi_base = (phys + 4) & !0xfff;
                    if hi_base != base {
                        self.bitmaps.remove(&hi_base);
                    }
                } else if let Some((cnt, bits)) = self.bitmaps.get_mut(&base) {
                    if idx < usize::from(*cnt) {
                        let mask = 1u64 << (idx & 63);
                        if val != 0 {
                            bits[idx >> 6] |= mask;
                        } else {
                            bits[idx >> 6] &= !mask;
                        }
                    }
                }
                self.assert_bitmap_slot_matches(base, idx);
                Ok(())
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
                let end = phys + bytes;
                let mut cur = phys;
                while cur < end {
                    let base = cur & !0xfff;
                    let page_end = (base + 0x1000).min(end);
                    if let Some((cnt, bits)) = self.bitmaps.get_mut(&base) {
                        let s = ((cur - base) >> 3) as usize;
                        let e = (((page_end - base) >> 3) as usize).min(usize::from(*cnt));
                        for idx in s..e {
                            bits[idx >> 6] &= !(1u64 << (idx & 63));
                        }
                    }
                    self.assert_bitmap_matches(base);
                    cur = page_end;
                }
            }
            fn try_is_zero_table(&mut self, base: u64, u64_count: u64) -> Result<bool, NvStatus> {
                self.assert_bitmap_matches(base);
                let mut actual = true;
                for i in 0..u64_count {
                    if self.inner.try_read64(base + i * 8)? != 0 {
                        actual = false;
                        break;
                    }
                }
                if let Some(&(cnt, bits)) = self.bitmaps.get(&base) {
                    if u64::from(cnt) == u64_count {
                        let bm = bits.iter().all(|&w| w == 0);
                        assert_eq!(bm, actual, "is_all_zero mismatch at {base:#x}");
                        return Ok(bm);
                    }
                }
                Ok(actual)
            }
            fn pt_mark_zero_table(&mut self, base: u64, u64_count: u16) {
                self.bitmaps.insert(base, (u64_count, [0u64; 8]));
                self.assert_bitmap_matches(base);
            }
            fn pt_entry_known_zero(&self, phys: u64) -> bool {
                let base = phys & !0xfff;
                let idx = ((phys & 0xfff) >> 3) as usize;
                self.assert_bitmap_slot_matches(base, idx);
                let Some(&(cnt, bits)) = self.bitmaps.get(&base) else {
                    return false;
                };
                idx < usize::from(cnt) && ((bits[idx >> 6] >> (idx & 63)) & 1) == 0
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                let mut b = phys & !0xfff;
                while b < phys + bytes {
                    self.assert_bitmap_matches(b);
                    self.bitmaps.remove(&b);
                    b += 0x1000;
                }
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.sysmem_pages.get(page_index as usize).copied()
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.inner.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.inner
                    .pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.journal_cap = 0;
                self.inner.journal_clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.journal_cap = count;
                self.inner.journal_reserve_ptes(count)
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                if self.inner.pte_journal.len() >= self.journal_cap {
                    return false;
                }
                self.inner.journal_push_pte(addr, old_val)
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.inner.journal_pop_pte()
            }
            fn journal_push_dma(&mut self, phys: u64) -> bool {
                self.inner.journal_push_dma(phys)
            }
            fn journal_get_dma(&self, index: usize) -> Option<u64> {
                self.inner.journal_get_dma(index)
            }
        }

        let mut host = StrictBitmapHost::new();
        let pde3 = host.inner.alloc_pdb();
        // 16 contiguous 4K pages (64 KiB aligned) followed by 5 non-contiguous 4K pages
        // in the same fresh 2 MiB slot.
        for k in 0..16u64 {
            host.sysmem_pages.push(0x4000_0000 + k * PAGE_4K);
        }
        for k in 0..5u64 {
            host.sysmem_pages.push(0x5000_0000 + k * 2 * PAGE_4K);
        }
        let va = 0x2_0004_0000;
        assert_eq!(
            map_sysmem_range(&mut host, pde3, va, 0, 21, KIND_GENERIC_MEMORY, false, true),
            NvStatus::OK
        );
        host.assert_all_bitmaps_match();
        for k in 0..21u64 {
            let (pte, sz) = host
                .inner
                .translate(pde3, va + k * PAGE_4K)
                .expect("mapped sysmem page");
            let expected_phys = host.sysmem_pages[k as usize];
            if k < 16 {
                assert_eq!(sz, PAGE_64K);
                assert_eq!(entry_phys(pte), 0x4000_0000);
            } else {
                assert_eq!(sz, PAGE_4K);
                assert_eq!(entry_phys(pte), expected_phys);
            }
        }

        // Seed an explicit 512-page (2 MiB) aligned mapping in a fresh slot, then apply
        // partial 64 KiB sysmem update and 4 KiB unmap through the translation oracle.
        let base_va = 0x2_0020_0000u64;
        let win_pages = 1024usize;
        let mut expected: Vec<Option<(u64, u64)>> = std::vec![None; win_pages];
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                base_va,
                0x1_0020_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        assert_eq!(
            host.inner.translate(pde3, base_va).map(|(_, sz)| sz),
            Some(PAGE_2M)
        );
        for (i, slot) in expected.iter_mut().enumerate().take(512) {
            *slot = Some((0x1_0020_0000 + (i as u64) * PAGE_4K, APERTURE_VIDMEM));
        }
        host.sysmem_pages.clear();
        for k in 0..16u64 {
            host.sysmem_pages.push(0x6100_0000 + k * PAGE_4K);
        }
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                base_va + PAGE_64K,
                0,
                16,
                KIND_GENERIC_MEMORY,
                false,
                true,
            ),
            NvStatus::OK
        );
        for k in 0..16usize {
            expected[16 + k] = Some((host.sysmem_pages[k], APERTURE_SYSMEM_COHERENT));
        }
        assert_eq!(
            unmap_range(&mut host, pde3, base_va + 3 * PAGE_4K, PAGE_4K * 2),
            NvStatus::OK
        );
        host.assert_all_bitmaps_match();
        expected[3] = None;
        expected[4] = None;
        for (i, exp) in expected.iter().enumerate() {
            let va_i = base_va + (i as u64) * PAGE_4K;
            let got = host.inner.translate(pde3, va_i).map(|(pte, sz)| {
                let phys = entry_phys(pte) + (va_i & (sz - 1));
                let ap = (pte >> 1) & 3;
                (phys, ap)
            });
            assert_eq!(
                got, *exp,
                "seeded 2M transition mismatch at page={i} va={va_i:#x}"
            );
        }

        // Randomized stress over a 4 MiB window (1024 pages) mixing 4K/64K/2M VRAM + sysmem + unmap.
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next_u64 = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for step in 0..200u64 {
            let op = next_u64() % 3;
            let align_choice = [1usize, 16, 512][(next_u64() % 3) as usize];
            let p_start = ((next_u64() as usize) % (win_pages / align_choice)) * align_choice;
            let max_len = (win_pages - p_start).min(if align_choice == 512 { 512 } else { 80 });
            let p_len = ((next_u64() as usize) % max_len) + 1;
            let va_cur = base_va + (p_start as u64) * PAGE_4K;
            if op == 0 {
                let vram_base = 0x1_0000_0000
                    + (((next_u64() % 256) * (align_choice as u64)) & !0xfffu64) * PAGE_4K;
                assert_eq!(
                    map_vram_range(
                        &mut host,
                        pde3,
                        va_cur,
                        vram_base,
                        (p_len as u64) * PAGE_4K,
                        KIND_GENERIC_MEMORY,
                        false,
                        false,
                    ),
                    NvStatus::OK
                );
                for i in 0..p_len {
                    expected[p_start + i] =
                        Some((vram_base + (i as u64) * PAGE_4K, APERTURE_VIDMEM));
                }
            } else if op == 1 {
                host.sysmem_pages.clear();
                let mut i = 0usize;
                while i < p_len {
                    if (next_u64() & 1) == 0 && p_len - i >= 16 {
                        let blk = 0x6000_0000 + ((step * 64 + i as u64) << 16);
                        for k in 0..16u64 {
                            host.sysmem_pages.push(blk + k * PAGE_4K);
                        }
                        i += 16;
                    } else {
                        host.sysmem_pages
                            .push(0x7000_0000 + ((step * 2048 + i as u64 * 2 + 1) << 12));
                        i += 1;
                    }
                }
                assert_eq!(
                    map_sysmem_range(
                        &mut host,
                        pde3,
                        va_cur,
                        0,
                        p_len as u64,
                        KIND_GENERIC_MEMORY,
                        false,
                        true,
                    ),
                    NvStatus::OK
                );
                for i in 0..p_len {
                    expected[p_start + i] = Some((host.sysmem_pages[i], APERTURE_SYSMEM_COHERENT));
                }
            } else {
                assert_eq!(
                    unmap_range(&mut host, pde3, va_cur, (p_len as u64) * PAGE_4K),
                    NvStatus::OK
                );
                for i in 0..p_len {
                    expected[p_start + i] = None;
                }
            }
            host.assert_all_bitmaps_match();
            for (i, exp) in expected.iter().enumerate() {
                let va_i = base_va + (i as u64) * PAGE_4K;
                let got = host.inner.translate(pde3, va_i).map(|(pte, sz)| {
                    let phys = entry_phys(pte) + (va_i & (sz - 1));
                    let ap = (pte >> 1) & 3;
                    (phys, ap)
                });
                assert_eq!(got, *exp, "step={step} op={op} page={i} va={va_i:#x}");
            }
        }
        assert_eq!(
            unmap_range(&mut host, pde3, base_va, (win_pages as u64) * PAGE_4K),
            NvStatus::OK
        );
        host.assert_all_bitmaps_match();
    }

    #[test]
    fn phys_width_guards_and_reclaim_failure_and_deferred_drain() {
        let mut host = MockV2Host::new();
        let pde3 = host.alloc_pdb();

        // 1. VRAM address at 1 << 37 (would spill into peer-index bit 33) must be rejected.
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                1u64 << 37,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            status::INVALID_ARGUMENT
        );
        // Highest valid 4 KiB VRAM page ((1 << 37) - PAGE_4K) succeeds without setting bit 33.
        let max_vram_page = (1u64 << 37) - PAGE_4K;
        assert_eq!(
            map_vram_range(
                &mut host,
                pde3,
                0x2_0000_0000,
                max_vram_page,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let (pte, sz) = host.translate(pde3, 0x2_0000_0000).unwrap();
        assert_eq!(sz, PAGE_4K);
        assert_eq!((pte >> 33) & 0x7, 0);
        assert_eq!(entry_phys(pte), max_vram_page);

        // 2. Sysmem DMA address at 1 << 58 (would spill into COMPTAGLINE bit 54) must be rejected.
        host.sysmem_base = 1u64 << 58;
        assert_eq!(
            map_sysmem_range(
                &mut host,
                pde3,
                0x2_0020_0000,
                0,
                1,
                KIND_GENERIC_MEMORY,
                false,
                true,
            ),
            status::INVALID_ARGUMENT
        );

        // 3. Reclaim with a transient read failure preserves root & ancestor links, drains
        //    deferred frees, returns the read error, and completes cleanly on retry.
        struct FailOneReadHost {
            inner: MockV2Host,
            fail_addr: Option<u64>,
        }
        impl V2TableHost for FailOneReadHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn try_read32(&mut self, phys: u64) -> Result<u32, NvStatus> {
                if self.fail_addr == Some(phys) {
                    return Err(NvStatus(0x65));
                }
                Ok(self.inner.read32(phys))
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.inner.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.inner
                    .pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
        }
        let deferred_blk = 0x0f00_0000;
        host.defer_table_free(pde3, deferred_blk, PAGE_4K);
        host.freed.clear();
        let mut rhost = FailOneReadHost {
            inner: host,
            fail_addr: Some(pde3),
        };
        assert_eq!(reclaim_v2_tables(&mut rhost, pde3), NvStatus(0x65));
        assert!(
            !rhost.inner.freed.iter().any(|&(p, _)| p == pde3),
            "root pde3 must not be freed while a subtree read failed"
        );
        assert!(
            rhost.inner.freed.contains(&(deferred_blk, PAGE_4K)),
            "deferred detached tables must be drained during quiesced teardown"
        );
        rhost.fail_addr = None;
        assert_eq!(reclaim_v2_tables(&mut rhost, pde3), NvStatus::OK);
        assert!(rhost.inner.freed.contains(&(pde3, PAGE_4K)));
    }

    #[test]
    fn v2_re_review_split_write_and_reservation_invariants() {
        // Wrapper that allows failing specific 32-bit writes by address/count while
        // forwarding all deferred-free and unresolved-detach hooks to MockV2Host.
        struct ScriptedWriteHost {
            inner: MockV2Host,
            fail_writes: Vec<u64>,
        }
        impl V2TableHost for ScriptedWriteHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn try_read32(&mut self, phys: u64) -> Result<u32, NvStatus> {
                Ok(self.inner.read32(phys))
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn try_write32(&mut self, phys: u64, val: u32) -> Result<(), NvStatus> {
                if self.fail_writes.first() == Some(&phys) {
                    self.fail_writes.remove(0);
                    return Err(NvStatus(0x65));
                }
                self.inner.write32(phys, val);
                Ok(())
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn try_zero(&mut self, phys: u64, bytes: u64) -> Result<(), NvStatus> {
                self.inner.zero(phys, bytes);
                Ok(())
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                self.inner.peek_unresolved_detach(pde3, index)
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                self.inner
                    .pop_unresolved_detach_for_parent(pde3, parent_addr)
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.inner.journal_clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.inner.journal_reserve_ptes(count)
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                self.inner.journal_push_pte(addr, old_val)
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.inner.journal_pop_pte()
            }
            fn set_map_unconfirmed(&mut self, unconfirmed: bool) {
                self.inner.set_map_unconfirmed(unconfirmed);
            }
        }

        // 1. publish_table_or_recover & demote_2m_to_4k check reserve_deferred_table_frees
        //    before mutating parent/slot entries.
        let mut h1 = MockV2Host::new();
        let pde3 = h1.alloc_pdb();
        h1.pending_free_cap = Some(0);
        let child = h1.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        assert_eq!(
            publish_table_or_recover(
                &mut h1,
                pde3,
                pde3,
                0,
                ((child >> 12) << 8) | 2,
                child,
                PAGE_4K
            ),
            Err(status::NO_MEMORY)
        );
        assert_eq!(h1.read64_phys(pde3), 0);
        assert!(h1.freed.contains(&(child, PAGE_4K)));

        // Map a 2 MiB VRAM page with normal capacity, then set cap=0 and verify
        // partial 4 KiB unmap refuses demotion with NO_MEMORY leaving 2 MiB mapping intact.
        h1.pending_free_cap = None;
        let va = 0x2_0000_0000u64;
        assert_eq!(
            map_vram_range(
                &mut h1,
                pde3,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );
        h1.pending_free_cap = Some(0);
        assert_eq!(unmap_range(&mut h1, pde3, va, PAGE_4K), status::NO_MEMORY);
        assert_eq!(h1.translate(pde3, va).map(|(_, sz)| sz), Some(PAGE_2M));

        // 2. publish_table_or_recover: high-dword write fails AND restore low-dword write fails
        //    -> child remains linked in parent -> MUST NOT enter ordinary `pending_frees`,
        //    MUST be recorded in `unresolved_detaches`.
        let mut h2 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_2 = h2.inner.alloc_pdb();
        let child_2 = h2.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        // Fail high dword of publish (pde3_2 + 4), then fail low dword of restore (pde3_2).
        h2.fail_writes = std::vec![pde3_2 + 4, pde3_2];
        assert_eq!(
            publish_table_or_recover(
                &mut h2,
                pde3_2,
                pde3_2,
                0,
                ((child_2 >> 12) << 8) | 2,
                child_2,
                PAGE_4K,
            ),
            Err(NvStatus(0x65))
        );
        assert!(
            h2.inner.pending_frees.is_empty(),
            "still-linked child must not enter ordinary drainable deferred-free queue"
        );
        assert_eq!(h2.inner.unresolved_detaches.len(), 1);
        assert_eq!(h2.inner.unresolved_detaches[0].parent_addr, pde3_2);
        assert_eq!(h2.inner.unresolved_detaches[0].phys, child_2);
        // Ordinary drain must NOT free still-linked child_2.
        h2.inner.drain_deferred_table_frees(pde3_2);
        assert!(!h2.inner.freed.iter().any(|&(p, _)| p == child_2));
        // Quiesced reclaim resolves and frees child_2 + pde3_2 cleanly once I/O recovers.
        assert_eq!(reclaim_v2_tables(&mut h2, pde3_2), NvStatus::OK);
        assert_eq!(
            h2.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == child_2)
                .count(),
            1
        );

        // 3. demote_2m_to_4k: clearing big_entry fails on high dword -> restores big_entry first;
        //    if big_entry restore succeeds, big_entry stays mapped and pte4k is freed.
        let mut h3 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_3 = h3.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h3,
                pde3_3,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );
        let pde0_3 = walk_pde0_existing(&mut h3, pde3_3, va).unwrap().unwrap();
        let slot_3 = pde0_3 + ((va >> 21) & 0xff) * 16;
        // Fail ONLY the high dword of clearing `slot_3` -> restore succeeds -> 2 MiB remains mapped.
        h3.fail_writes = std::vec![slot_3 + 4];
        assert_eq!(unmap_range(&mut h3, pde3_3, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(
            h3.inner.translate(pde3_3, va).map(|(_, sz)| sz),
            Some(PAGE_2M)
        );

        // 3b. If big_entry restore ALSO fails, pte4k stays linked so the 2 MiB range is NOT unmapped.
        h3.fail_writes = std::vec![slot_3 + 4, slot_3];
        assert_eq!(unmap_range(&mut h3, pde3_3, va, PAGE_4K), NvStatus(0x65));
        assert!(h3.inner.unconfirmed);
        assert_eq!(
            h3.inner.translate(pde3_3, va).map(|(_, sz)| sz),
            Some(PAGE_4K)
        );

        // 4. FreeBatch::detach_empty_table: unlink fails on low dword (parent still linked)
        //    -> recorded in unresolved_detaches with parent_addr, NOT in pending_frees.
        let mut h4 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_4 = h4.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h4,
                pde3_4,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );
        let pde0_4 = walk_pde0_existing(&mut h4, pde3_4, va).unwrap().unwrap();
        let slot_4 = pde0_4 + ((va >> 21) & 0xff) * 16;
        let pte4k_4 = entry_phys(h4.inner.read64_phys(slot_4 + 8));
        h4.fail_writes = std::vec![slot_4 + 8];
        assert_eq!(unmap_range(&mut h4, pde3_4, va, PAGE_4K), NvStatus(0x65));
        assert!(h4.inner.pending_frees.is_empty());
        assert!(h4
            .inner
            .unresolved_detaches
            .iter()
            .any(|r| r.parent_addr == slot_4 + 8 && r.phys == pte4k_4));

        // 5. reclaim_v2_tables: low-dword clear succeeds and high-dword write fails
        //    -> child is freed immediately (no leak on retry) and retry returns OK with no double-free.
        let mut h5 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_5 = h5.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h5,
                pde3_5,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false
            ),
            NvStatus::OK
        );
        let pde0_5 = walk_pde0_existing(&mut h5, pde3_5, va).unwrap().unwrap();
        let slot_5 = pde0_5 + ((va >> 21) & 0xff) * 16;
        let pte4k_5 = entry_phys(h5.inner.read64_phys(slot_5 + 8));
        h5.inner.freed.clear();
        // Fail high dword of clearing small-table pointer in PDE0.
        h5.fail_writes = std::vec![slot_5 + 12];
        assert_eq!(reclaim_v2_tables(&mut h5, pde3_5), NvStatus(0x65));
        // Child pte4k_5 was confirmed detached (low dword cleared) and freed immediately.
        assert_eq!(
            h5.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == pte4k_5)
                .count(),
            1
        );
        // Retry finishes reclaiming ancestors + root without leaking or double-freeing pte4k_5.
        assert_eq!(reclaim_v2_tables(&mut h5, pde3_5), NvStatus::OK);
        assert_eq!(
            h5.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == pte4k_5)
                .count(),
            1
        );
        assert!(h5.inner.freed.contains(&(pde3_5, PAGE_4K)));

        // 6. Full-slot 2 MiB unmap clears BOTH big_entry and a leftover PTE4K table left behind
        //    when an earlier demote_2m_to_4k restored big_entry but failed unlinking slot+8.
        let mut h6 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_6 = h6.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h6,
                pde3_6,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_6 = walk_pde0_existing(&mut h6, pde3_6, va).unwrap().unwrap();
        let slot_6 = pde0_6 + ((va >> 21) & 0xff) * 16;
        // Fail high dword of clearing big_entry (slot_6 + 4), let big_entry restore succeed,
        // then fail unlinking replacement PTE4K (slot_6 + 8).
        h6.fail_writes = std::vec![slot_6 + 4, slot_6 + 8];
        assert_eq!(unmap_range(&mut h6, pde3_6, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(h6.inner.read64_phys(slot_6) & 1, 1);
        let leaked_pte4k = entry_phys(h6.inner.read64_phys(slot_6 + 8));
        assert_eq!(h6.inner.read64_phys(slot_6 + 8) & 0x6, 2);
        // Full 2 MiB unmap must clear BOTH entries, detach/free leaked_pte4k, and leave unmapped.
        assert_eq!(unmap_range(&mut h6, pde3_6, va, PAGE_2M), NvStatus::OK);
        assert!(h6.inner.translate(pde3_6, va).is_none());
        assert_eq!(
            h6.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == leaked_pte4k)
                .count(),
            1
        );
        assert!(h6.inner.unresolved_detaches.is_empty());

        // 7. Failed unmap unlink followed by successful unmap retry retires the unresolved record
        //    so subsequent reclaim_v2_tables does NOT double-free pte4k or touch freed parent_addr.
        assert_eq!(unmap_range(&mut h4, pde3_4, va, PAGE_4K), NvStatus::OK);
        assert!(
            h4.inner.unresolved_detaches.is_empty(),
            "successful retry must retire unresolved detach record"
        );
        assert_eq!(
            h4.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == pte4k_4)
                .count(),
            1
        );
        assert_eq!(reclaim_v2_tables(&mut h4, pde3_4), NvStatus::OK);
        assert_eq!(
            h4.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == pte4k_4)
                .count(),
            1
        );

        // 8. Reclaim reserves recovery capacity before unlinking a child; cap=0 returns NO_MEMORY
        //    and leaves the child linked until capacity is restored.
        let mut h8 = MockV2Host::new();
        let pde3_8 = h8.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h8,
                pde3_8,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        h8.pending_free_cap = Some(0);
        assert_eq!(reclaim_v2_tables(&mut h8, pde3_8), status::NO_MEMORY);
        assert!(h8.translate(pde3_8, va).is_some());
        h8.pending_free_cap = None;
        assert_eq!(reclaim_v2_tables(&mut h8, pde3_8), NvStatus::OK);

        // 9. Still-linked directory recorded by failed publication that later gained descendants:
        //    reclaim_v2_tables must walk and free all descendants before freeing the directory.
        let mut h9 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_9 = h9.inner.alloc_pdb();
        let pde2_9 = h9.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        h9.inner.zero(pde2_9, PAGE_4K);
        // Leave pde2_9 linked at pde3_9 and recorded in unresolved_detaches.
        h9.fail_writes = std::vec![pde3_9 + 4, pde3_9];
        assert_eq!(
            publish_table_or_recover(
                &mut h9,
                pde3_9,
                pde3_9,
                0,
                ((pde2_9 >> 12) << 8) | 2,
                pde2_9,
                PAGE_4K,
            ),
            Err(NvStatus(0x65))
        );
        assert_eq!(h9.inner.unresolved_detaches.len(), 1);
        // Subsequent map follows pde2_9 and allocates PDE1, PDE0, PTE4K below it.
        assert_eq!(
            map_vram_range(
                &mut h9,
                pde3_9,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde1_9 = entry_phys(h9.inner.read64_phys(pde2_9 + ((va >> 38) & 0x1ff) * 8));
        let pde0_9 = entry_phys(h9.inner.read64_phys(pde1_9 + ((va >> 29) & 0x1ff) * 8));
        let pte4k_9 = entry_phys(h9.inner.read64_phys(pde0_9 + ((va >> 21) & 0xff) * 16 + 8));
        h9.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h9, pde3_9), NvStatus::OK);
        for expected_blk in [pte4k_9, pde0_9, pde1_9, pde2_9, pde3_9] {
            assert_eq!(
                h9.inner
                    .freed
                    .iter()
                    .filter(|&&(p, _)| p == expected_blk)
                    .count(),
                1,
                "descendant/ancestor {expected_blk:#x} must be freed exactly once"
            );
        }

        // 10. Above-64-GiB partial split-write mismatch (phys=0x10_0000_1000, low dword=0x102 ->
        //     visible addr=0x1000): if clearing fails, reclaim retains record without traversing
        //     0x1000; once I/O recovers, reclaim clears the corrupt entry and frees 0x10_0000_1000.
        let mut h10 = ScriptedWriteHost {
            inner: MockV2Host::new(),
            fail_writes: Vec::new(),
        };
        let pde3_10 = h10.inner.alloc_pdb();
        let high_pde2 = 0x10_0000_1000u64; // > 64 GiB (hi dword != 0)
        let high_entry = ((high_pde2 >> 12) << 8) | 2;
        h10.fail_writes = std::vec![pde3_10 + 4, pde3_10];
        assert_eq!(
            publish_table_or_recover(&mut h10, pde3_10, pde3_10, 0, high_entry, high_pde2, PAGE_4K),
            Err(NvStatus(0x65))
        );
        assert_eq!(entry_phys(h10.inner.read64_phys(pde3_10)), 0x1000);
        // Fail clearing pde3_10 during first reclaim -> must NOT traverse/free 0x1000 and must retain record.
        h10.fail_writes = std::vec![pde3_10];
        assert_eq!(reclaim_v2_tables(&mut h10, pde3_10), NvStatus(0x65));
        assert!(!h10.inner.freed.iter().any(|&(p, _)| p == 0x1000));
        assert_eq!(h10.inner.unresolved_detaches.len(), 1);
        // Retry once I/O recovers -> clears corrupt link, frees real high_pde2 (never 0x1000).
        assert_eq!(reclaim_v2_tables(&mut h10, pde3_10), NvStatus::OK);
        assert!(!h10.inner.freed.iter().any(|&(p, _)| p == 0x1000));
        assert_eq!(
            h10.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == high_pde2)
                .count(),
            1
        );
    }

    #[test]
    fn v2_corrupt_link_guard_parent_pin_and_lifo_shared_parent_reclaim() {
        struct LifoScriptedHost {
            inner: MockV2Host,
            fail_writes: Vec<u64>,
            fail_reads: Vec<u64>,
            arm_reads_on_write_fail: Vec<u64>,
            reads_seen: Vec<u64>,
            lifo_pop: bool,
        }
        impl LifoScriptedHost {
            fn new(lifo_pop: bool) -> Self {
                Self {
                    inner: MockV2Host::new(),
                    fail_writes: Vec::new(),
                    fail_reads: Vec::new(),
                    arm_reads_on_write_fail: Vec::new(),
                    reads_seen: Vec::new(),
                    lifo_pop,
                }
            }
        }
        impl V2TableHost for LifoScriptedHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.reads_seen.push(phys);
                self.inner.read32(phys)
            }
            fn try_read32(&mut self, phys: u64) -> Result<u32, NvStatus> {
                self.reads_seen.push(phys);
                if self.fail_reads.first() == Some(&phys) {
                    self.fail_reads.remove(0);
                    return Err(NvStatus(0x65));
                }
                Ok(self.inner.read32(phys))
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn try_write32(&mut self, phys: u64, val: u32) -> Result<(), NvStatus> {
                if self.fail_writes.first() == Some(&phys) {
                    self.fail_writes.remove(0);
                    self.fail_reads.append(&mut self.arm_reads_on_write_fail);
                    return Err(NvStatus(0x65));
                }
                self.inner.write32(phys, val);
                Ok(())
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn try_zero(&mut self, phys: u64, bytes: u64) -> Result<(), NvStatus> {
                self.inner.zero(phys, bytes);
                Ok(())
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner.reserve_deferred_table_frees(additional)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner.reserve_unresolved_detaches(additional)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                self.inner.record_unresolved_detach(record);
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                if self.lifo_pop {
                    self.inner
                        .unresolved_detaches
                        .iter()
                        .rev()
                        .filter(|r| r.pde3 == pde3 || pde3 == 0)
                        .nth(index)
                        .copied()
                } else {
                    self.inner.peek_unresolved_detach(pde3, index)
                }
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                if self.lifo_pop {
                    let pos = self.inner.unresolved_detaches.iter().rposition(|r| {
                        (r.pde3 == pde3 || pde3 == 0) && r.parent_addr == parent_addr
                    })?;
                    Some(self.inner.unresolved_detaches.remove(pos))
                } else {
                    self.inner
                        .pop_unresolved_detach_for_parent(pde3, parent_addr)
                }
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.inner.journal_clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.inner.journal_reserve_ptes(count)
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                self.inner.journal_push_pte(addr, old_val)
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.inner.journal_pop_pte()
            }
            fn journal_push_dma(&mut self, phys: u64) -> bool {
                self.inner.journal_push_dma(phys)
            }
            fn journal_get_dma(&self, index: usize) -> Option<u64> {
                self.inner.journal_get_dma(index)
            }
            fn set_map_unconfirmed(&mut self, unconfirmed: bool) {
                self.inner.set_map_unconfirmed(unconfirmed);
            }
        }

        let va = 0x2_0000_0000u64;

        // 1. Corrupt link guard: a failed two-part >64 GiB directory write leaves a mismatched
        //    link (0x1000 instead of 0x10_0000_1000). Ordinary traversal (prepare/map/unmap)
        //    must be refused with INVALID_STATE without touching 0x1000 until reclaim runs.
        let mut h1 = LifoScriptedHost::new(true);
        let pde3_1 = h1.inner.alloc_pdb();
        let high_pde2 = 0x10_0000_1000u64;
        let high_entry = ((high_pde2 >> 12) << 8) | 2;
        h1.fail_writes = std::vec![pde3_1 + 4, pde3_1];
        assert_eq!(
            publish_table_or_recover(&mut h1, pde3_1, pde3_1, 0, high_entry, high_pde2, PAGE_4K),
            Err(NvStatus(0x65))
        );
        assert!(h1.has_corrupt_unresolved_detach(pde3_1));
        h1.reads_seen.clear();
        assert_eq!(
            prepare_v2_tables(&mut h1, pde3_1, va, PAGE_4K),
            status::INVALID_STATE
        );
        assert_eq!(
            map_vram_range(
                &mut h1,
                pde3_1,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            status::INVALID_STATE
        );
        assert_eq!(
            map_sysmem_range(&mut h1, pde3_1, va, 0, 1, KIND_GENERIC_MEMORY, false, true,),
            status::INVALID_STATE
        );
        assert_eq!(
            unmap_range(&mut h1, pde3_1, va, PAGE_4K),
            status::INVALID_STATE
        );
        assert!(
            h1.reads_seen.is_empty(),
            "corrupt link guard must block traversal before any table reads: {:?}",
            h1.reads_seen
        );
        assert_eq!(reclaim_v2_tables(&mut h1, pde3_1), NvStatus::OK);
        assert!(!h1.reads_seen.iter().any(|&a| (0x1000..0x2000).contains(&a)));
        assert_eq!(
            h1.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == high_pde2)
                .count(),
            1
        );

        // 2a. Unresolved leaf detach with slot zeroed + readback failure (`Unknown`):
        //     ordinary retry must NOT free the containing PDE0; quiesced reclaim frees
        //     the leaf record first and then frees PDE0 + ancestors cleanly.
        let mut h2 = LifoScriptedHost::new(true);
        let pde3_2 = h2.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h2,
                pde3_2,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_2 = walk_pde0_existing(&mut h2, pde3_2, va).unwrap().unwrap();
        let slot_2 = pde0_2 + ((va >> 21) & 0xff) * 16;
        let pte4k_2 = entry_phys(h2.inner.read64_phys(slot_2 + 8));
        h2.inner.freed.clear();
        // Low dword of clearing slot_2 + 8 succeeds (zeroes link), high dword fails,
        // AND verification readback at slot_2 + 8 fails -> Unknown -> link_corrupt=true.
        h2.fail_writes = std::vec![slot_2 + 12];
        h2.arm_reads_on_write_fail = std::vec![slot_2 + 8];
        assert_eq!(unmap_range(&mut h2, pde3_2, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(h2.inner.read64_phys(slot_2 + 8), 0);
        assert_eq!(h2.inner.unresolved_detaches.len(), 1);
        assert!(h2.inner.unresolved_detaches[0].link_corrupt);
        // Retry must be refused and must NOT free PDE0 while the leaf record is outstanding.
        assert_eq!(
            unmap_range(&mut h2, pde3_2, va, PAGE_4K),
            status::INVALID_STATE
        );
        assert!(!h2.inner.freed.iter().any(|&(p, _)| p == pde0_2));
        // Quiesced reclaim reconciles the leaf record while PDE0 is still live, then frees PDE0.
        assert_eq!(reclaim_v2_tables(&mut h2, pde3_2), NvStatus::OK);
        for blk in [pte4k_2, pde0_2, pde3_2] {
            assert_eq!(
                h2.inner.freed.iter().filter(|&&(p, _)| p == blk).count(),
                1,
                "block {blk:#x} must be freed exactly once"
            );
        }

        // 2b. Even a non-corrupt unresolved record pointing inside an empty PDE0 pins PDE0
        //     during live unmap_range (`has_unresolved_detach_in_range`), and during LIFO
        //     reclaim_v2_tables a detached PDE0 popped before its child record is deferred
        //     until after the child record is reconciled.
        let mut h2b = LifoScriptedHost::new(true);
        let pde3_2b = h2b.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h2b,
                pde3_2b,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_2b = walk_pde0_existing(&mut h2b, pde3_2b, va).unwrap().unwrap();
        let slot_2b = pde0_2b + ((va >> 21) & 0xff) * 16;
        let orphan_leaf = h2b.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        // Record a non-corrupt unresolved leaf referencing another slot inside pde0_2b.
        h2b.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_2b,
            parent_addr: slot_2b + 24,
            expected_entry: ((orphan_leaf >> 12) << 8) | 2,
            phys: orphan_leaf,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h2b.inner.freed.clear();
        assert_eq!(unmap_range(&mut h2b, pde3_2b, va, PAGE_4K), NvStatus::OK);
        assert!(
            !h2b.inner.freed.iter().any(|&(p, _)| p == pde0_2b),
            "PDE0 must stay allocated while a child unresolved record references inside it"
        );
        assert_eq!(reclaim_v2_tables(&mut h2b, pde3_2b), NvStatus::OK);
        for blk in [orphan_leaf, pde0_2b, pde3_2b] {
            assert_eq!(
                h2b.inner.freed.iter().filter(|&&(p, _)| p == blk).count(),
                1
            );
        }

        // 3a. Two failed partial-unmap demotions of the same 2 MiB mapping with LIFO popping:
        //     the second demotion reuses the already-linked replacement PTE4K instead of
        //     leaking a second table, and reclaim frees every allocation once.
        let mut h3 = LifoScriptedHost::new(true);
        let pde3_3 = h3.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h3,
                pde3_3,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_3 = walk_pde0_existing(&mut h3, pde3_3, va).unwrap().unwrap();
        let slot_3 = pde0_3 + ((va >> 21) & 0xff) * 16;
        // First failed demotion: fail clearing big_entry hi dword, restore big_entry, fail unlink slot+8.
        h3.fail_writes = std::vec![slot_3 + 4, slot_3 + 8];
        assert_eq!(unmap_range(&mut h3, pde3_3, va, PAGE_4K), NvStatus(0x65));
        let pte4k_a = entry_phys(h3.inner.read64_phys(slot_3 + 8));
        // Second failed demotion on same 2 MiB slot.
        h3.fail_writes = std::vec![slot_3 + 4, slot_3 + 8];
        assert_eq!(unmap_range(&mut h3, pde3_3, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(
            entry_phys(h3.inner.read64_phys(slot_3 + 8)),
            pte4k_a,
            "second demotion must reuse existing replacement PTE4K"
        );
        assert_eq!(h3.inner.unresolved_detaches.len(), 1);
        h3.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h3, pde3_3), NvStatus::OK);
        for blk in [pte4k_a, pde0_3, pde3_3] {
            assert_eq!(h3.inner.freed.iter().filter(|&&(p, _)| p == blk).count(), 1);
        }

        // 3b. Direct LIFO shared-parent regression (two replacement tables A and B recorded
        //     at the same parent_addr with B still linked; LIFO pops B before A) AND
        //     directory-with-descendants variant (B is a PDE2 with PDE1/PDE0/PTE4K below it).
        let mut h4 = LifoScriptedHost::new(true);
        let pde3_4 = h4.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h4,
                pde3_4,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde2_b = entry_phys(h4.inner.read64_phys(pde3_4));
        let pde1_b = entry_phys(h4.inner.read64_phys(pde2_b + ((va >> 38) & 0x1ff) * 8));
        let pde0_b = entry_phys(h4.inner.read64_phys(pde1_b + ((va >> 29) & 0x1ff) * 8));
        let slot_4 = pde0_b + ((va >> 21) & 0xff) * 16;
        let pte4k_b = entry_phys(h4.inner.read64_phys(slot_4 + 8));
        let pde2_a = h4.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        let pte4k_a2 = h4.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        // Record A first, then B (currently linked), at both a directory parent (`pde3_4`)
        // and a leaf parent (`slot_4 + 8`). LIFO pops B first, then A!
        h4.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_4,
            parent_addr: pde3_4,
            expected_entry: ((pde2_a >> 12) << 8) | 2,
            phys: pde2_a,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h4.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_4,
            parent_addr: pde3_4,
            expected_entry: ((pde2_b >> 12) << 8) | 2,
            phys: pde2_b,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h4.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_4,
            parent_addr: slot_4 + 8,
            expected_entry: ((pte4k_a2 >> 12) << 8) | 2,
            phys: pte4k_a2,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h4.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_4,
            parent_addr: slot_4 + 8,
            expected_entry: ((pte4k_b >> 12) << 8) | 2,
            phys: pte4k_b,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h4.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h4, pde3_4), NvStatus::OK);
        for blk in [pte4k_a2, pte4k_b, pde0_b, pde1_b, pde2_a, pde2_b, pde3_4] {
            assert_eq!(
                h4.inner.freed.iter().filter(|&&(p, _)| p == blk).count(),
                1,
                "LIFO shared-parent reclaim must free {blk:#x} exactly once"
            );
        }
        assert!(h4.inner.unresolved_detaches.is_empty());
    }

    #[test]
    fn v2_append_only_host_slot_reuse_and_detached_container_child_reclaim() {
        // Configurable host supporting append-only unresolved recording, bounded
        // unresolved/deferred capacities, FIFO or LIFO popping, and fault injection.
        struct EdgeCaseHost {
            inner: MockV2Host,
            append_only: bool,
            lifo: bool,
            unresolved_cap: usize,
            deferred_cap: usize,
            fail_writes: std::vec::Vec<u64>,
            fail_reads: std::vec::Vec<u64>,
            arm_reads_on_write_fail: std::vec::Vec<u64>,
        }
        impl EdgeCaseHost {
            fn new() -> Self {
                Self {
                    inner: MockV2Host::new(),
                    append_only: false,
                    lifo: false,
                    unresolved_cap: usize::MAX,
                    deferred_cap: usize::MAX,
                    fail_writes: std::vec::Vec::new(),
                    fail_reads: std::vec::Vec::new(),
                    arm_reads_on_write_fail: std::vec::Vec::new(),
                }
            }
        }
        impl V2TableHost for EdgeCaseHost {
            fn read32(&mut self, phys: u64) -> u32 {
                self.inner.read32(phys)
            }
            fn write32(&mut self, phys: u64, val: u32) {
                self.inner.write32(phys, val);
            }
            fn zero(&mut self, phys: u64, bytes: u64) {
                self.inner.zero(phys, bytes);
            }
            fn try_read64(&mut self, phys: u64) -> Result<u64, NvStatus> {
                if self.fail_reads.contains(&phys) {
                    return Err(NvStatus(0x65));
                }
                self.inner.try_read64(phys)
            }
            fn try_write64(&mut self, phys: u64, val: u64) -> Result<(), NvStatus> {
                let lo_addr = phys;
                let hi_addr = phys + 4;
                if val == 0 {
                    if let Some(pos) = self.fail_writes.iter().position(|&a| a == lo_addr) {
                        self.fail_writes.remove(pos);
                        self.fail_reads.append(&mut self.arm_reads_on_write_fail);
                        return Err(NvStatus(0x65));
                    }
                }
                let prev = self.inner.read64_phys(phys);
                let partial = (prev & !0xffff_ffffu64) | (val & 0xffff_ffffu64);
                self.inner.try_write64(phys, partial)?;
                if val == 0 {
                    if let Some(pos) = self.fail_writes.iter().position(|&a| a == hi_addr) {
                        self.fail_writes.remove(pos);
                        self.fail_reads.append(&mut self.arm_reads_on_write_fail);
                        return Err(NvStatus(0x65));
                    }
                }
                self.inner.try_write64(phys, val)
            }
            fn try_zero(&mut self, base: u64, bytes: u64) -> Result<(), NvStatus> {
                self.inner.try_zero(base, bytes)
            }
            fn alloc_vram(&mut self, bytes: u64, align: u64) -> Option<u64> {
                self.inner.alloc_vram(bytes, align)
            }
            fn free_vram(&mut self, phys: u64, bytes: u64) {
                self.inner.free_vram(phys, bytes);
            }
            fn sysmem_dma(&mut self, page_index: u64) -> Option<u64> {
                self.inner.sysmem_dma(page_index)
            }
            fn flush_and_invalidate(&mut self, pde3: u64) -> NvStatus {
                self.inner.flush_and_invalidate(pde3)
            }
            fn reserve_deferred_table_frees(&mut self, additional: usize) -> bool {
                self.inner
                    .pending_frees
                    .len()
                    .checked_add(additional)
                    .is_some_and(|n| n <= self.deferred_cap)
            }
            fn defer_table_free(&mut self, pde3: u64, phys: u64, bytes: u64) {
                self.inner.defer_table_free(pde3, phys, bytes);
            }
            fn drain_deferred_table_frees(&mut self, pde3: u64) {
                self.inner.drain_deferred_table_frees(pde3);
            }
            fn reserve_unresolved_detaches(&mut self, additional: usize) -> bool {
                self.inner
                    .unresolved_detaches
                    .len()
                    .checked_add(additional)
                    .is_some_and(|n| n <= self.unresolved_cap)
            }
            fn record_unresolved_detach(&mut self, record: UnresolvedDetach) {
                let exists = !self.append_only
                    && self.inner.unresolved_detaches.iter().any(|r| {
                        r.pde3 == record.pde3
                            && r.parent_addr == record.parent_addr
                            && r.phys == record.phys
                    });
                if !exists {
                    assert!(
                        self.inner.unresolved_detaches.len() < self.unresolved_cap,
                        "record_unresolved_detach exceeded strict capacity {} (len={})",
                        self.unresolved_cap,
                        self.inner.unresolved_detaches.len(),
                    );
                }
                if self.append_only {
                    self.inner.unresolved_detaches.push(record);
                } else {
                    self.inner.record_unresolved_detach(record);
                }
            }
            fn peek_unresolved_detach(&self, pde3: u64, index: usize) -> Option<UnresolvedDetach> {
                if self.lifo {
                    self.inner
                        .unresolved_detaches
                        .iter()
                        .rev()
                        .filter(|r| r.pde3 == pde3)
                        .nth(index)
                        .copied()
                } else {
                    self.inner
                        .unresolved_detaches
                        .iter()
                        .filter(|r| r.pde3 == pde3)
                        .nth(index)
                        .copied()
                }
            }
            fn pop_unresolved_detach_for_parent(
                &mut self,
                pde3: u64,
                parent_addr: u64,
            ) -> Option<UnresolvedDetach> {
                let idx = if self.lifo {
                    self.inner
                        .unresolved_detaches
                        .iter()
                        .rposition(|r| r.pde3 == pde3 && r.parent_addr == parent_addr)
                } else {
                    self.inner
                        .unresolved_detaches
                        .iter()
                        .position(|r| r.pde3 == pde3 && r.parent_addr == parent_addr)
                };
                idx.map(|i| self.inner.unresolved_detaches.remove(i))
            }
            fn retire_unresolved_detach(&mut self, pde3: u64, parent_addr: u64, phys: u64) {
                self.inner.retire_unresolved_detach(pde3, parent_addr, phys);
            }
            fn has_corrupt_unresolved_detach(&self, pde3: u64) -> bool {
                self.inner.has_corrupt_unresolved_detach(pde3)
            }
            fn has_unresolved_detach_in_range(&self, pde3: u64, base: u64, bytes: u64) -> bool {
                self.inner.has_unresolved_detach_in_range(pde3, base, bytes)
            }
            fn journal_clear(&mut self) {
                self.inner.journal_clear();
            }
            fn journal_reserve_ptes(&mut self, count: usize) -> bool {
                self.inner.journal_reserve_ptes(count)
            }
            fn journal_push_pte(&mut self, addr: u64, old_val: u64) -> bool {
                self.inner.journal_push_pte(addr, old_val)
            }
            fn journal_pop_pte(&mut self) -> Option<(u64, u64)> {
                self.inner.journal_pop_pte()
            }
            fn journal_push_dma(&mut self, phys: u64) -> bool {
                self.inner.journal_push_dma(phys)
            }
            fn journal_get_dma(&self, index: usize) -> Option<u64> {
                self.inner.journal_get_dma(index)
            }
            fn set_map_unconfirmed(&mut self, unconfirmed: bool) {
                self.inner.set_map_unconfirmed(unconfirmed);
            }
        }

        let va = 0x0002_0000_0000u64;

        // 1. Append-only host: repeated failed partial unmaps must NOT queue duplicate
        //    unresolved records for the reused PTE4K, and reclaim must free it once.
        let mut h1 = EdgeCaseHost::new();
        h1.append_only = true;
        let pde3_1 = h1.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h1,
                pde3_1,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_1 = walk_pde0_existing(&mut h1, pde3_1, va).unwrap().unwrap();
        let slot_1 = pde0_1 + ((va >> 21) & 0xff) * 16;
        h1.fail_writes = std::vec![slot_1 + 4, slot_1 + 8];
        assert_eq!(unmap_range(&mut h1, pde3_1, va, PAGE_4K), NvStatus(0x65));
        let pte4k_1 = entry_phys(h1.inner.read64_phys(slot_1 + 8));
        h1.fail_writes = std::vec![slot_1 + 4, slot_1 + 8];
        assert_eq!(unmap_range(&mut h1, pde3_1, va, PAGE_4K), NvStatus(0x65));
        h1.fail_writes = std::vec![slot_1 + 4, slot_1 + 8];
        assert_eq!(unmap_range(&mut h1, pde3_1, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(h1.inner.unresolved_detaches.len(), 1);
        h1.fail_writes.clear();
        h1.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h1, pde3_1), NvStatus::OK);
        assert_eq!(
            h1.inner
                .freed
                .iter()
                .filter(|&&(p, _)| p == pte4k_1)
                .count(),
            1
        );

        // 2. Single recovery slot (`unresolved_cap == 1`): failed partial unmap fills the
        //    only slot; after I/O recovers, retrying the same partial unmap reuses its
        //    own slot and succeeds instead of returning NO_MEMORY.
        let mut h2 = EdgeCaseHost::new();
        h2.unresolved_cap = 1;
        let pde3_2 = h2.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h2,
                pde3_2,
                va,
                0x0400_0000,
                PAGE_2M,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_2 = walk_pde0_existing(&mut h2, pde3_2, va).unwrap().unwrap();
        let slot_2 = pde0_2 + ((va >> 21) & 0xff) * 16;
        h2.fail_writes = std::vec![slot_2 + 4, slot_2 + 8];
        assert_eq!(unmap_range(&mut h2, pde3_2, va, PAGE_4K), NvStatus(0x65));
        assert_eq!(h2.inner.unresolved_detaches.len(), 1);
        h2.fail_writes.clear();
        assert_eq!(unmap_range(&mut h2, pde3_2, va, PAGE_4K), NvStatus::OK);
        assert!(h2.inner.unresolved_detaches.is_empty());
        assert_eq!(reclaim_v2_tables(&mut h2, pde3_2), NvStatus::OK);

        // 3. Detached PDE0 (PDE1 slot unlinked) with a child PTE4K record whose slot inside
        //    PDE0 still links PTE4K:
        //    (a) When reading the child slot fails during reclaim, a live map + drain on the
        //        same root must NOT free the detached PDE0 while the child record is pending.
        //    (b) Even with deferred-free capacity == 0 (full) and in BOTH pop orders
        //        (PDE0-before-PTE4K and PTE4K-before-PDE0), reclaim must free PTE4K BEFORE
        //        PDE0 and return OK without leaking PTE4K or stalling.
        for pop_pde0_first in [true, false] {
            let mut h3 = EdgeCaseHost::new();
            let pde3_3 = h3.inner.alloc_pdb();
            assert_eq!(
                map_vram_range(
                    &mut h3,
                    pde3_3,
                    va,
                    0x0400_0000,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            let pde2_3 = entry_phys(h3.inner.read64_phys(pde3_3));
            let pde1_3 = entry_phys(h3.inner.read64_phys(pde2_3 + ((va >> 38) & 0x1ff) * 8));
            let pde1_slot_3 = pde1_3 + ((va >> 29) & 0x1ff) * 8;
            let pde0_entry_3 = h3.inner.read64_phys(pde1_slot_3);
            let pde0_3 = entry_phys(pde0_entry_3);
            let slot_3 = pde0_3 + ((va >> 21) & 0xff) * 16;
            let pte4k_entry_3 = h3.inner.read64_phys(slot_3 + 8);
            let pte4k_3 = entry_phys(pte4k_entry_3);
            // Detach PDE0 from PDE1 while leaving slot_3 + 8 inside PDE0 still linking PTE4K.
            h3.inner.try_write64(pde1_slot_3, 0).unwrap();

            let pde0_rec = UnresolvedDetach {
                pde3: pde3_3,
                parent_addr: pde1_slot_3,
                expected_entry: pde0_entry_3,
                phys: pde0_3,
                bytes: 0x2000,
                link_corrupt: false,
            };
            let child_rec = UnresolvedDetach {
                pde3: pde3_3,
                parent_addr: slot_3 + 8,
                expected_entry: pte4k_entry_3,
                phys: pte4k_3,
                bytes: PAGE_4K,
                link_corrupt: false,
            };
            if pop_pde0_first {
                h3.record_unresolved_detach(pde0_rec);
                h3.record_unresolved_detach(child_rec);
            } else {
                h3.record_unresolved_detach(child_rec);
                h3.record_unresolved_detach(pde0_rec);
            }

            // (a) Fail reading child slot during reclaim -> PDE0 stays allocated even if
            //     a live map drains deferred frees on the same root.
            h3.fail_reads = std::vec![slot_3 + 8];
            h3.inner.freed.clear();
            assert_eq!(reclaim_v2_tables(&mut h3, pde3_3), NvStatus(0x65));
            assert!(!h3.inner.freed.iter().any(|&(p, _)| p == pde0_3));
            // Simulate a live map_vram on a disjoint VA that succeeds and calls
            // `drain_deferred_table_frees(pde3_3)`.
            let other_va = va + (1u64 << 30);
            assert_eq!(
                map_vram_range(
                    &mut h3,
                    pde3_3,
                    other_va,
                    0x0800_0000,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            assert!(
                !h3.inner.freed.iter().any(|&(p, _)| p == pde0_3),
                "live map drain must never free detached PDE0 while child record is pending"
            );

            // (b) Now recover I/O and fill deferred_cap to 0 remaining slots: reclaim must
            //     still succeed and free PTE4K before PDE0 (never leaking PTE4K or stalling).
            h3.fail_reads.clear();
            h3.deferred_cap = h3.inner.pending_frees.len();
            h3.inner.freed.clear();
            assert_eq!(reclaim_v2_tables(&mut h3, pde3_3), NvStatus::OK);
            let pte4k_pos = h3
                .inner
                .freed
                .iter()
                .position(|&(p, _)| p == pte4k_3)
                .expect("child PTE4K inside detached PDE0 must be freed");
            let pde0_pos = h3
                .inner
                .freed
                .iter()
                .position(|&(p, _)| p == pde0_3)
                .expect("detached PDE0 must be freed");
            assert!(
                pte4k_pos < pde0_pos,
                "child PTE4K must be freed before its detached PDE0 container (pop_pde0_first={pop_pde0_first})"
            );
            for blk in [pte4k_3, pde0_3, pde3_3] {
                assert_eq!(h3.inner.freed.iter().filter(|&&(p, _)| p == blk).count(), 1);
            }
            assert!(h3.inner.unresolved_detaches.is_empty());
        }

        // 4. One-slot host enforcing capacity ON INSERTION:
        //    When exact-linked record A occupies the single recovery slot, reclaim must
        //    keep A's host slot reserved, refuse to unlink earlier table B without
        //    separate capacity, retire & free A (freeing the slot), and then safely
        //    record B on retry when B's high-dword clear + readback both fail.
        let mut h4 = EdgeCaseHost::new();
        let pde3_4 = h4.inner.alloc_pdb();
        let va_b = va;
        let va_a = va + PAGE_2M;
        assert_eq!(
            map_vram_range(
                &mut h4,
                pde3_4,
                va_b,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        assert_eq!(
            map_vram_range(
                &mut h4,
                pde3_4,
                va_a,
                0x0420_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde0_4 = walk_pde0_existing(&mut h4, pde3_4, va_b).unwrap().unwrap();
        let slot_b = pde0_4 + ((va_b >> 21) & 0xff) * 16 + 8;
        let slot_a = pde0_4 + ((va_a >> 21) & 0xff) * 16 + 8;
        let entry_b = h4.inner.read64_phys(slot_b);
        let entry_a = h4.inner.read64_phys(slot_a);
        let pte4k_b = entry_phys(entry_b);
        let pte4k_a = entry_phys(entry_a);
        h4.unresolved_cap = 1;
        h4.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_4,
            parent_addr: slot_a,
            expected_entry: entry_a,
            phys: pte4k_a,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        // First reclaim: B is NOT unlinked (no free recovery slot while A holds slot 1/1),
        // while A reuses its own slot, is unlinked + freed, and releases slot 1/1.
        h4.fail_writes = std::vec![slot_b + 4];
        h4.arm_reads_on_write_fail = std::vec![slot_b];
        h4.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h4, pde3_4), status::NO_MEMORY);
        assert!(
            h4.inner.freed.contains(&(pte4k_a, PAGE_4K)),
            "record A must be retired and freed using its own reserved slot"
        );
        assert!(
            !h4.inner.freed.contains(&(pte4k_b, PAGE_4K)),
            "table B must stay linked when no separate recovery slot is free"
        );
        assert_eq!(h4.inner.read64_phys(slot_b), entry_b);
        assert!(h4.inner.unresolved_detaches.is_empty());

        // Second reclaim: slot 1/1 is now free; tree-walk read of `slot_b` succeeds, then
        // B's high-dword clear fails AND triggers a readback fault (`Unknown`), so reclaim
        // must keep B allocated and store B's recovery record in the single slot.
        assert_eq!(reclaim_v2_tables(&mut h4, pde3_4), NvStatus(0x65));
        assert!(
            !h4.inner.freed.contains(&(pte4k_b, PAGE_4K)),
            "Unknown unlink outcome must keep B allocated until readback confirms detach"
        );
        assert_eq!(h4.inner.unresolved_detaches.len(), 1);
        assert_eq!(h4.inner.unresolved_detaches[0].parent_addr, slot_b);
        assert_eq!(h4.inner.unresolved_detaches[0].phys, pte4k_b);
        assert!(h4.inner.unresolved_detaches[0].link_corrupt);
        // Third reclaim after faults clear reconciles B's record and frees B + root cleanly.
        h4.fail_reads.clear();
        h4.fail_writes.clear();
        assert_eq!(reclaim_v2_tables(&mut h4, pde3_4), NvStatus::OK);
        for blk in [pte4k_a, pte4k_b, pde3_4] {
            assert_eq!(h4.inner.freed.iter().filter(|&&(p, _)| p == blk).count(), 1);
        }
        assert!(h4.inner.unresolved_detaches.is_empty());

        // 5. Ten (> 8) matched_live unresolved records on one root with tight capacity 10:
        //    reclaim must retire and free all 10 leaf tables and the root on the first call
        //    without any fixed local staging cap returning NO_MEMORY.
        let mut h5 = EdgeCaseHost::new();
        let pde3_5 = h5.inner.alloc_pdb();
        let mut leaves = std::vec::Vec::new();
        for k in 0..10u64 {
            let va_k = va + k * PAGE_2M;
            assert_eq!(
                map_vram_range(
                    &mut h5,
                    pde3_5,
                    va_k,
                    0x0400_0000 + k * PAGE_2M,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            let pde0_k = walk_pde0_existing(&mut h5, pde3_5, va_k).unwrap().unwrap();
            let slot_k = pde0_k + ((va_k >> 21) & 0xff) * 16 + 8;
            let entry_k = h5.inner.read64_phys(slot_k);
            let leaf_k = entry_phys(entry_k);
            leaves.push((slot_k, entry_k, leaf_k));
        }
        h5.unresolved_cap = 10;
        for &(slot_k, entry_k, leaf_k) in &leaves {
            h5.record_unresolved_detach(UnresolvedDetach {
                pde3: pde3_5,
                parent_addr: slot_k,
                expected_entry: entry_k,
                phys: leaf_k,
                bytes: PAGE_4K,
                link_corrupt: false,
            });
        }
        h5.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h5, pde3_5), NvStatus::OK);
        for &(_, _, leaf_k) in &leaves {
            assert_eq!(
                h5.inner.freed.iter().filter(|&&(p, _)| p == leaf_k).count(),
                1
            );
        }
        assert_eq!(
            h5.inner.freed.iter().filter(|&&(p, _)| p == pde3_5).count(),
            1
        );
        assert!(h5.inner.unresolved_detaches.is_empty());

        // 6. Full 5-level detached chain (PDE3 -> PDE2 -> PDE1 -> PDE0 -> PTE4K):
        //    depth limit must admit PTE4K leaf (child level 3) in both top-down and
        //    bottom-up record orders, and still reject any deeper (level 4+) synthetic child.
        for top_down in [true, false] {
            let mut h6 = EdgeCaseHost::new();
            let pde3_6 = h6.inner.alloc_pdb();
            assert_eq!(
                map_vram_range(
                    &mut h6,
                    pde3_6,
                    va,
                    0x0400_0000,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            let pde3_slot = pde3_6 + ((va >> 47) & 0x3) * 8;
            let e3 = h6.inner.read64_phys(pde3_slot);
            let pde2_6 = entry_phys(e3);
            let pde2_slot = pde2_6 + ((va >> 38) & 0x1ff) * 8;
            let e2 = h6.inner.read64_phys(pde2_slot);
            let pde1_6 = entry_phys(e2);
            let pde1_slot = pde1_6 + ((va >> 29) & 0x1ff) * 8;
            let e1 = h6.inner.read64_phys(pde1_slot);
            let pde0_6 = entry_phys(e1);
            let pde0_slot = pde0_6 + ((va >> 21) & 0xff) * 16 + 8;
            let e0 = h6.inner.read64_phys(pde0_slot);
            let pte4k_6 = entry_phys(e0);
            // Detach PDE2 from PDE3 while leaving PDE2 -> PDE1 -> PDE0 -> PTE4K linked.
            h6.inner.try_write64(pde3_slot, 0).unwrap();
            let chain = [
                UnresolvedDetach {
                    pde3: pde3_6,
                    parent_addr: pde3_slot,
                    expected_entry: e3,
                    phys: pde2_6,
                    bytes: PAGE_4K,
                    link_corrupt: false,
                },
                UnresolvedDetach {
                    pde3: pde3_6,
                    parent_addr: pde2_slot,
                    expected_entry: e2,
                    phys: pde1_6,
                    bytes: PAGE_4K,
                    link_corrupt: false,
                },
                UnresolvedDetach {
                    pde3: pde3_6,
                    parent_addr: pde1_slot,
                    expected_entry: e1,
                    phys: pde0_6,
                    bytes: 0x2000,
                    link_corrupt: false,
                },
                UnresolvedDetach {
                    pde3: pde3_6,
                    parent_addr: pde0_slot,
                    expected_entry: e0,
                    phys: pte4k_6,
                    bytes: PAGE_4K,
                    link_corrupt: false,
                },
            ];
            if top_down {
                for r in chain {
                    h6.record_unresolved_detach(r);
                }
            } else {
                for r in chain.into_iter().rev() {
                    h6.record_unresolved_detach(r);
                }
            }
            h6.inner.freed.clear();
            assert_eq!(reclaim_v2_tables(&mut h6, pde3_6), NvStatus::OK);
            let pos = |addr: u64| {
                h6.inner
                    .freed
                    .iter()
                    .position(|&(p, _)| p == addr)
                    .expect("table in detached 5-level chain must be freed")
            };
            assert!(pos(pte4k_6) < pos(pde0_6));
            assert!(pos(pde0_6) < pos(pde1_6));
            assert!(pos(pde1_6) < pos(pde2_6));
            assert!(pos(pde2_6) < pos(pde3_6));
            assert!(h6.inner.unresolved_detaches.is_empty());
        }

        // Verify the recursion-depth guard (`depth >= MAX_RECLAIM_CHILD_LEVELS`) when
        // descending top-down from a detached PDE2 through PDE1 -> PDE0 -> PTE4K into
        // a synthetic 5th-level child below PTE4K (this specifically bounds recursive
        // detached-container descent rather than order-independent record validation).
        let mut h7 = EdgeCaseHost::new();
        let pde3_7 = h7.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h7,
                pde3_7,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde3_slot = pde3_7 + ((va >> 47) & 0x3) * 8;
        let e3 = h7.inner.read64_phys(pde3_slot);
        let pde2_7 = entry_phys(e3);
        let pde2_slot = pde2_7 + ((va >> 38) & 0x1ff) * 8;
        let e2 = h7.inner.read64_phys(pde2_slot);
        let pde1_7 = entry_phys(e2);
        let pde1_slot = pde1_7 + ((va >> 29) & 0x1ff) * 8;
        let e1 = h7.inner.read64_phys(pde1_slot);
        let pde0_7 = entry_phys(e1);
        let pde0_slot = pde0_7 + ((va >> 21) & 0xff) * 16 + 8;
        let e0 = h7.inner.read64_phys(pde0_slot);
        let pte4k_7 = entry_phys(e0);
        let bogus_child = h7.inner.alloc_vram(PAGE_4K, PAGE_4K).unwrap();
        h7.inner.try_write64(pde3_slot, 0).unwrap();
        for r in [
            UnresolvedDetach {
                pde3: pde3_7,
                parent_addr: pde3_slot,
                expected_entry: e3,
                phys: pde2_7,
                bytes: PAGE_4K,
                link_corrupt: false,
            },
            UnresolvedDetach {
                pde3: pde3_7,
                parent_addr: pde2_slot,
                expected_entry: e2,
                phys: pde1_7,
                bytes: PAGE_4K,
                link_corrupt: false,
            },
            UnresolvedDetach {
                pde3: pde3_7,
                parent_addr: pde1_slot,
                expected_entry: e1,
                phys: pde0_7,
                bytes: 0x2000,
                link_corrupt: false,
            },
            UnresolvedDetach {
                pde3: pde3_7,
                parent_addr: pde0_slot,
                expected_entry: e0,
                phys: pte4k_7,
                bytes: PAGE_4K,
                link_corrupt: false,
            },
            UnresolvedDetach {
                pde3: pde3_7,
                parent_addr: pte4k_7,
                expected_entry: 0,
                phys: bogus_child,
                bytes: PAGE_4K,
                link_corrupt: false,
            },
        ] {
            h7.record_unresolved_detach(r);
        }
        h7.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h7, pde3_7), status::INVALID_STATE);
        assert!(!h7.inner.freed.iter().any(|&(p, _)| p == pte4k_7));

        // 7. Two-slot host shared across two roots A and B:
        //    Root A holds an exact PDE2 ancestor record plus live descendants (PDE1/PDE0/PTE4K),
        //    and root B holds the second slot (2/2 capacity). Reclaiming root A must retire its
        //    verified exact PDE2 ancestor record before descending so A can unlink its leaf and
        //    complete cleanly (`OK`) while root B remains active and keeps its recovery slot.
        let mut h8 = EdgeCaseHost::new();
        let pde3_a = h8.inner.alloc_pdb();
        let pde3_b = h8.inner.alloc_pdb();
        assert_eq!(
            map_vram_range(
                &mut h8,
                pde3_a,
                va,
                0x0400_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        assert_eq!(
            map_vram_range(
                &mut h8,
                pde3_b,
                va,
                0x0800_0000,
                PAGE_4K,
                KIND_GENERIC_MEMORY,
                false,
                false,
            ),
            NvStatus::OK
        );
        let pde3_a_slot = pde3_a + ((va >> 47) & 0x3) * 8;
        let e3_a = h8.inner.read64_phys(pde3_a_slot);
        let pde2_a = entry_phys(e3_a);
        let pde3_b_slot = pde3_b + ((va >> 47) & 0x3) * 8;
        let e3_b = h8.inner.read64_phys(pde3_b_slot);
        let pde2_b = entry_phys(e3_b);
        h8.unresolved_cap = 2;
        h8.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_a,
            parent_addr: pde3_a_slot,
            expected_entry: e3_a,
            phys: pde2_a,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h8.record_unresolved_detach(UnresolvedDetach {
            pde3: pde3_b,
            parent_addr: pde3_b_slot,
            expected_entry: e3_b,
            phys: pde2_b,
            bytes: PAGE_4K,
            link_corrupt: false,
        });
        h8.inner.freed.clear();
        assert_eq!(reclaim_v2_tables(&mut h8, pde3_a), NvStatus::OK);
        assert!(h8.inner.freed.contains(&(pde2_a, PAGE_4K)));
        assert!(h8.inner.freed.contains(&(pde3_a, PAGE_4K)));
        // Root B's recovery record must remain intact and unaffected.
        assert_eq!(h8.inner.unresolved_detaches.len(), 1);
        assert_eq!(h8.inner.unresolved_detaches[0].pde3, pde3_b);
        assert_eq!(reclaim_v2_tables(&mut h8, pde3_b), NvStatus::OK);
        assert!(h8.inner.unresolved_detaches.is_empty());

        // 8. Two-root interrupted teardown regression:
        //    (a) On a 1-slot host where root A holds the sole slot via an exact PDE2 record,
        //        a PDE2 read fault interrupts A's teardown. A must restore its PDE2 record into
        //        the slot before returning so root B cannot steal it; once the read fault clears,
        //        A retries, lets descendants borrow the slot during descent, and completes OK.
        //    (b) On a 2-slot host where root A holds slot 1, a PDE2 read fault interrupts A, and
        //        root B then takes slot 2 (filling 2/2 capacity), A's retry must still complete
        //        OK without waiting for B to retire its record.
        for cap in [1usize, 2usize] {
            let mut h9 = EdgeCaseHost::new();
            let pde3_a9 = h9.inner.alloc_pdb();
            let pde3_b9 = h9.inner.alloc_pdb();
            assert_eq!(
                map_vram_range(
                    &mut h9,
                    pde3_a9,
                    va,
                    0x0400_0000,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            assert_eq!(
                map_vram_range(
                    &mut h9,
                    pde3_b9,
                    va,
                    0x0800_0000,
                    PAGE_4K,
                    KIND_GENERIC_MEMORY,
                    false,
                    false,
                ),
                NvStatus::OK
            );
            let pde3_a9_slot = pde3_a9 + ((va >> 47) & 0x3) * 8;
            let e3_a9 = h9.inner.read64_phys(pde3_a9_slot);
            let pde2_a9 = entry_phys(e3_a9);
            let pde2_a9_slot = pde2_a9 + ((va >> 38) & 0x1ff) * 8;
            let pde3_b9_slot = pde3_b9 + ((va >> 47) & 0x3) * 8;
            let e3_b9 = h9.inner.read64_phys(pde3_b9_slot);
            let pde2_b9 = entry_phys(e3_b9);

            h9.unresolved_cap = cap;
            h9.record_unresolved_detach(UnresolvedDetach {
                pde3: pde3_a9,
                parent_addr: pde3_a9_slot,
                expected_entry: e3_a9,
                phys: pde2_a9,
                bytes: PAGE_4K,
                link_corrupt: false,
            });
            // Inject a read fault on A's PDE2 entry so teardown is interrupted before unlink.
            h9.fail_reads = std::vec![pde2_a9_slot];
            h9.inner.freed.clear();
            assert_eq!(reclaim_v2_tables(&mut h9, pde3_a9), NvStatus(0x65));
            // A must still hold its PDE2 record after the interrupted walk.
            assert_eq!(h9.inner.unresolved_detaches.len(), 1);
            assert_eq!(h9.inner.unresolved_detaches[0].pde3, pde3_a9);
            assert_eq!(h9.inner.unresolved_detaches[0].phys, pde2_a9);

            // Root B now attempts to claim a recovery slot.
            if cap == 1 {
                assert!(
                    !h9.reserve_unresolved_detaches(1),
                    "1-slot host must keep root A's slot reserved after interrupted descent"
                );
            } else {
                assert!(h9.reserve_unresolved_detaches(1));
                h9.record_unresolved_detach(UnresolvedDetach {
                    pde3: pde3_b9,
                    parent_addr: pde3_b9_slot,
                    expected_entry: e3_b9,
                    phys: pde2_b9,
                    bytes: PAGE_4K,
                    link_corrupt: false,
                });
                assert!(!h9.reserve_unresolved_detaches(1));
            }

            // Clear the read fault: root A must complete teardown cleanly on retry
            // without waiting for root B to retire its slot.
            h9.fail_reads.clear();
            assert_eq!(reclaim_v2_tables(&mut h9, pde3_a9), NvStatus::OK);
            assert!(h9.inner.freed.contains(&(pde2_a9, PAGE_4K)));
            assert!(h9.inner.freed.contains(&(pde3_a9, PAGE_4K)));
            if cap == 2 {
                assert_eq!(h9.inner.unresolved_detaches.len(), 1);
                assert_eq!(h9.inner.unresolved_detaches[0].pde3, pde3_b9);
            }
            assert_eq!(reclaim_v2_tables(&mut h9, pde3_b9), NvStatus::OK);
            assert!(h9.inner.unresolved_detaches.is_empty());
        }
    }
}
