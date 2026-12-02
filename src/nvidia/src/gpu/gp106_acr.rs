//! GP106 SEC2 ACR HS image preparation, before any Falcon/DMA operation.
//!
//! `_nv005947rm` selects `_nv016888rm` at +1f0 and `_nv016945rm`
//! at +370. `_nv016905rm` type 1 selects this bundle and `_nv016965rm`
//! places its signature. These bodies need neither GR topology nor a context
//! descriptor. A prepared image grants no WPR/authentication or PMU-ready token.
use super::{
    acr_load, firmware_pack::Pack, firmware_signature, firmware_unpack::Workspace,
    nvdec_hs_run as hs, registers::RegisterIo,
};
use nv_rs_abi::NvStatus;

pub const BUNDLE: u32 = 0x0114_3150;
/// OBJSEC2+3a0 `_nv055663rm`, read by Falcon+250 `_nv028502rm`.
pub const LOADER_BUNDLE: u32 = 0x0114_01d8;

/// GP106 PMU+2f8 `_nv052406rm` (and +2f0 `_nv052401rm`) are actual
/// original no-op bodies. Success here does not establish that PMU is halted.
/// Do not replace them with GV100's scratch request/10 ms halt handshake.
pub const fn pmu_pre_acr() -> NvStatus {
    NvStatus::OK
}

pub struct Image<'a> {
    /// Decoded image with the selected signature placed; no hardware has run.
    pub bytes: &'a mut [u8],
    pub layout: hs::Layout,
}

pub struct Loader<'a> {
    pub entry: u32,
    /// Only the prefix selected by the original header is transferred to IMEM.
    pub code: &'a [u8],
}

/// One LSFM region (request id 1), using the original CPU shadow-copy branch.
#[derive(Clone, Copy, Debug)]
pub struct WprRegion {
    pub primary: u64,
    pub shadow: u64,
    pub bytes: u32,
    pub attributes: [u32; 2],
}
impl WprRegion {
    pub(crate) fn ends(self) -> Result<(u64, u64), hs::Error> {
        let bytes = u64::from(self.bytes);
        let end = |base: u64| base.checked_add(bytes).filter(|&end| end <= 1 << 37);
        let primary_end = end(self.primary).ok_or(hs::Error::Layout)?;
        let shadow_end = end(self.shadow).ok_or(hs::Error::Layout)?;
        if bytes == 0
            || (self.primary | self.shadow | bytes) & 0x1ffff != 0
            || self.primary < shadow_end && self.shadow < primary_end
        {
            return Err(hs::Error::Layout);
        }
        Ok((primary_end, shadow_end))
    }
}

/// `_nv016753rm` / `_nv016932rm` fields and `_nv016741rm`'s final clears,
/// inside the HS data segment at +0x200. Preserve every other signed-image byte.
/// Backing addresses are final allocation addresses; this does not copy WPR.
pub fn patch_wpr(image: &mut [u8], layout: hs::Layout, region: WprRegion) -> Result<(), hs::Error> {
    let (primary_end, _) = region.ends()?;
    let start = (layout.0[2] as usize)
        .checked_add(0x200)
        .ok_or(hs::Error::Buffer)?;
    let data_end = (layout.0[2] as usize)
        .checked_add(layout.0[3] as usize)
        .ok_or(hs::Error::Buffer)?;
    if layout.0[3] < 0x278 || data_end > image.len() {
        return Err(hs::Error::Buffer);
    }
    let descriptor = image
        .get_mut(start..start + 0x78)
        .ok_or(hs::Error::Buffer)?;
    for (offset, value) in [
        (0x10, 1),
        (0x14, 0),
        (0x1c, 2),
        (0x20, (region.primary >> 8) as u32),
        (0x24, (primary_end >> 8) as u32),
        (0x28, 1),
        (0x2c, region.attributes[0]),
        (0x30, region.attributes[1]),
        (0x34, 2),
        (0x38, (region.shadow >> 8) as u32),
        (0x58, 0),
        (0x60, 0),
        (0x64, 0),
    ] {
        acr_load::put(descriptor, offset, value);
    }
    Ok(())
}

pub fn loader_scratch_bytes(pack: &Pack<'_>) -> Result<usize, hs::Error> {
    (pack
        .tagged(LOADER_BUNDLE, 0x23)
        .ok_or(hs::Error::Layout)?
        .header
        .decoded_size as usize)
        .checked_add(hs::SMALL_RECORD_BYTES)
        .ok_or(hs::Error::Buffer)
}

