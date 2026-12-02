extern crate std;
use super::*;
use std::{fs, string::String, vec::Vec};

struct Owner {
    events: Vec<String>,
    released: [bool; 6],
    root_notified: bool,
    fail: Option<usize>,
}
impl Owner {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            released: [false; 6],
            root_notified: false,
            fail: None,
        }
    }
    fn event(&mut self, event: String) -> Result<(), NvStatus> {
        self.events.push(event);
        if self.fail == Some(self.events.len()) {
            Err(NvStatus(0x44))
        } else {
            Ok(())
        }
    }
}
impl Tables for Owner {
    fn clear(&mut self, page: usize, offset: u32, bytes: u32) -> Result<(), NvStatus> {
        assert!(!self.released[page]);
        self.event(std::format!("clear {:x} {offset:x} {bytes:x}", page - 1))
    }
    fn release(&mut self, page: usize) -> Result<(), NvStatus> {
        assert!(!self.released[page], "duplicate release");
        if page == 1 {
            assert!(self.root_notified);
        }
        self.event(std::format!("release {:x} 0", page - 1))?;
        self.released[page] = true;
        Ok(())
    }
    fn root_removed(&mut self) -> Result<(), NvStatus> {
        assert!(!self.root_notified);
        self.event(String::from("root 0 0"))?;
        self.root_notified = true;
        Ok(())
    }
}
fn mapping(pages: u32) -> Mapping {
    Mapping::new(
        [0x1000, 0x2000, 0x3000, 0x4000, 0x5000, 0x6000],
        0x800000,
        pages * 4096,
    )
    .unwrap()
}

#[test]
#[ignore = "run tools/gp106/check.sh unmap"]
fn original_gp106_unmap_root_pin_and_resumable_release_order() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/gp106-sec2-unmap");
    for pages in [1, 5, 511] {
        let expected: Vec<_> = fs::read_to_string(root.join(std::format!("unmap-{pages}.txt")))
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        let mut state = Removal::new();
        let mut owner = Owner::new();
        assert_eq!(state.unpin(&mut owner), Err(NvStatus(0x40)));
        assert!(owner.events.is_empty());
        state.unmap(&mapping(pages), &mut owner).unwrap();
        assert_eq!(owner.events, expected[..9]);
        assert!(state.unmapped());
        assert!(!state.unpinned());
        assert!(!owner.released[1]);
        assert!(!owner.released[0]);
        state.unpin(&mut owner).unwrap();
        assert!(state.unpinned());
        assert_eq!(owner.events, expected);
        // Fully completed removal/unpin is idempotent, including callbacks.
        state.unmap(&mapping(pages), &mut owner).unwrap();
        state.unpin(&mut owner).unwrap();
        assert_eq!(owner.events, expected);
        for fail in 1..=expected.len() {
            let mut state = Removal::new();
            let mut owner = Owner::new();
            owner.fail = Some(fail);
            let result = state
                .unmap(&mapping(pages), &mut owner)
                .and_then(|_| state.unpin(&mut owner));
            assert_eq!(result, Err(NvStatus(0x44)));
            assert_eq!(owner.events, expected[..fail]);
            owner.fail = None;
            state.unmap(&mapping(pages), &mut owner).unwrap();
            state.unpin(&mut owner).unwrap();
            assert!(state.unpinned());
            assert_eq!(&owner.events[fail..], &expected[fail - 1..]);
            assert!(!owner.released[0]);
        }
    }
}
