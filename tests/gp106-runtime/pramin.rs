//! CPU framebuffer/register service shared by core and production-pool tests.
extern crate std;
use super::{NvStatus, RegisterIo};
use std::collections::BTreeMap;
use std::vec::Vec;

pub struct Memory {
    pub raw: u32,
    pub words: BTreeMap<u64, u32>,
    pub calls: usize,
    pub fail_at: Option<usize>,
    pub trace: bool,
    pub events: Vec<(char, u32, u32)>,
    pub default: u32,
    pub registers: BTreeMap<u32, u32>,
}
impl Memory {
    pub fn new() -> Self {
        Self {
            raw: 0xa0000020,
            words: BTreeMap::new(),
            calls: 0,
            fail_at: None,
            trace: false,
            events: Vec::new(),
            default: 0xdecafbad,
            registers: [
                (0x2004, 1),
                (0x2390, 1),
                (0x22700, 0x8000002d),
                (0x22704, 0x80000037),
                (0x22708, 0x1c3e),
            ]
            .into(),
        }
    }
    pub fn bytes(&self, address: u64, count: usize) -> Vec<u8> {
        (0..count)
            .map(|index| {
                let at = address + index as u64;
                self.words
                    .get(&(at & !3))
                    .copied()
                    .unwrap_or(self.default)
                    .to_le_bytes()[(at & 3) as usize]
            })
            .collect()
    }
    fn result(&self) -> Result<(), NvStatus> {
        if self.fail_at == Some(self.calls) {
            Err(NvStatus(0x40))
        } else {
            Ok(())
        }
    }
    fn physical(&self, offset: u32) -> u64 {
        assert!(
            (0x700000..0x800000).contains(&offset),
            "unexpected register {offset:x}"
        );
        (u64::from(self.raw & 0xffffff) << 16) + u64::from(offset - 0x700000)
    }
}
impl RegisterIo for Memory {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.calls += 1;
        let value = if offset == 0x1700 {
            self.raw
        } else if offset == 0x2004
            || (0x2390..0x23d0).contains(&offset)
            || (0x22700..0x22800).contains(&offset)
        {
            *self.registers.get(&offset).unwrap_or(&0)
        } else {
            self.words
                .get(&self.physical(offset))
                .copied()
                .unwrap_or(self.default)
        };
        if self.trace {
            self.events.push(('r', offset, value));
        }
        self.result()?;
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.calls += 1;
        if self.trace {
            self.events.push(('w', offset, value));
        }
        // A failed MMIO store may already have reached hardware.
        if offset == 0x1700 {
            self.raw = value;
        } else {
            self.words.insert(self.physical(offset), value);
        }
        self.result()
    }
}
