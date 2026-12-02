extern crate std;
use super::*;
use std::{collections::BTreeMap, fs, vec::Vec};

struct Bus {
    registers: BTreeMap<u32, u32>,
    events: Vec<(char, u32, u32)>,
    fail: Option<usize>,
}
impl Bus {
    fn new(capacity: u32, cpuctl: u32) -> Self {
        Self {
            registers: [(BASE + 0x108, capacity), (BASE + 0x100, cpuctl)].into(),
            events: Vec::new(),
            fail: None,
        }
    }
    fn event(&mut self, kind: char, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.events.push((kind, offset, value));
        if self.fail == Some(self.events.len()) {
            return Err(NvStatus(0x40));
        }
        Ok(())
    }
}
impl RegisterIo for Bus {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = *self.registers.get(&offset).unwrap_or(&0);
        self.event('r', offset, value)?;
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.event('w', offset, value)?;
        self.registers.insert(offset, value);
        Ok(())
    }
}

#[test]
#[ignore = "run tools/gp106/check.sh launch"]
fn original_gp106_loader_and_start() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let code = fs::read(root.join("gp106-acr/loader-code.bin")).unwrap();
    let header = fs::read(root.join("gp106-acr/loader-header.bin")).unwrap();
    let entry = u32::from_le_bytes(header[..4].try_into().unwrap());
    let bytes = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    let descriptor = core::array::from_fn(|i| (i * 19 + 3) as u8);
    let loader = Loader::new(&code[..bytes], entry, 4096).unwrap();
    for (index, (capacity, cpuctl)) in [0x100, 0x180]
        .into_iter()
        .flat_map(|capacity| [0, 0x40, 0x80].into_iter().map(move |ctl| (capacity, ctl)))
        .enumerate()
    {
        let mut bus = Bus::new(capacity, cpuctl);
        loader.load(&mut bus, &descriptor).unwrap();
        assert!(!bus
            .events
            .iter()
            .any(|&(k, a, _)| k == 'w' && [BASE + 0x100, BASE + 0x130].contains(&a)));
        start(&mut bus).unwrap();
        let expected: Vec<_> =
            fs::read_to_string(root.join(std::format!("gp106-sec2-launch/loader-{index}.txt")))
                .unwrap()
                .lines()
                .map(|line| {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    (
                        fields[0].chars().next().unwrap(),
                        u32::from_str_radix(fields[1], 16).unwrap(),
                        u32::from_str_radix(fields[2], 16).unwrap(),
                    )
                })
                .collect();
        assert_eq!(bus.events, expected);
        // Every transport boundary stops at the failed access, including the
        // last BOOTVEC write. A load failure must issue no CPU-start access.
        let load_events = expected.len() - 2;
        for fail in 1..=load_events {
            let mut bus = Bus::new(capacity, cpuctl);
            bus.fail = Some(fail);
            assert!(loader.load(&mut bus, &descriptor).is_err());
            assert_eq!(bus.events, expected[..fail]);
        }
    }
}

#[test]
fn malformed_loader_is_rejected_and_small_imem_stops_before_bootvec() {
    for (code, budget, error) in [
        (&[][..], 64, falcon_imem::Error::Empty),
        (&[0; 255][..], 64, falcon_imem::Error::Unaligned),
        (&[0; 256][..], 63, falcon_imem::Error::Budget),
    ] {
        assert!(
            matches!(Loader::new(code, 0, budget), Err(Error::Loader(found)) if found == error)
        );
    }
    let loader = Loader::new(&[0; 512], 0, 128).unwrap();
    let mut bus = Bus::new(1, 0);
    assert_eq!(
        loader.load(&mut bus, &[0; 0x54]),
        Err(Error::Loader(falcon_imem::Error::Bounds))
    );
    assert_eq!(bus.events.len(), 23); // control, 21 descriptor words, HWCFG
    assert!(!bus.registers.contains_key(&(BASE + 0x104)));
}
