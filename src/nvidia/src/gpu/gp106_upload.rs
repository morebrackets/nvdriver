//! GP106 owned, unbound ACR framebuffer transfers through PRAMIN.
//! The copy primitive is the original 039507/039508 framebuffer branch.
//! PDB binding, TLB invalidation and Falcon consumption are later operations.
use super::{gp106_acr::WprRegion, registers::RegisterIo};
use crate::mmu::{
    gp106_sec2::{Mapping, PAGES, STORAGE_BYTES},
    pramin,
};
use nv_rs_abi::NvStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Buffer,
    Region,
    Overlap,
    Window(pramin::Error),
}
impl From<pramin::Error> for Error {
    fn from(value: pramin::Error) -> Self {
        Self::Window(value)
    }
}
pub struct Images<'a> {
    pub hs: &'a [u8],
    /// Full allocation-sized CPU shadow-copy buffer; only logical_bytes are
    /// initially composed. The padding is read from primary, never invented.
    pub wpr: &'a mut [u8],
    pub logical_bytes: u32,
    pub pages: &'a [u8],
}
struct Bus<'a, R>(&'a mut R);
impl<R: RegisterIo> pramin::Registers for Bus<'_, R> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.0.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.0.write32(offset, value)
    }
}

/// Restore the shared window after a failed transfer. Allocation ownership is
/// unchanged; a failed restoration remains recorded in the window for retry.
pub fn recover<R: RegisterIo>(io: &mut R, window: &mut pramin::Window) -> Result<(), Error> {
    window.recover(&mut Bus(io)).map_err(Error::Window)
}

/// Caller holds the physical PF's register lease and all allocation tokens.
/// No engine may reference these allocations. Retry restores an interrupted
/// PRAMIN window before repeating the complete transfer; failed work stays owned.
pub fn upload<R: RegisterIo>(
    io: &mut R,
    window: &mut pramin::Window,
    mapping: &Mapping,
    region: WprRegion,
    images: Images<'_>,
) -> Result<(), Error> {
    let (primary_end, shadow_end) = region.ends().map_err(|_| Error::Region)?;
    let logical = images.logical_bytes as usize;
    if logical == 0
        || logical & 3 != 0
        || logical > region.bytes as usize
        || images.wpr.len() != region.bytes as usize
        || images.pages.len() != STORAGE_BYTES
        || images.hs.len() != mapping.image_bytes() as usize
        || images.hs.len() & 3 != 0
    {
        return Err(Error::Buffer);
    }
    for (start, bytes) in core::iter::once((
        mapping.image(),
        u64::from(mapping.image_bytes()).div_ceil(4096) * 4096,
    ))
    .chain((0..PAGES).map(|i| (mapping.address(i), 4096)))
    {
        let end = start + bytes; // Mapping constructor already bounded every footprint.
        if start < primary_end && region.primary < end || start < shadow_end && region.shadow < end
        {
            return Err(Error::Overlap);
        }
    }
    let mut io = Bus(io);
    if window.recovery_required() {
        window.recover(&mut io)?;
    }
    let raw = pramin::Registers::read32(&mut io, 0x1700).map_err(pramin::Error::Register)?;
    window.observe_window(raw)?;
    window.write(&mut io, region.primary, &images.wpr[..logical])?;
    // 016753 CPU branch: read primary allocation, then write the same bytes to
    // shadow. Preserve the allocation's tail beyond the logical WPR image.
    window.read(&mut io, region.primary, images.wpr)?;
    window.write(&mut io, region.shadow, images.wpr)?;
    window.write(&mut io, mapping.image(), images.hs)?;
    for index in 0..PAGES {
        window.write(
            &mut io,
            mapping.address(index),
            &images.pages[index * 4096..(index + 1) * 4096],
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "gp106_upload_tests.rs"]
mod tests;
