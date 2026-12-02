extern crate std;
use super::super::registers::RegisterIo;
use super::*;
use std::{collections::BTreeMap, fs, string::String, vec::Vec};

#[derive(Clone, Copy)]
struct Case {
    mc: u32,
    ctl: u32,
    create: u32,
    map: u32,
    delay: u32,
    status: u32,
}
const CASES: [Case; 6] = [
    Case {
        mc: 0x70,
        ctl: 0,
        create: 0,
        map: 0,
        delay: 0,
        status: 0,
    },
    Case {
        mc: 0,
        ctl: 0x40,
        create: 0,
        map: 0,
        delay: 2,
        status: 0,
    },
    Case {
        mc: 0x70,
        ctl: 0,
        create: 0x51,
        map: 0,
        delay: 0,
        status: 0,
    },
    Case {
        mc: 0x70,
        ctl: 0,
        create: 0,
        map: 0x1f,
        delay: 0,
        status: 0,
    },
    Case {
        mc: 0x70,
        ctl: 0,
        create: 0,
        map: 0,
        delay: 3,
        status: 0x65,
    },
    Case {
        mc: 0x70,
        ctl: 0,
        create: 0,
        map: 0,
        delay: 2,
        status: 7,
    },
];
struct Bus {
    registers: BTreeMap<u32, u32>,
    events: Vec<(String, u32, u32)>,
    case: Case,
    started: bool,
    request: bool,
    checks: u32,
    fail: Option<usize>,
}
impl Bus {
    fn new(case: Case) -> Self {
        Self {
            registers: [
                (0x80, case.mc),
                (0x20c, 0x20000000),
                (0x200, 0x100),
                (0x873c0, 0x200),
                (0x8712c, 0xca0e1136),
                (0x87040, 0x71),
                (0x87048, 0x103),
                (0x87004, 0x200),
                (0x87108, 0x100),
                (0x87100, case.ctl),
                (0x87604, 0xff),
                (0x87090, 0x1234),
                (0x870a4, 0xff00),
                (0x87058, 0x100),
            ]
            .into(),
            events: Vec::new(),
            case,
            started: false,
            request: false,
            checks: 0,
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
            0x87008 => 8,
            0x870dc => {
                if self.request {
                    0x5000
                } else {
                    0
                }
            }
            0x87100 if self.started => {
                if self.checks >= self.case.delay {
                    0x10
                } else {
                    0
                }
            }
            _ => *self.registers.get(&address).unwrap_or(&0),
        };
        self.event("r", address, value)?;
        Ok(value)
    }
    fn write32(&mut self, address: u32, value: u32) -> Result<(), NvStatus> {
        self.event("w", address, value)?;
        self.registers.insert(address, value);
        match address {
            0x870a4 => self.request = true,
            0x87058 => self.request = false,
            0x87100 | 0x87130 => self.started = true,
            _ => {}
        }
        Ok(())
    }
}
impl control::Io for Bus {
    type Timer = ();
    fn timeout_start(&mut self) -> Result<(), NvStatus> {
        self.checks = 0;
        self.event("t", 0, 0)
    }
    fn timeout_check(&mut self, _: &mut (), line: u32) -> Result<NvStatus, NvStatus> {
        self.checks += 1;
        let value = if line == 0x76 { self.case.status } else { 0 };
        self.event("c", line, value)?;
        Ok(NvStatus(value))
    }
    fn delay_us(&mut self, us: u32) -> Result<(), NvStatus> {
        self.event("d", us, 0)
    }
}
impl control::Retire for Bus {
    fn unmap_image(&mut self) -> Result<(), NvStatus> {
        self.event("unmap", 0, 0)
    }
    fn unpin_space(&mut self) -> Result<(), NvStatus> {
        self.event("unpin", 0, 0)
    }
    fn destroy_space(&mut self) -> Result<(), NvStatus> {
        self.event("destroy", 0, 0)
    }
    fn release_instance(&mut self) -> Result<(), NvStatus> {
        self.event("release", 0, 0)?;
        self.event("descriptor", 0, 0)?;
        self.event("free", 0, 0)
    }
}
impl Services for Bus {
    fn create_space(&mut self) -> Result<NvStatus, NvStatus> {
        self.event("create", 0, self.case.create)?;
        Ok(NvStatus(self.case.create))
    }
    fn map_image(&mut self) -> Result<NvStatus, NvStatus> {
        self.event("map", 0x1000, self.case.map)?;
        Ok(NvStatus(self.case.map))
    }
}
fn inputs() -> control::ResetInputs {
    control::ResetInputs {
        enable_mask: 1 << 14,
        boot0: 0x136000a1,
        interrupt_managed: true,
    }
}
fn mapping() -> Mapping {
    Mapping::new(
        [0x3fded000, 0x1000, 0x2000, 0x3000, 0x4000, 0x5000],
        0x800000,
        0x4000,
    )
    .unwrap()
}
fn descriptor() -> [u8; 0x54] {
    let mut bytes = [0; 0x54];
    bytes[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());
    bytes[0x24..0x2c].copy_from_slice(&0x1000u64.to_le_bytes());
    bytes[0x40..0x48].copy_from_slice(&0x1200u64.to_le_bytes());
    bytes
}

