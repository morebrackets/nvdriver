//! Normal GP106 PF, legacy Falcon 6501, PMU+SEC2 WPR composition.
//!
//! Only these two clients are registered. Original LSFM InitLocked, Load and
//! writer accept this host-side subset; authentication by the HS ACR is not
//! established. SEC2's signature dependency table is retained verbatim.
//! No GR topology, context, netlist, display or media client is constructed.
use super::{
    firmware_pack::{Pack, Record},
    firmware_unpack::Workspace,
    lsf_entry::{self, AllocationRequest, BootstrapOwner, Entry, Loader, Policy},
    lsf_image::Signature,
    nvdec_hs_run as hs,
    wpr_blob::{self as wpr, Client, Composed, Error, Image},
};

pub const PMU_IMAGE: u32 = 0x114f698;
pub const PMU_LOADER: u32 = 0x114f680;
pub const PMU_SIGNATURE: u32 = 0x114b120;
pub const SEC2_IMAGE: u32 = 0x1153af0;
pub const SEC2_LOADER: u32 = 0x1153b08;
pub const SEC2_SIGNATURE: u32 = 0x1153b20;

#[derive(Clone, Copy)]
pub struct Inputs {
    pub region_base: u64,
    /// Bit 20 of 0x10ac08, for the LS signature-presence selection.
    pub debug_word: u32,
    /// Actual configuration words at 0x10a108 and 0x87108.
    pub pmu_hwcfg: u32,
    pub sec2_hwcfg: u32,
}

fn record<'a>(pack: &Pack<'a>, address: u32) -> Result<Record<'a>, Error> {
    pack.descriptor(address).ok_or(Error::Record(address))
}
fn signature<'a>(pack: &Pack<'a>, address: u32, id: u32) -> Result<Signature<'a>, Error> {
    let r = record(pack, address)?;
    if r.header.flags & 1 != 0 || r.stored.len() != 192 {
        return Err(Error::RecordSize(address));
    }
    let signature = Signature::parse(r.stored).map_err(Error::Image)?;
    if signature.falcon_id() != id {
        return Err(Error::RecordSize(address));
    }
    Ok(signature)
}

pub fn scratch_bytes(pack: &Pack<'_>) -> Result<usize, Error> {
    Ok((record(pack, PMU_LOADER)?.header.decoded_size as usize)
        .max(record(pack, SEC2_LOADER)?.header.decoded_size as usize))
}
fn loader(
    pack: &Pack<'_>,
    address: u32,
    workspace: &mut Workspace,
    scratch: &mut [u8],
) -> Result<Loader, Error> {
    let r = record(pack, address)?;
    let bytes = r.header.decoded_size as usize;
    let output = scratch.get_mut(..bytes).ok_or(Error::Scratch)?;
    hs::decode(&r, output, bytes, workspace).map_err(|error| match error {
        hs::Error::Unpack(kind) => Error::Unpack(kind),
        _ => Error::RecordSize(address),
    })?;
    Loader::parse(output).map_err(Error::Entry)
}

// GP106 ACR properties: +37f=1,+388=0. Interface003365 sets lazy;
// PMU052061 clears it. SEC2+513 is clear in the normal configuration.
const LAZY: Policy = Policy {
    bootstrap_owner: BootstrapOwner::Seven,
    falcon_3a2: true,
    owner_513: false,
};

/// Placement only; no image decoding or hardware work. Same original 512-byte
/// initial cursor, per-client alignment and 128 KiB allocation rounding.
#[inline(never)]
pub fn request(
    pack: &Pack<'_>,
    workspace: &mut Workspace,
    scratch: &mut [u8],
) -> Result<AllocationRequest, Error> {
    let mut cursor = lsf_entry::initial_cursor(2, 0)?;
    for (image, layout, sig, id) in [
        (PMU_IMAGE, PMU_LOADER, PMU_SIGNATURE, 0),
        (SEC2_IMAGE, SEC2_LOADER, SEC2_SIGNATURE, 7),
    ] {
        let mut entry = Entry::from_loader(
            signature(pack, sig, id)?,
            loader(pack, layout, workspace, scratch)?,
            record(pack, image)?.header.decoded_size,
            LAZY,
        );
        cursor = entry.place(cursor)?.next_offset;
    }
    let bytes = cursor
        .checked_add(4095)
        .ok_or(Error::Entry(lsf_entry::Error::Overflow))?
        & !4095;
    AllocationRequest::for_lsf(bytes, false, false, false).map_err(Error::Entry)
}

