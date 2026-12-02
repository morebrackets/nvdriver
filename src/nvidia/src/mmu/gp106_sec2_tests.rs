extern crate std;
use super::*;
use std::{fs, vec};

fn mapping(root: u64, bytes: u32) -> Mapping {
    Mapping::new(
        [0x80000, root, 0x90000, 0xa0000, 0xb0000, 0xc0000],
        0x1000000,
        bytes,
    )
    .unwrap()
}

#[test]
#[ignore = "run tools/gp106/check.sh sec2 to generate the original fixtures"]
fn original_gp106_instance_bytes() {
    for (i, root) in [0x180000, 0x17fff0000, (1 << 37) - 0x1000]
        .into_iter()
        .enumerate()
    {
        let mut bytes = vec![0xff; STORAGE_BYTES + 16];
        mapping(root, 0x4300).prepare(&mut bytes).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(std::format!("../../target/gp106-sec2/instance-{i}.bin"));
        assert_eq!(&bytes[..4096], fs::read(&path).unwrap());
        let pages = path.with_file_name(std::format!("pages-{i}.bin"));
        assert_eq!(&bytes[..STORAGE_BYTES], fs::read(pages).unwrap());
        assert_eq!(&bytes[STORAGE_BYTES..], &[0xff; 16]);
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/gp106-acr");
    let layout = fs::read(root.join("layout.bin")).unwrap();
    let mut fields = [0; 9];
    for (i, field) in fields.iter_mut().enumerate() {
        *field = u32::from_le_bytes(layout[i * 4..i * 4 + 4].try_into().unwrap());
    }
    let actual = mapping(0x180000, 0x4300)
        .dma_descriptor(Layout(fields))
        .unwrap();
    let expected = fs::read(root.with_file_name("gp106-sec2").join("dma-descriptor.bin")).unwrap();
    assert_eq!(&actual[0x20..], &expected[0x20..]);
}

#[test]
#[ignore = "run tools/gp106/check.sh pte-policy"]
fn original_gp106_pte_policy() {
    for (index, address) in [0x180000, 0x17fff0000, (1 << 37) - 0x5000]
        .into_iter()
        .enumerate()
    {
        let mapping = Mapping::new(
            [0x80000, 0x400000, 0x90000, 0xa0000, 0xb0000, 0xc0000],
            address,
            0x4300,
        )
        .unwrap();
        let mut bytes = vec![0; STORAGE_BYTES];
        mapping.prepare(&mut bytes).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(std::format!(
            "../../target/gp106-pte-policy/ptes-{index}.bin"
        ));
        assert_eq!(&bytes[0x5008..0x5030], fs::read(path).unwrap());
    }
}

#[test]
fn walk_each_hs_page_and_refuse_unmapped_neighbors() {
    let m = mapping(0x180000, 0x4300);
    let mut bytes = vec![0xff; STORAGE_BYTES];
    m.prepare(&mut bytes).unwrap();
    let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    for parent in 1..5 {
        let at = parent * 4096 + if parent == 4 { 8 } else { 0 };
        assert_eq!(word(at), (m.address(parent + 1) >> 12) << 8 | 2);
    }
    assert_eq!(word(4 * 4096), 0); // no 64 KiB table
    assert_eq!(word(5 * 4096), 0); // VA zero stays invalid
    for page in 0..5 {
        let pte =
            super::super::decode_pte(Architecture::Pascal, word(5 * 4096 + (page + 1) * 8), K4)
                .unwrap();
        assert_eq!(pte.address, m.image() + page as u64 * K4);
    }
    assert_eq!(word(5 * 4096 + 6 * 8), 0);
}

#[test]
fn invalid_inputs_are_rejected_before_stores() {
    let good = mapping(0x180000, 0x4300);
    let mut addresses = good.addresses;
    addresses[4] = addresses[1];
    assert_eq!(
        Mapping::new(addresses, good.image, 0x4300).unwrap_err(),
        Error::Overlap
    );
    addresses = good.addresses;
    addresses[4] = 1 << 37;
    assert_eq!(
        Mapping::new(addresses, good.image, 0x4300).unwrap_err(),
        Error::Address
    );
    assert!(Mapping::new(good.addresses, good.addresses[0], 0x4300).is_err());
    assert!(Mapping::new(good.addresses, good.image, 0).is_err());
    assert!(Mapping::new(good.addresses, good.image, 0x1ff001).is_err());
    let mut short = [0x99; 512];
    assert_eq!(good.prepare(&mut short), Err(Error::Buffer));
    assert_eq!(short, [0x99; 512]);
    assert!(good.dma_descriptor(Layout([u32::MAX; 9])).is_err());
}