#[test]
#[ignore = "run tools/gp106/check.sh run"]
fn original_gp106_mapped_hs_runner_and_failure_prefixes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let code = fs::read(root.join("gp106-acr/loader-code.bin")).unwrap();
    let header = fs::read(root.join("gp106-acr/loader-header.bin")).unwrap();
    let entry = u32::from_le_bytes(header[..4].try_into().unwrap());
    let bytes = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    let loader = boot::Loader::new(&code[..bytes], entry, 4096).unwrap();
    let mut failure_count = 0;
    for (index, case) in CASES.into_iter().enumerate() {
        let expected: Vec<_> =
            fs::read_to_string(root.join(std::format!("gp106-sec2-run/run-{index}.txt")))
                .unwrap()
                .lines()
                .map(|line| {
                    let f: Vec<_> = line.split_whitespace().collect();
                    (
                        String::from(f[0]),
                        u32::from_str_radix(f[1], 16).unwrap(),
                        u32::from_str_radix(f[2], 16).unwrap(),
                    )
                })
                .collect();
        let mut bus = Bus::new(case);
        let mut state = State::new();
        let mut fields = control::ResetFields::default();
        let result = run(
            &mut bus,
            &mut state,
            &mut fields,
            inputs(),
            &mapping(),
            &descriptor(),
            &loader,
        );
        let status = case.create | case.map;
        if status != 0 {
            assert_eq!(result, Err(Error::Executed(NvStatus(status))));
        } else {
            assert_eq!(result, Ok(NvStatus(case.status)));
        }
        assert_eq!(bus.events, expected, "case {index}");
        assert_eq!(state.resources.running, case.status != 0);
        assert_eq!(state.resources.mapped, case.status != 0);
        assert_eq!(state.irq_restored, status == 0);
        assert_eq!(
            bus.registers[&(boot::BASE + 4)],
            if status == 0 { 0x200 } else { 0 }
        );
        let count = bus.events.len();
        assert_eq!(
            run(
                &mut bus,
                &mut state,
                &mut fields,
                inputs(),
                &mapping(),
                &descriptor(),
                &loader
            ),
            Err(Error::State)
        );
        assert_eq!(bus.events.len(), count);
        for fail in 1..=expected.len() {
            let mut bus = Bus::new(case);
            bus.fail = Some(fail);
            let mut state = State::new();
            assert!(run(
                &mut bus,
                &mut state,
                &mut control::ResetFields::default(),
                inputs(),
                &mapping(),
                &descriptor(),
                &loader
            )
            .is_err());
            let failed = &expected[fail - 1];
            let irq_restore = (String::from("w"), boot::BASE + 4, 0x200);
            assert_eq!(
                bus.events[..fail],
                expected[..fail],
                "case {index}, fail {fail}"
            );
            let restored = state.saved_irq.is_some() && *failed != irq_restore;
            assert_eq!(state.irq_restored, restored);
            if restored {
                assert_eq!(bus.events[fail..], [irq_restore]);
                assert_eq!(bus.registers[&(boot::BASE + 4)], 0x200);
            } else {
                assert_eq!(bus.events.len(), fail);
            }
            // Once CPU start is attempted, an uncertain transport result
            // must keep running ownership until explicit halt recovery.
            if expected[fail - 1].0 == "w" && [0x87100, 0x87130].contains(&expected[fail - 1].1) {
                assert!(state.resources.running);
            }
            if failed.0 == "unpin" {
                assert!(state.resources.running && state.resources.pinned);
                assert!(!state.resources.mapped);
                let retry_at = bus.events.len();
                assert_eq!(state.finish(&mut bus), Ok(NvStatus::OK));
                assert!(!state.resources.running && !state.resources.instance);
                assert!(state.irq_restored);
                assert_eq!(bus.registers[&(boot::BASE + 4)], 0x200);
                assert!(!bus.events[retry_at..]
                    .iter()
                    .any(|event| event.0 == "unmap"));
            } else if state.saved_irq.is_some() && !restored {
                // The restore itself failed after halt and retirement.
                assert_eq!(state.finish(&mut bus), Ok(NvStatus(case.status)));
                assert!(state.irq_restored);
                assert_eq!(bus.registers[&(boot::BASE + 4)], 0x200);
            }
            failure_count += 1;
        }
    }
    std::println!("6 original runner traces, {failure_count} service failure prefixes");
}

#[test]
fn invalid_dma_index_never_submits_or_touches_registers() {
    let loader = boot::Loader::new(&[0; 256], 0, 64).unwrap();
    let mut bus = Bus::new(CASES[0]);
    let mut state = State::new();
    assert_eq!(
        run(
            &mut bus,
            &mut state,
            &mut control::ResetFields::default(),
            inputs(),
            &mapping(),
            &[0; 0x54],
            &loader
        ),
        Err(Error::State)
    );
    assert!(!state.submitted);
    assert!(bus.events.is_empty());
    assert_eq!(
        run(
            &mut bus,
            &mut state,
            &mut control::ResetFields::default(),
            control::ResetInputs {
                enable_mask: 0,
                ..inputs()
            },
            &mapping(),
            &descriptor(),
            &loader
        ),
        Err(Error::EnableMask)
    );
    assert!(!state.submitted);
    assert!(bus.events.is_empty());
    let mut fields = control::ResetFields {
        word_582: 1,
        ..Default::default()
    };
    assert_eq!(
        run(
            &mut bus,
            &mut state,
            &mut fields,
            inputs(),
            &mapping(),
            &descriptor(),
            &loader
        ),
        Err(Error::Executed(NvStatus(0x63)))
    );
    assert!(!state.submitted);
    assert!(bus.events.is_empty());
    state.resources.space = true;
    assert_eq!(
        run(
            &mut bus,
            &mut state,
            &mut control::ResetFields::default(),
            inputs(),
            &mapping(),
            &descriptor(),
            &loader
        ),
        Err(Error::State)
    );
    assert!(bus.events.is_empty());
}
