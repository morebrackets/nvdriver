extern crate std;
use super::*;
use std::{fs, string::String, vec::Vec};
struct Bus {
    ack: bool,
    space_reads: u32,
    ack_reads: u32,
    flush_reads: u32,
    space_delay: u32,
    ack_delay: u32,
    flush_delay: u32,
    post_flush_delay: u32,
    status: u32,
    events: Vec<(String, u32, u32)>,
    fail: Option<usize>,
}
impl Bus {
    fn new(space_delay: u32, ack_delay: u32, flush_delay: u32, status: u32) -> Self {
        Self {
            ack: false,
            space_reads: 0,
            ack_reads: 0,
            flush_reads: 0,
            space_delay,
            ack_delay,
            flush_delay,
            post_flush_delay: flush_delay,
            status,
            events: Vec::new(),
            fail: None,
        }
    }
    fn event(&mut self, kind: &str, address: u32, value: u32) -> Result<(), NvStatus> {
        self.events.push((kind.into(), address, value));
        if self.fail == Some(self.events.len()) {
            Err(NvStatus(0x40))
        } else {
            Ok(())
        }
    }
}
impl RegisterIo for Bus {
    fn read32(&mut self, address: u32) -> Result<u32, NvStatus> {
        let value = match address {
            0x100c80 if self.ack => {
                let v = if self.ack_reads >= self.ack_delay {
                    0x8000
                } else {
                    0
                };
                self.ack_reads += 1;
                v
            }
            0x100c80 => {
                let v = if self.space_reads >= self.space_delay {
                    0x10000
                } else {
                    0
                };
                self.space_reads += 1;
                v
            }
            0x70000 => {
                let v = if self.flush_reads >= self.flush_delay {
                    0
                } else {
                    3
                };
                self.flush_reads += 1;
                v
            }
            _ => panic!("unexpected read {address:x}"),
        };
        self.event("r", address, value)?;
        Ok(value)
    }
    fn write32(&mut self, address: u32, value: u32) -> Result<(), NvStatus> {
        self.event("w", address, value)?;
        if address == 0x100cbc {
            self.ack = true;
            self.flush_delay = self.post_flush_delay;
        } else if address == 0x70000 {
            self.flush_reads = 0;
        }
        Ok(())
    }
}
impl Io for Bus {
    type Timer = ();
    fn timeout_start(&mut self, flags: u32) -> Result<(), NvStatus> {
        self.event("t", 0, flags)
    }
    fn timeout_check(&mut self, _: &mut (), line: u32) -> Result<NvStatus, NvStatus> {
        self.event("c", line, self.status)?;
        Ok(NvStatus(self.status))
    }
    fn reset_thread_timeout(&mut self) -> Result<NvStatus, NvStatus> {
        self.event("thread", 0, 0)?;
        Ok(NvStatus(0x40))
    }
    fn flush_timeout_diagnostic(&mut self) -> Result<(), NvStatus> {
        self.event("diagnostic", 0, 0)
    }
}
#[test]
#[ignore = "run tools/gp106/check.sh tlb"]
fn original_gp106_vid_pdb_invalidate_and_flush() {
    let mut index = 0;
    for publication in [false, true] {
        for root in [0x12345000, 0x17fff0000] {
            for (space, ack, pre, flush, status) in [
                (0, 0, 0, 0, 0),
                (1, 2, 2, 2, 0),
                (1, 0, 0, 0, 0x65),
                (0, 1, 0, 0, 0x65),
                (0, 0, 1, 1, 0x65),
                (0, 0, 2, 2, 0x65),
                (1, 0, 0, 0, 7),
                (0, 1, 0, 0, 7),
                (0, 0, 2, 2, 7),
                (0, 0, 2, 0, 0x65),
            ] {
                let mapping = Mapping::new(
                    [0x200000, root, 0x201000, 0x202000, 0x203000, 0x204000],
                    0x100000,
                    4096,
                )
                .unwrap();
                let mut bus = Bus::new(space, ack, flush, status);
                bus.flush_delay = pre;
                let result = run(&mut bus, &mapping, publication);
                let failed = if space > 0 && status != 0 {
                    Some(Phase::Space)
                } else if ack > 0 && status != 0 {
                    Some(Phase::Ack)
                } else if flush > 1 && status == 0x65 {
                    Some(Phase::Flush)
                } else {
                    None
                };
                assert_eq!(
                    result,
                    failed.map_or(
                        Ok(if publication && pre > 1 && status == 0x65 {
                            NvStatus(0x65)
                        } else {
                            NvStatus::OK
                        }),
                        |phase| Err(Error::Executed {
                            phase,
                            status: NvStatus(status)
                        })
                    )
                );
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(std::format!("../../target/gp106-sec2-tlb/tlb-{index}.txt"));
                let original: Vec<_> = fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| {
                        let f: Vec<_> = line.split_whitespace().collect();
                        (
                            f[0].into(),
                            u32::from_str_radix(f[1], 16).unwrap(),
                            u32::from_str_radix(f[2], 16).unwrap(),
                        )
                    })
                    .collect();
                assert_eq!(bus.events, original);
                for fail in 1..=original.len() {
                    let mut bus = Bus::new(space, ack, flush, status);
                    bus.flush_delay = pre;
                    bus.fail = Some(fail);
                    assert_eq!(
                        run(&mut bus, &mapping, publication),
                        Err(Error::Service(NvStatus(0x40)))
                    );
                    assert_eq!(bus.events, original[..fail]);
                }
                index += 1;
            }
        }
    }
}

fn run(bus: &mut Bus, mapping: &Mapping, publication: bool) -> Result<NvStatus, Error> {
    if publication {
        publish(bus, mapping).map(|s| s.pre_flush)
    } else {
        invalidate(bus, mapping).map(|()| NvStatus::OK)
    }
}
