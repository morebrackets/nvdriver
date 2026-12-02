extern crate std;
use super::*;
use std::{fs, vec, vec::Vec};
#[path = "../../../../tests/gp106-runtime/pramin.rs"]
mod mock;

#[test]
#[ignore = "run tools/gp106/check.sh upload"]
fn original_gp106_pramin_visibility_traces() {
    for (index, address) in [0x120008, 0x17ffe0004].into_iter().enumerate() {
        let mut memory = mock::Memory::new();
        memory.default = 0;
        memory.trace = true;
        let source: Vec<_> = (0..36).map(|i| (i * 13 + 7) as u8).collect();
        pramin::Window::new()
            .write(&mut Bus(&mut memory), address, &source)
            .unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(std::format!("../../target/gp106-upload/write-{index}.txt"));
        let expected: Vec<_> = fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                let mut fields = line.split_whitespace();
                (
                    fields.next().unwrap().chars().next().unwrap(),
                    u32::from_str_radix(fields.next().unwrap(), 16).unwrap(),
                    u32::from_str_radix(fields.next().unwrap(), 16).unwrap(),
                )
            })
            .collect();
        assert_eq!(memory.events, expected);
        assert_eq!(memory.bytes(address, source.len()), source);
    }
}

fn setup() -> (Mapping, WprRegion, Vec<u8>, Vec<u8>, Vec<u8>) {
    let mapping = Mapping::new(
        [0x300000, 0x301000, 0x302000, 0x303000, 0x304000, 0x305000],
        0x200000,
        4096,
    )
    .unwrap();
    let region = WprRegion {
        primary: 0x100000,
        shadow: 0x120000,
        bytes: 0x20000,
        attributes: [12; 2],
    };
    let hs = vec![0x91; 4096];
    let mut wpr = vec![0; 0x20000];
    wpr[..4096].fill(0x27);
    let mut pages = vec![0; STORAGE_BYTES];
    mapping.prepare(&mut pages).unwrap();
    (mapping, region, hs, wpr, pages)
}
fn check(memory: &mock::Memory, mapping: &Mapping, region: WprRegion, hs: &[u8], pages: &[u8]) {
    assert_eq!(memory.raw, 0xa0000020);
    assert_eq!(
        memory.bytes(region.primary, region.bytes as usize),
        memory.bytes(region.shadow, region.bytes as usize)
    );
    assert_eq!(memory.bytes(region.primary, 4096), vec![0x27; 4096]);
    assert_eq!(
        memory.bytes(region.shadow + 4096, 4),
        0xdecafbadu32.to_le_bytes()
    );
    assert_eq!(memory.bytes(mapping.image(), hs.len()), hs);
    for index in 0..PAGES {
        assert_eq!(
            memory.bytes(mapping.address(index), 4096),
            pages[index * 4096..(index + 1) * 4096]
        );
    }
}

#[test]
fn upload_copies_actual_padding_and_recovers_interrupted_window_on_retry() {
    for fail_at in [
        None,
        Some(1),
        Some(4),
        Some(9),
        Some(1200),
        Some(5000),
        Some(40000),
        Some(70000),
    ] {
        let (mapping, region, hs, mut wpr, pages) = setup();
        let mut memory = mock::Memory::new();
        memory.fail_at = fail_at;
        let mut window = pramin::Window::new();
        let result = upload(
            &mut memory,
            &mut window,
            &mapping,
            region,
            Images {
                hs: &hs,
                wpr: &mut wpr,
                logical_bytes: 4096,
                pages: &pages,
            },
        );
        if fail_at.is_some() {
            assert!(result.is_err());
            memory.fail_at = None;
            upload(
                &mut memory,
                &mut window,
                &mapping,
                region,
                Images {
                    hs: &hs,
                    wpr: &mut wpr,
                    logical_bytes: 4096,
                    pages: &pages,
                },
            )
            .unwrap();
        } else {
            result.unwrap();
        }
        assert!(!window.recovery_required());
        check(&memory, &mapping, region, &hs, &pages);
    }
}

#[test]
fn overlap_and_bad_buffers_fail_before_io() {
    let (mapping, region, hs, mut wpr, pages) = setup();
    let mut memory = mock::Memory::new();
    let mut window = pramin::Window::new();
    assert_eq!(
        upload(
            &mut memory,
            &mut window,
            &mapping,
            WprRegion {
                primary: mapping.image(),
                ..region
            },
            Images {
                hs: &hs,
                wpr: &mut wpr,
                logical_bytes: 4096,
                pages: &pages
            }
        ),
        Err(Error::Overlap)
    );
    assert_eq!(
        upload(
            &mut memory,
            &mut window,
            &mapping,
            region,
            Images {
                hs: &hs,
                wpr: &mut wpr[..4096],
                logical_bytes: 4096,
                pages: &pages
            }
        ),
        Err(Error::Buffer)
    );
    assert_eq!(memory.calls, 0);
}