/// The data part of `_nv028502rm` and `_nv028470rm`: unpack the selected
/// header/code pair and enforce the original IMEM transfer size. No Falcon is
/// reset, mapped or started here. The caller retains the returned code storage.
pub fn prepare_loader<'a>(
    pack: &Pack<'_>,
    workspace: &mut Workspace,
    scratch: &'a mut [u8],
    max_imem_words: u32,
) -> Result<Result<Loader<'a>, NvStatus>, hs::Error> {
    let metadata = pack.tagged(LOADER_BUNDLE, 0x12).ok_or(hs::Error::Layout)?;
    let code = pack.tagged(LOADER_BUNDLE, 0x23).ok_or(hs::Error::Layout)?;
    let (code_area, rest) = scratch
        .split_at_mut_checked(code.header.decoded_size as usize)
        .ok_or(hs::Error::Buffer)?;
    let small = rest
        .get_mut(..hs::SMALL_RECORD_BYTES)
        .ok_or(hs::Error::Buffer)?;
    let header: [u32; 4] = hs::words(hs::small::<16>(&metadata, workspace, small)?);
    hs::decode(&code, code_area, code_area.len(), workspace)?;
    let bytes = header[3];
    if bytes & 0xff != 0 {
        return Ok(Err(NvStatus(0x40)));
    }
    if bytes as usize > code_area.len() || bytes >> 2 > max_imem_words {
        return Err(hs::Error::Buffer);
    }
    Ok(Ok(Loader {
        entry: header[0],
        code: &code_area[..bytes as usize],
    }))
}

pub fn records_present(pack: &Pack<'_>) -> bool {
    [0x23, 0x18, 0x3d, 0x39, 0x3b, 0x3a]
        .into_iter()
        .all(|tag| pack.tagged(BUNDLE, tag).is_some())
}

/// Both debug-fuse choices in the recovered GP106 bundle use the fallback
/// image tag 0x23. This does not require GV100's optional 0x24/0x26 records.
pub fn scratch_bytes(pack: &Pack<'_>) -> Result<usize, hs::Error> {
    let record = pack.tagged(BUNDLE, 0x23).ok_or(hs::Error::Layout)?;
    record
        .header
        .allocation_size(super::firmware_unpack::Role::Primary)
        .map_err(hs::Error::Unpack)?
        .checked_add(hs::SCRATCH_TAIL_BYTES)
        .ok_or(hs::Error::Buffer)
}