/// Compose into caller-owned CPU storage. The region address enters the boot
/// descriptors; it must be the final primary WPR allocation, not its shadow.
#[inline(never)]
pub fn compose_into(
    pack: &Pack<'_>,
    inputs: &Inputs,
    workspace: &mut Workspace,
    scratch: &mut [u8],
    output: &mut [u8],
    composed: &mut Composed,
) -> Result<(), Error> {
    let image = record(pack, PMU_IMAGE)?;
    let mut pmu = Client {
        entry: Entry::from_loader(
            signature(pack, PMU_SIGNATURE, 0)?,
            loader(pack, PMU_LOADER, workspace, scratch)?,
            image.header.decoded_size,
            Policy {
                falcon_3a2: false,
                ..LAZY
            },
        ),
        image: Image::Packed(image),
        dma_context: 0,
        arguments: Some(wpr::dmem_bytes(inputs.pmu_hwcfg).wrapping_sub(0x30)),
        required: true,
    };
    compose_sec2(pack, inputs, workspace, scratch, output, composed, &mut pmu)
}

// Separate frame: retain only one client per frame in the kernel build.
#[inline(never)]
fn compose_sec2<'a>(
    pack: &Pack<'a>,
    inputs: &Inputs,
    workspace: &mut Workspace,
    scratch: &mut [u8],
    output: &mut [u8],
    composed: &mut Composed,
    pmu: &mut Client<'a>,
) -> Result<(), Error> {
    let image = record(pack, SEC2_IMAGE)?;
    let mut sec2 = Client {
        entry: Entry::from_loader(
            signature(pack, SEC2_SIGNATURE, 7)?,
            loader(pack, SEC2_LOADER, workspace, scratch)?,
            image.header.decoded_size,
            LAZY,
        ),
        image: Image::Packed(image),
        dma_context: 6,
        arguments: Some(wpr::dmem_bytes(inputs.sec2_hwcfg).wrapping_sub(0x78)),
        required: true,
    };
    wpr::compose_into(
        &mut [pmu, &mut sec2],
        inputs.region_base,
        inputs.debug_word >> 20 & 1 != 0,
        workspace,
        output,
        composed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{boxed::Box, path::PathBuf, vec};
    #[test]
    #[ignore = "requires tools/gp106/wpr.py and acr_firmware.py original outputs"]
    fn compare_original_gp106_two_client_wpr() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let bytes =
            std::fs::read(root.join("target/firmware/nvidia-rs/580.178.04/gp106-acr.fw")).unwrap();
        let pack = Pack::parse(&bytes).unwrap();
        let mut workspace = Box::new(Workspace::new());
        let size = scratch_bytes(&pack).unwrap();
        let mut scratch = vec![0xa5; size + 64];
        let request = request(&pack, &mut workspace, &mut scratch[..size]).unwrap();
        assert_eq!(
            (
                request.logical_bytes,
                request.allocation_bytes,
                request.alignment
            ),
            (0x82000, 0xa0000, 0x20000)
        );
        assert_eq!(request.attributes, [12, 12]);
        let mut index = 0;
        for region_base in [0x40000, 0x17f000000] {
            for debug in [0, 1] {
                for (pmu_hwcfg, sec2_hwcfg) in [(0x20000, 0x20000), (0x30000, 0x28000)] {
                    let expected =
                        std::fs::read(root.join(std::format!("target/gp106-acr/wpr-{index}.bin")))
                            .unwrap();
                    let mut output = vec![0xa5; request.logical_bytes as usize + 64];
                    let mut composed = Composed::EMPTY;
                    compose_into(
                        &pack,
                        &Inputs {
                            region_base,
                            debug_word: debug << 20,
                            pmu_hwcfg,
                            sec2_hwcfg,
                        },
                        &mut workspace,
                        &mut scratch[..size],
                        &mut output[..expected.len()],
                        &mut composed,
                    )
                    .unwrap();
                    assert_eq!(
                        output[..expected.len()]
                            .iter()
                            .zip(&expected)
                            .position(|(a, b)| a != b),
                        None,
                        "first mismatching byte in case {index}"
                    );
                    assert_eq!(composed.count, 2);
                    assert_eq!(composed.request, request);
                    assert_eq!(composed.clients[0].unwrap().falcon_id, 0);
                    assert_eq!(composed.clients[1].unwrap().falcon_id, 7);
                    assert!(output[expected.len()..].iter().all(|v| *v == 0xa5));
                    index += 1;
                }
            }
        }
        assert!(scratch[size..].iter().all(|v| *v == 0xa5));
    }
}
