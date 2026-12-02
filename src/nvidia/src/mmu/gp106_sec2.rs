//! Unpublished GP106 SEC2 address space for one contiguous HS image.
//! The original Falcon space is [0x1000, 0x20000fff]. Only its first mapping,
//! fitting one 4 KiB PTE table, is supported. CPU preparation installs no PDB,
//! invalidates no TLB and grants no DMA, authentication or engine-ready state.
use super::{ramin, Aperture, Architecture, Protection, Pte, K4};
use crate::gpu::nvdec_hs_run::Layout;

pub const VA: u64 = 0x1000;
pub const LIMIT: u64 = 0x2000_0fff;
pub const PAGES: usize = 6; // instance, root, PD2, PD1, dual PD0, PT
pub const STORAGE_BYTES: usize = PAGES * K4 as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Address,
    Overlap,
    Image,
    Buffer,
}

/// Device-visible framebuffer addresses, supplied by the same bootstrap owner.
/// No CPU pointer is interpreted as a DMA address.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    addresses: [u64; PAGES],
    image: u64,
    image_bytes: u32,
}
fn end(address: u64, bytes: u64) -> Result<u64, Error> {
    if address & (K4 - 1) != 0 {
        return Err(Error::Address);
    }
    address
        .checked_add(bytes)
        .filter(|&e| e <= 1 << 37)
        .ok_or(Error::Address)
}
impl Mapping {
    pub fn new(addresses: [u64; PAGES], image: u64, image_bytes: u32) -> Result<Self, Error> {
        let bytes = u64::from(image_bytes)
            .checked_add(K4 - 1)
            .ok_or(Error::Image)?
            & !(K4 - 1);
        if bytes == 0 || VA + bytes > 0x20_0000 {
            return Err(Error::Image);
        }
        let image_end = end(image, bytes)?;
        for (i, &address) in addresses.iter().enumerate() {
            let page_end = end(address, K4)?;
            if address < image_end && image < page_end {
                return Err(Error::Overlap);
            }
            if addresses[..i].contains(&address) {
                return Err(Error::Overlap);
            }
        }
        Ok(Self {
            addresses,
            image,
            image_bytes,
        })
    }
    pub const fn address(&self, index: usize) -> u64 {
        self.addresses[index]
    }
    pub const fn image(&self) -> u64 {
        self.image
    }
    pub const fn image_bytes(&self) -> u32 {
        self.image_bytes
    }
    /// _nv040832rm: VA limit, PDB high, PDB low. The base HAL is
    /// _nv040837rm on GP106; it has neither GV100 ATS nor subcontexts.
    /// _nv013512rm: the three single directories and dual small-table entry.
    /// PTEs reuse the Pascal ordinary uncompressed format implementation.
    pub fn prepare(&self, storage: &mut [u8]) -> Result<(), Error> {
        let storage = storage.get_mut(..STORAGE_BYTES).ok_or(Error::Buffer)?;
        for byte in storage.iter_mut() {
            *byte = core::hint::black_box(0);
        }
        put64(storage, 0x208, LIMIT);
        let pdb = ramin::encode_pdb(
            Some(ramin::RootDescriptor {
                dma_address: self.addresses[1],
                aperture: ramin::Aperture::Video,
                volatile: false,
            }),
            ramin::Target::Base,
            false,
            ramin::BaseFeatures {
                version2: true,
                big_page_64k: true,
            },
        )
        .map_err(|_| Error::Address)?;
        pdb.apply_unpublished(&mut storage[..K4 as usize])
            .map_err(|_| Error::Buffer)?;
        for parent in 1..=4 {
            let offset = parent * K4 as usize + if parent == 4 { 8 } else { 0 };
            put64(storage, offset, (self.addresses[parent + 1] >> 12) << 8 | 2);
        }
        for page in 0..u64::from(self.image_bytes).div_ceil(K4) {
            let entry = super::encode_pte(
                Architecture::Pascal,
                Pte {
                    address: self.image + page * K4,
                    aperture: Aperture::Video,
                    protection: Protection::ReadWriteAtomic,
                    cached: true,
                    access_counters_disabled: false,
                },
                K4,
            )
            .map_err(|_| Error::Address)?;
            put64(
                storage,
                5 * K4 as usize + ((VA / K4 + page) * 8) as usize,
                entry,
            );
        }
        Ok(())
    }
    /// Writes the HS DMA descriptor directly into caller-owned storage to avoid
    /// returning an 84-byte aggregate by value (which can lower to `memcpy`).
    pub fn write_dma_descriptor(
        &self,
        Layout(layout): Layout,
        descriptor: &mut [u8; 0x54],
    ) -> Result<(), Error> {
        for (offset, bytes) in [
            (layout[0], layout[1]),
            (layout[5], layout[6]),
            (layout[2], layout[3]),
        ] {
            if offset
                .checked_add(bytes)
                .is_none_or(|e| e > self.image_bytes)
                || offset & 0xff != 0
                || bytes & 0xff != 0
            {
                return Err(Error::Image);
            }
        }
        for byte in descriptor.iter_mut() {
            *byte = core::hint::black_box(0);
        }
        for (offset, value) in [
            (0x20, 1),
            (0x2c, layout[0]),
            (0x30, layout[1]),
            (0x34, layout[5]),
            (0x38, layout[6]),
            (0x48, layout[3]),
        ] {
            descriptor[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        put64(descriptor, 0x24, VA);
        put64(descriptor, 0x40, VA + u64::from(layout[2]));
        Ok(())
    }
    /// HS DMA descriptor from _nv016741rm, followed by the single-image
    /// VA fixups of _nv028470rm. Reserved stack words are zeroed deliberately;
    /// only defined fields are compared against the original instruction oracle.
    pub fn dma_descriptor(&self, layout: Layout) -> Result<[u8; 0x54], Error> {
        let mut descriptor = [0; 0x54];
        self.write_dma_descriptor(layout, &mut descriptor)?;
        Ok(descriptor)
    }
}
fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
#[path = "gp106_sec2_tests.rs"]
mod tests;