/// The caller owns the PMU register aperture. Preserve the two original fuse
/// reads: one selects the image, the later one selects its signature. Errors
/// propagate before a prepared image can escape. No reset or DMA is performed.
#[inline(never)]
pub fn prepare<'a, R: RegisterIo>(
    io: &mut R,
    pack: &Pack<'_>,
    workspace: &mut Workspace,
    scratch: &'a mut [u8],
) -> Result<Result<Image<'a>, NvStatus>, hs::Error> {
    let selection_debug = io.read32(hs::REG_10AC08)? >> 20 & 1 != 0;
    let prepared = match hs::prepare_tagged(
        pack,
        BUNDLE,
        BUNDLE,
        selection_debug,
        acr_load::HS_TAGS,
        workspace,
        scratch,
    )? {
        Ok(prepared) => prepared,
        Err(status) => return Ok(Err(status)),
    };
    let signature_debug = io.read32(hs::REG_10AC08)? >> 20 & 1 != 0;
    firmware_signature::apply(
        prepared.image,
        &prepared.production_signature[..prepared.signature_bytes as usize],
        &prepared.debug_signature[..prepared.signature_bytes as usize],
        firmware_signature::Policy {
            debug_fuse: signature_debug,
            // GP106's ACR+370 `_nv016945rm` returns zero.
            signature_version: 0,
            maximum_version: prepared.versions[0],
            signature_count: prepared.signature_count,
            signature_bytes: prepared.signature_bytes,
            patch_location: prepared.patch_location,
            patch_index: prepared.patch_index,
        },
    )
    .map_err(hs::Error::Signature)?;
    Ok(Ok(Image {
        bytes: prepared.image,
        layout: prepared.layout,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{boxed::Box, path::PathBuf, vec};

    struct Fuse {
        values: [u32; 2],
        reads: usize,
        fail: Option<usize>,
    }
    impl RegisterIo for Fuse {
        fn read32(&mut self, address: u32) -> Result<u32, NvStatus> {
            assert_eq!(address, hs::REG_10AC08);
            let index = self.reads;
            self.reads += 1;
            if self.fail == Some(index) {
                return Err(NvStatus(0x40));
            }
            Ok(self.values[index])
        }
        fn write32(&mut self, _: u32, _: u32) -> Result<(), NvStatus> {
            panic!("image preparation must not write registers");
        }
    }

    #[test]
    #[ignore = "run tools/gp106/check.sh hs-wpr"]
    fn gp106_hs_wpr_matches_original_host_runner() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let raw_layout = std::fs::read(root.join("gp106-acr/layout.bin")).unwrap();
        let mut layout = [0; 9];
        for (index, word) in layout.iter_mut().enumerate() {
            *word = u32::from_le_bytes(raw_layout[index * 4..index * 4 + 4].try_into().unwrap());
        }
        let mut index = 0;
        for debug in 0..2 {
            for primary in [0x100000, 0x17fe00000] {
                for attributes in [12, 8] {
                    let mut image =
                        std::fs::read(root.join(std::format!("gp106-acr/image-{debug}.bin")))
                            .unwrap();
                    patch_wpr(
                        &mut image,
                        hs::Layout(layout),
                        WprRegion {
                            primary,
                            shadow: primary - 0xa0000,
                            bytes: 0xa0000,
                            attributes: [attributes; 2],
                        },
                    )
                    .unwrap();
                    assert_eq!(
                        image,
                        std::fs::read(root.join(std::format!("gp106-hs-wpr/hs-{index}.bin")))
                            .unwrap()
                    );
                    index += 1;
                }
            }
        }
    }

    #[test]
    fn gp106_hs_wpr_rejects_invalid_ranges_before_writing() {
        let region = WprRegion {
            primary: 0x100000,
            shadow: 0x60000,
            bytes: 0xa0000,
            attributes: [12; 2],
        };
        let layout = hs::Layout([0, 0x100, 0x2b00, 0x1000, 1, 0x100, 0x2a00, 0x100, 0]);
        let mut image = vec![0xa5; 0x4300];
        for bad in [
            WprRegion {
                primary: 1,
                ..region
            },
            WprRegion {
                shadow: 0x100000,
                ..region
            },
            WprRegion {
                primary: (1 << 37) - 0x20000,
                ..region
            },
            WprRegion { bytes: 0, ..region },
        ] {
            assert!(patch_wpr(&mut image, layout, bad).is_err());
            assert!(image.iter().all(|&byte| byte == 0xa5));
        }
        assert!(patch_wpr(&mut image[..0x2d77], layout, region).is_err());
        assert!(image.iter().all(|&byte| byte == 0xa5));
    }

    #[test]
    #[ignore = "requires tools/gp106/acr_firmware.py original-instruction outputs"]
    fn gp106_acr_matches_original_unpack_and_signature() {
        let root = PathBuf::from(std::env::var("NV_RS_GP106_ACR_ORACLE").expect("oracle root"));
        let root = if root.is_absolute() {
            root
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(root)
        };
        let bytes =
            std::fs::read(root.join("../firmware/nvidia-rs/580.178.04/gp106-acr.fw")).unwrap();
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.len(), 14);
        assert!(records_present(&pack));
        let layout = std::fs::read(root.join("layout.bin")).unwrap();
        let mut workspace = Box::new(Workspace::new());
        for selection in 0..2 {
            for signature in 0..2 {
                let expected =
                    std::fs::read(root.join(std::format!("image-{signature}.bin"))).unwrap();
                let size = scratch_bytes(&pack).unwrap();
                let mut scratch = vec![0xa5; size + 64];
                let mut io = Fuse {
                    values: [selection << 20, signature << 20],
                    reads: 0,
                    fail: None,
                };
                let image = prepare(&mut io, &pack, &mut workspace, &mut scratch[..size])
                    .unwrap()
                    .unwrap();
                assert_eq!(io.reads, 2);
                assert_eq!(&image.bytes[..expected.len()], expected);
                assert!(image.bytes[expected.len()..].iter().all(|byte| *byte == 0));
                let (chunks, _) = layout.as_chunks::<4>();
                for (word, expected) in image.layout.0.iter().zip(chunks) {
                    assert_eq!(*word, u32::from_le_bytes(*expected));
                }
                assert!(scratch[size..].iter().all(|byte| *byte == 0xa5));
            }
        }
        for failure in 0..2 {
            let mut scratch = vec![0; scratch_bytes(&pack).unwrap()];
            let mut io = Fuse {
                values: [0; 2],
                reads: 0,
                fail: Some(failure),
            };
            assert!(matches!(
                prepare(&mut io, &pack, &mut workspace, &mut scratch),
                Err(hs::Error::Provider(NvStatus(0x40)))
            ));
            assert_eq!(io.reads, failure + 1);
        }
    }

    #[test]
    #[ignore = "requires tools/gp106/acr_firmware.py original-instruction outputs"]
    fn gp106_sec2_loader_matches_original_getter() {
        let root = PathBuf::from(std::env::var("NV_RS_GP106_ACR_ORACLE").expect("oracle root"));
        let root = if root.is_absolute() {
            root
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(root)
        };
        let bytes =
            std::fs::read(root.join("../firmware/nvidia-rs/580.178.04/gp106-acr.fw")).unwrap();
        let pack = Pack::parse(&bytes).unwrap();
        let expected = std::fs::read(root.join("loader-code.bin")).unwrap();
        let header = std::fs::read(root.join("loader-header.bin")).unwrap();
        let entry = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let count = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let mut workspace = Box::new(Workspace::new());
        let size = loader_scratch_bytes(&pack).unwrap();
        let mut scratch = vec![0xa5; size + 64];
        let loader = prepare_loader(
            &pack,
            &mut workspace,
            &mut scratch[..size],
            (count / 4) as u32,
        )
        .unwrap()
        .unwrap();
        assert_eq!(loader.entry, entry);
        assert_eq!(loader.code, &expected[..count]);
        assert!(scratch[size..].iter().all(|byte| *byte == 0xa5));
        assert!(matches!(
            prepare_loader(
                &pack,
                &mut workspace,
                &mut scratch[..size],
                (count / 4 - 1) as u32
            ),
            Err(hs::Error::Buffer)
        ));
        assert!(matches!(
            prepare_loader(&pack, &mut workspace, &mut scratch[..size - 1], u32::MAX),
            Err(hs::Error::Buffer)
        ));
    }
}
