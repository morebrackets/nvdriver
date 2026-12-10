extern crate std;

use super::*;
use std::collections::BTreeMap;
use std::vec::Vec;

// Native 405 MHz snapshot for GPC and HUBK07. HUBK06 comes from the
// initial stock guest transition at raw BAR0 lines 341489–341518.
const BASELINE: &[(u32, u32)] = &[
    (0x000000, 0x117000a2),
    (0x020340, 0x60),
    (0x020344, 0x3a),
    (0x137000, 0x10000),
    (0x137004, 0x21208),
    (0x13700c, 0x02000000),
    (0x137010, 0x1910),
    (0x137014, 0xe6001e00),
    (0x13701c, 0x41001f12),
    (0x1328a0, 0x01010012),
    (0x137120, 3),
    (0x137140, 0x87100606),
    (0x137160, 3),
    (0x1371d0, 0x81200202),
    (0x137100, 0),
    (0x137040, 0x10000),
    (0x137044, 0x14a1d),
    (0x137128, 3),
    (0x137148, 0x81200202),
    (0x137168, 0x20000003),
    (0x1371d8, 0x81200202),
    (0x1370e0, 0x10000),
    (0x1370e4, 0x14a01),
    (0x13713c, 3),
    (0x13715c, 0x81200202),
    (0x13717c, 0x20000003),
    (0x13726c, 0x81200202),
];

// Stock 580.178.04 native-state Unicorn replay for PWM/GPC and stock
// guest trace for HUBK07/HUBK06. Other members of the stock P-state
// batch have separate clock owners and are outside this test.
const INITIAL_WRITES: &[(u32, u32)] = &[
    (0x020340, 0x60),
    (0x020344, 0x80000048),
    (0x137140, 0x87100606),
    (0x137120, 0x3),
    (0x137004, 0x21208),
    (0x13701c, 0x41001f12),
    (0x137014, 0xe6001e80),
    (0x137010, 0xe10),
    (0x137014, 0xe6001e00),
    (0x137014, 0xe6001e80),
    (0x137010, 0xe19),
    (0x137014, 0xe6001e00),
    (0x137014, 0xe6001e00),
    (0x137000, 0x10001),
    (0x137000, 0x10021),
    (0x137000, 0x10025),
    (0x137100, 0x1),
    (0x137160, 0x10000003),
    (0x137004, 0x11208),
    (0x137014, 0xe6001e80),
    (0x137010, 0xe19),
    (0x137014, 0xe6001e00),
    (0x13701c, 0x41401f12),
    (0x13700c, 0x02000800),
    (0x137004, 0x12408),
    (0x13701c, 0xc1401f12),
    (0x13700c, 0x02000808),
    (0x13701c, 0x41401f12),
    (0x13701c, 0x41001f12),
    (0x137148, 0x81200202),
    (0x137128, 3),
    (0x137044, 0x12c13),
    (0x137040, 0x10001),
    (0x137040, 0x10005),
    (0x137100, 0x5),
    (0x137168, 0x30000003),
    (0x13715c, 0x81200202),
    (0x13713c, 3),
    (0x1370e4, 0x1220f),
    (0x1370e0, 0x10001),
    (0x1370e0, 0x10005),
    (0x13726c, 0x81200002),
    (0x13717c, 0x60000003),
    (0x13717c, 0x60000103),
];

const LIVE_COMPLETION: u32 = 0x0108_0f24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Read(u32, u32),
    Write(u32, u32),
}

struct Io {
    regs: BTreeMap<u32, u32>,
    events: Vec<Event>,
    unlocked: Option<u32>,
    completion: u32,
    drop_write: Option<(u32, u32)>,
    fail_after_write: Option<usize>,
    write_count: usize,
    /// Fail this read (numbered from 1) without returning a value.
    fail_read: Option<usize>,
    read_count: usize,
    /// On the nth read (from 1) of a register, return this value instead (not stored).
    read_once: Option<(u32, usize, u32)>,
    reads_of: BTreeMap<u32, usize>,
}

impl Default for Io {
    fn default() -> Self {
        Self {
            regs: BASELINE.iter().copied().collect(),
            events: Vec::new(),
            unlocked: None,
            completion: LIVE_COMPLETION,
            drop_write: None,
            fail_after_write: None,
            write_count: 0,
            fail_read: None,
            read_count: 0,
            read_once: None,
            reads_of: BTreeMap::new(),
        }
    }
}

impl Io {
    /// The low byte follows the live N (SAFry76, #245 7567213117; stock captures): the default
    /// completion echoes whatever N the update applied; any other value models a stuck one.
    fn echo(&self) -> u32 {
        if self.completion == LIVE_COMPLETION {
            (LIVE_COMPLETION & !0xff) | ((self.regs[&GPC_COEFF] >> 8) & 0xff)
        } else {
            self.completion
        }
    }
}

impl RegisterIo for Io {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.read_count += 1;
        if self.fail_read == Some(self.read_count) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut value = self.regs[&offset];
        let nth = self.reads_of.entry(offset).or_insert(0);
        *nth += 1;
        if let Some((register, n, once)) = self.read_once {
            if register == offset && n == *nth {
                value = once;
            }
        }
        if matches!(offset, GPC_PLL | HUBK07_PLL | HUBK06_PLL)
            && value & PLL_ENABLE != 0
            && self.unlocked != Some(offset)
        {
            value |= PLL_LOCKED;
        }
        if offset == GPC_COMPLETION && self.regs[&GPC_UPDATE] & UPDATE_TRIGGER != 0 {
            value = self.echo();
            // The echo persists after the trigger clears (bit 24 stays set; SAFry76).
            self.regs.insert(GPC_COMPLETION, value);
        }
        self.events.push(Event::Read(offset, value));
        Ok(value)
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.events.push(Event::Write(offset, value));
        self.write_count += 1;
        if self.drop_write != Some((offset, value)) {
            let reg = self.regs.get_mut(&offset).unwrap();
            *reg = match offset {
                GPC_PLL | HUBK07_PLL | HUBK06_PLL => value & !PLL_LOCKED,
                PWM_DUTY => value & !PWM_PENDING,
                _ => value,
            };
        }
        if self.fail_after_write == Some(self.write_count) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

fn run(io: &mut Io) -> Result<SavedGraphicsClock, BoostError> {
    boost_gm107_p0(io, 0x1380, 0x3751_3842, |_| {})
}

fn assert_fallback(io: &Io) {
    for offset in [
        MUX,
        GPC_SOURCE,
        HUBK07_SOURCE,
        HUBK06_SOURCE,
        GPC_DIVIDER,
        HUBK07_DIVIDER,
        HUBK06_DIVIDER,
        GPC_PLL,
        HUBK07_PLL,
        HUBK06_PLL,
        GPC_UPDATE,
        GPC_DETECTOR_CONTROL,
        PWM_DUTY,
    ] {
        let expected = BASELINE.iter().find(|&&(key, _)| key == offset).unwrap().1;
        assert_eq!(io.regs[&offset], expected, "{offset:#x}");
    }
}

fn index(events: &[Event], event: Event) -> usize {
    events.iter().position(|item| *item == event).unwrap()
}

#[test]
fn first_point_matches_stock_order_and_restores_fallback_before_voltage() {
    let mut io = Io::default();
    let mut delays = Vec::new();
    let saved = boost_gm107_p0(&mut io, 0x1380, 0x3751_3842, |us| delays.push(us)).unwrap();
    let writes: Vec<_> = io
        .events
        .iter()
        .filter_map(|event| match *event {
            Event::Write(offset, value) => Some((offset, value)),
            Event::Read(..) => None,
        })
        .collect();
    assert_eq!(writes, INITIAL_WRITES);
    assert_eq!(delays, [VOLTAGE_SETTLE_US, GPC_ENABLE_DELAY_US, 1]);
    for (control, route, selected) in [
        (GPC_PLL, MUX, 1),
        (HUBK07_PLL, MUX, 5),
        (HUBK06_PLL, HUBK06_SOURCE, 0x60000103),
    ] {
        let select = index(&io.events, Event::Write(route, selected));
        assert!(io.events[..select].iter().any(
            |event| matches!(*event, Event::Read(o, v) if o == control && v & PLL_LOCKED != 0)
        ));
    }

    io.events.clear();
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    assert_fallback(&io);
    let voltage = index(&io.events, Event::Write(PWM_DUTY, PWM_PENDING | BOOT_DUTY));
    for (source, value, ctl) in [
        (HUBK06_SOURCE, 0x20000003, HUBK06_PLL),
        (HUBK07_SOURCE, 0x20000003, HUBK07_PLL),
        (GPC_SOURCE, 3, GPC_PLL),
    ] {
        let fallback = index(&io.events, Event::Read(source, value));
        let disabled = index(&io.events, Event::Read(ctl, PLL_IDLE));
        assert!(fallback < disabled && disabled < voltage);
    }
    assert!(index(&io.events, Event::Read(MUX, 0)) < voltage);
}

// Stock down path from the native 405 MHz entry: `_nv020801rm` replay `offline_fallback_retune`
// (`native_complete` writer and divider writes), the same sequence both QEMU captures show.
// Oracle: check-stock-clock-entry-states.py, h4rm0n1c/nvdriver@0c2173f81a7b (needs the
// board's VBIOS, which is not in this tree).
const STOCK_DOWN_WRITES: &[(u32, u32)] = &[
    (0x13701c, 0x41401f12),
    (0x13700c, 0x02000008),
    (0x137004, 0x11208),
    (0x13701c, 0xc1401f12),
    (0x13700c, 0x02000000),
    (0x13701c, 0x41401f12),
    (0x13701c, 0x41001f12),
    (0x137014, 0xe6001e80),
    (0x137010, 0xe10),
    (0x137014, 0xe6001e00),
    (0x137004, 0x21208),
];

fn writes(io: &Io) -> Vec<(u32, u32)> {
    io.events
        .iter()
        .filter_map(|event| match *event {
            Event::Write(offset, value) => Some((offset, value)),
            Event::Read(..) => None,
        })
        .collect()
}

#[test]
fn restore_slides_the_gpc_pll_back_to_its_entry_state_like_stock() {
    let mut io = Io::default();
    let saved = run(&mut io).unwrap();
    io.events.clear();
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    assert_fallback(&io);
    let all = writes(&io);
    let start = all
        .iter()
        .position(|&write| write == STOCK_DOWN_WRITES[0])
        .unwrap();
    assert_eq!(
        &all[start..start + STOCK_DOWN_WRITES.len()],
        STOCK_DOWN_WRITES
    );
    // The slide runs while the GPC PLL is still selected, before the route and mux change.
    let deselect = all
        .iter()
        .position(|&(offset, _)| offset == GPC_SOURCE)
        .unwrap();
    assert!(start + STOCK_DOWN_WRITES.len() <= deselect);
    assert_eq!(io.regs[&GPC_COEFF], 0x21208);
    assert_eq!(io.regs[&GPC_SDM], 0x0200_0000);
    assert_eq!(io.regs[&GPC_DETECTOR_SCALE], 0xe10);
}

#[test]
fn a_restored_gpu_boosts_again_with_a_fresh_completion() {
    let mut io = Io::default();
    let saved = run(&mut io).unwrap();
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    io.events.clear();
    let saved = run(&mut io).unwrap();
    assert_eq!(writes(&io), INITIAL_WRITES);
    // The update's completion is polled only after this boost's own trigger.
    let trigger = index(&io.events, Event::Write(GPC_UPDATE, 0xc140_1f12));
    let done = io
        .events
        .iter()
        .position(|event| matches!(event, Event::Read(GPC_COMPLETION, value) if value & UPDATE_DONE != 0 && value & 0xff == GPC_N))
        .unwrap();
    assert!(trigger < done);
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    assert_eq!(io.regs[&GPC_COEFF], 0x21208);
}

#[test]
fn a_down_slide_without_completion_keeps_the_pll_selected_and_the_state_saved() {
    let mut io = Io::default();
    let saved = run(&mut io).unwrap();
    // Stock's `native_expired`: the same writes as the completed slide without the P = 2
    // write, status 0x65.
    io.completion = 0x0101_0024;
    io.events.clear();
    let failed = restore_gm107_p0(&mut io, saved, |_| {}).unwrap_err();
    assert_eq!(
        failed.cause,
        ClockError::Timeout {
            offset: GPC_COMPLETION
        }
    );
    assert_eq!(failed.saved.slide, Slide::Unconfirmed);
    let all = writes(&io);
    let start = all.iter().position(|&w| w == STOCK_DOWN_WRITES[0]).unwrap();
    let expired = &STOCK_DOWN_WRITES[..STOCK_DOWN_WRITES.len() - 1];
    assert_eq!(&all[start..], expired);
    assert_eq!(io.regs[&GPC_COEFF], 0x11208);
    assert_eq!(io.regs[&GPC_UPDATE] & (UPDATE_SETUP | UPDATE_TRIGGER), 0);
    assert_eq!(io.regs[&MUX] & GPC_MUX_BIT, GPC_MUX_BIT);
    assert_eq!(io.regs[&PWM_DUTY], BOOST_DUTY);

    // A retry with still no echo runs the update again and fails again: the coefficient
    // register already holding the entry N is not taken as a completed slide.
    io.events.clear();
    let failed = restore_gm107_p0(&mut io, failed.saved, |_| {}).unwrap_err();
    assert_eq!(
        failed.cause,
        ClockError::Timeout {
            offset: GPC_COMPLETION
        }
    );
    assert_eq!(failed.saved.slide, Slide::Unconfirmed);
    assert!(io.events.contains(&Event::Write(GPC_UPDATE, 0xc140_1f12)));
    assert_eq!(io.regs[&MUX] & GPC_MUX_BIT, GPC_MUX_BIT);

    // With the completion now echoing the entry N, the retry finishes the restore.
    io.completion = LIVE_COMPLETION;
    restore_gm107_p0(&mut io, failed.saved, |_| {}).unwrap();
    assert_fallback(&io);
    assert_eq!(io.regs[&GPC_COEFF], 0x21208);
}

#[test]
fn a_late_completion_is_confirmed_without_a_second_update() {
    let mut io = Io::default();
    let saved = run(&mut io).unwrap();
    io.completion = 0x0101_0024;
    let failed = restore_gm107_p0(&mut io, saved, |_| {}).unwrap_err();
    // The update completes after the poll gave up: the echo now shows the entry N.
    io.regs.insert(GPC_COMPLETION, 0x0108_0f12);
    io.completion = LIVE_COMPLETION;
    io.events.clear();
    restore_gm107_p0(&mut io, failed.saved, |_| {}).unwrap();
    assert!(!io.events.contains(&Event::Write(GPC_UPDATE, 0xc140_1f12)));
    assert_eq!(io.regs[&GPC_COEFF], 0x21208);
}

#[test]
fn an_unlocked_pll_is_never_selected() {
    for (control, route, selected) in [
        (GPC_PLL, MUX, 1),
        (HUBK07_PLL, MUX, 5),
        (HUBK06_PLL, HUBK06_SOURCE, 0x60000103),
    ] {
        let mut io = Io {
            unlocked: Some(control),
            ..Io::default()
        };
        assert_eq!(
            run(&mut io).unwrap_err(),
            BoostError::Transition {
                cause: ClockError::Timeout { offset: control },
                recovery: Ok(()),
            }
        );
        assert!(!io.events.contains(&Event::Write(route, selected)));
        assert_fallback(&io);
    }
}

#[test]
fn absent_or_stale_coefficient_completion_recovers_the_gpc_route() {
    for completion in [0x00080f12, 0x01010012] {
        let mut io = Io {
            completion,
            ..Io::default()
        };
        assert_eq!(
            run(&mut io).unwrap_err(),
            BoostError::Transition {
                cause: ClockError::Timeout {
                    offset: GPC_COMPLETION
                },
                recovery: Ok(()),
            }
        );
        assert!(!io
            .events
            .contains(&Event::Write(HUBK07_PLL, PLL_IDLE | PLL_ENABLE)));
        assert!(!io.events.contains(&Event::Write(GPC_SDM, 0x0200_0808)));
        assert_eq!(io.regs[&GPC_UPDATE] & (UPDATE_TRIGGER | UPDATE_SETUP), 0);
        assert_fallback(&io);
    }
}

#[test]
fn incomplete_fallback_keeps_voltage_raised_and_can_retry() {
    let mut io = Io {
        completion: 0,
        drop_write: Some((MUX, 0)),
        ..Io::default()
    };
    let BoostError::Transition {
        cause,
        recovery: Err(RestoreError {
            cause: recovery,
            saved,
        }),
    } = run(&mut io).unwrap_err()
    else {
        panic!("expected failed automatic restore");
    };
    assert_eq!(
        cause,
        ClockError::Timeout {
            offset: GPC_COMPLETION
        }
    );
    assert_eq!(
        recovery,
        ClockError::Readback {
            offset: MUX,
            value: 1
        }
    );
    assert_eq!(io.regs[&PWM_DUTY], BOOST_DUTY);
    assert_ne!(io.regs[&GPC_PLL] & PLL_ENABLE, 0);

    let failed = restore_gm107_p0(&mut io, saved, |_| {}).unwrap_err();
    assert_eq!(failed.cause, recovery);
    assert_eq!(io.regs[&PWM_DUTY], BOOST_DUTY);

    io.drop_write = None;
    restore_gm107_p0(&mut io, failed.saved, |_| {}).unwrap();
    assert_fallback(&io);
}

#[test]
fn dropped_gpc_cleanup_keeps_voltage_raised_and_can_retry() {
    let detector_enable = INITIAL_WRITES
        .iter()
        .position(|&(offset, value)| {
            offset == GPC_DETECTOR_CONTROL && value & DETECTOR_WRITE_ENABLE != 0
        })
        .unwrap();
    for (offset, cleared, armed, fail_after_write, transition_error) in [
        (
            GPC_UPDATE,
            0x4100_1f12,
            0xc140_1f12,
            None,
            ClockError::Timeout {
                offset: GPC_COMPLETION,
            },
        ),
        (
            GPC_DETECTOR_CONTROL,
            0xe600_1e00,
            0xe600_1e80,
            Some(detector_enable + 1),
            ClockError::Register {
                offset: GPC_DETECTOR_CONTROL,
                status: NvStatus::INVALID_ARGUMENT,
            },
        ),
    ] {
        let mut io = Io {
            completion: 0,
            drop_write: Some((offset, cleared)),
            fail_after_write,
            ..Io::default()
        };
        let BoostError::Transition {
            cause,
            recovery: Err(recovery),
        } = run(&mut io).unwrap_err()
        else {
            panic!("expected failed automatic restore for {offset:#x}");
        };
        assert_eq!(cause, transition_error);
        assert_eq!(
            recovery.cause,
            ClockError::Readback {
                offset,
                value: armed,
            }
        );
        assert_eq!(io.regs[&PWM_DUTY], BOOST_DUTY);

        io.drop_write = None;
        restore_gm107_p0(&mut io, recovery.saved, |_| {}).unwrap();
        assert_fallback(&io);
    }
}

#[test]
fn a_reported_write_failure_may_have_reached_the_device() {
    for write_count in 1..=INITIAL_WRITES.len() {
        let mut io = Io {
            fail_after_write: Some(write_count),
            ..Io::default()
        };
        let (offset, _) = INITIAL_WRITES[write_count - 1];
        assert_eq!(
            run(&mut io).unwrap_err(),
            BoostError::Transition {
                cause: ClockError::Register {
                    offset,
                    status: NvStatus::INVALID_ARGUMENT
                },
                recovery: Ok(()),
            },
            "write {write_count}"
        );
        assert_fallback(&io);
    }
}

#[test]
fn retained_hub_route_and_other_mux_bits_survive_restore() {
    let other_mux = 1 << 1;
    let mut io = Io::default();
    io.regs.insert(MUX, other_mux);
    io.regs.insert(HUBK06_SOURCE, 0x6000_0003);
    io.regs.insert(HUBK06_DIVIDER, 0x8120_0002);
    let saved = run(&mut io).unwrap();
    assert_eq!(io.regs[&MUX], other_mux | GPC_MUX_BIT | HUBK07_MUX_BIT);
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    assert_eq!(io.regs[&MUX], other_mux);
    assert_eq!(io.regs[&HUBK06_SOURCE], 0x6000_0003);
    assert_eq!(io.regs[&HUBK06_DIVIDER], 0x8120_0002);
    assert_eq!(io.regs[&PWM_DUTY], BOOT_DUTY);
}

#[test]
fn bus_error_and_unrecognized_baseline_fail_closed() {
    let mut io = Io {
        completion: 0xbad0_0100,
        ..Io::default()
    };
    assert_eq!(
        run(&mut io).unwrap_err(),
        BoostError::Transition {
            cause: ClockError::Readback {
                offset: GPC_COMPLETION,
                value: 0xbad0_0100
            },
            recovery: Ok(()),
        }
    );
    assert_fallback(&io);
    assert_eq!(
        boost_gm107_p0(&mut io, 0x13bd, 0x1160_10de, |_| {}).unwrap_err(),
        BoostError::Preflight(ClockError::UnsupportedBoard)
    );
    io = Io::default();
    io.regs.insert(HUBK06_SOURCE, 0xbad0_0100);
    assert_eq!(
        run(&mut io).unwrap_err(),
        BoostError::Preflight(ClockError::Readback {
            offset: HUBK06_SOURCE,
            value: 0xbad0_0100
        })
    );
    assert_eq!(io.write_count, 0);
}

// Stock `_nv020801rm` Unicorn replay (check-stock-clock-entry-states.py,
// h4rm0n1c/nvdriver@0c2173f81a7b) from native entry states with different latched N, limits
// and detector scale.
// Only the GPC writes that differ from INITIAL_WRITES are listed, by index.
const ENTRY_LATCHED_21408: (&[(u32, u32)], &[(usize, u32, u32)]) = (
    &[
        (0x137004, 0x21408),
        (0x13701c, 0x41001c14),
        (0x137010, 0xe19),
        (0x1328a0, 0x1010014),
    ],
    &[
        (4, 0x137004, 0x21408),
        (5, 0x13701c, 0x41001c14),
        (7, 0x137010, 0xe19),
        (18, 0x137004, 0x11408),
        (22, 0x13701c, 0x41401c14),
        (25, 0x13701c, 0xc1401c14),
        (27, 0x13701c, 0x41401c14),
        (28, 0x13701c, 0x41001c14),
    ],
);
const ENTRY_LATCHED_N_ONLY: (&[(u32, u32)], &[(usize, u32, u32)]) = (
    &[
        (0x137004, 0x21408),
        (0x13701c, 0x41001c14),
        (0x1328a0, 0x1010014),
    ],
    &[
        (4, 0x137004, 0x21408),
        (5, 0x13701c, 0x41001c14),
        (18, 0x137004, 0x11408),
        (22, 0x13701c, 0x41401c14),
        (25, 0x13701c, 0xc1401c14),
        (27, 0x13701c, 0x41401c14),
        (28, 0x13701c, 0x41001c14),
    ],
);
const ENTRY_SCALE_ONLY: (&[(u32, u32)], &[(usize, u32, u32)]) =
    (&[(0x137010, 0xe19)], &[(7, 0x137010, 0xe19)]);

#[test]
fn latched_entry_states_match_the_stock_transition() {
    for (entry, differences) in [ENTRY_LATCHED_21408, ENTRY_LATCHED_N_ONLY, ENTRY_SCALE_ONLY] {
        let mut io = Io::default();
        for &(offset, value) in entry {
            io.regs.insert(offset, value);
        }
        let mut expected = INITIAL_WRITES.to_vec();
        for &(at, offset, value) in differences {
            assert_eq!(expected[at].0, offset);
            expected[at].1 = value;
        }
        let _saved = run(&mut io).unwrap();
        let writes: Vec<_> = io
            .events
            .iter()
            .filter_map(|event| match *event {
                Event::Write(offset, value) => Some((offset, value)),
                Event::Read(..) => None,
            })
            .collect();
        assert_eq!(writes, expected);
        assert_eq!(io.regs[&GPC_COEFF], 0x12408);
    }
}

#[test]
fn latched_target_n_and_other_m_are_refused_before_any_write() {
    for coeff in [0x12408, 0x22408, 0x21209] {
        let mut io = Io::default();
        io.regs.insert(GPC_COEFF, coeff);
        assert!(matches!(
            run(&mut io),
            Err(BoostError::Preflight(ClockError::Readback {
                offset: GPC_COEFF,
                ..
            }))
        ));
        assert!(!io
            .events
            .iter()
            .any(|event| matches!(event, Event::Write(..))));
    }
}

// Restoration contract under uncertain write outcomes (#1201 review). A restore that reports
// success must leave every register as an uninterrupted restore does, whichever single write
// failed first and whether that write reached the device.

fn boosted() -> (Io, SavedGraphicsClock) {
    let mut io = Io::default();
    let saved = run(&mut io).unwrap();
    (io, saved)
}

/// The writes of an uninterrupted restore, numbered as the mock numbers them, and the
/// registers it leaves.
fn clean_restore() -> (Vec<(usize, (u32, u32))>, BTreeMap<u32, u32>) {
    let (mut io, saved) = boosted();
    let first = io.write_count;
    io.events.clear();
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    let numbered = writes(&io)
        .into_iter()
        .enumerate()
        .map(|(index, write)| (first + index + 1, write))
        .collect();
    (numbered, io.regs)
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    /// The write reached the device and then reported an error.
    AppliedThenError,
    /// The write reported an error and did not reach the device.
    ErrorNotApplied,
}

/// Restore with one write failing, then retry without failures until restore succeeds.
fn restore_after(number: usize, write: (u32, u32), failure: Failure) -> (Io, usize) {
    let (mut io, saved) = boosted();
    io.fail_after_write = Some(number);
    if let Failure::ErrorNotApplied = failure {
        io.drop_write = Some(write);
    }
    let mut pending = restore_gm107_p0(&mut io, saved, |_| {})
        .expect_err("the injected write error must be reported")
        .saved;
    io.fail_after_write = None;
    io.drop_write = None;
    for attempt in 1..=3 {
        match restore_gm107_p0(&mut io, pending, |_| {}) {
            Ok(()) => return (io, attempt),
            Err(error) => pending = error.saved,
        }
    }
    panic!("restore never completed after a failure at write {number} {write:x?} ({failure:?})");
}

#[test]
fn a_restore_that_reports_success_after_a_write_failure_is_complete() {
    let (writes, clean) = clean_restore();
    let mut incomplete = Vec::new();
    for &(number, write) in &writes {
        for failure in [Failure::AppliedThenError, Failure::ErrorNotApplied] {
            let (io, _) = restore_after(number, write, failure);
            let differing: Vec<(u32, u32, u32)> = clean
                .iter()
                .filter(|(offset, value)| io.regs[offset] != **value)
                .map(|(&offset, &value)| (offset, io.regs[&offset], value))
                .collect();
            if !differing.is_empty() {
                incomplete.push((write, failure, differing));
            }
        }
    }
    assert!(
        incomplete.is_empty(),
        "restore reported success with registers differing from a clean restore \
         ((register, got, expected)): {incomplete:#x?}"
    );
}

#[test]
fn a_restore_that_reports_success_after_a_read_failure_is_complete() {
    let (_, clean) = clean_restore();
    let (mut io, saved) = boosted();
    let first = io.read_count;
    restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
    let reads = io.read_count - first;
    let mut incomplete = Vec::new();
    for number in first + 1..=first + reads {
        let (mut io, saved) = boosted();
        io.fail_read = Some(number);
        let mut pending = match restore_gm107_p0(&mut io, saved, |_| {}) {
            Ok(()) => panic!("read {number} failed but restore reported success"),
            Err(error) => error.saved,
        };
        io.fail_read = None;
        let mut done = false;
        for _ in 0..3 {
            match restore_gm107_p0(&mut io, pending, |_| {}) {
                Ok(()) => {
                    done = true;
                    break;
                }
                Err(error) => pending = error.saved,
            }
        }
        assert!(done, "restore never completed after read {number} failed");
        let differing: Vec<(u32, u32, u32)> = clean
            .iter()
            .filter(|(offset, value)| io.regs[offset] != **value)
            .map(|(&offset, &value)| (offset, io.regs[&offset], value))
            .collect();
        if !differing.is_empty() {
            incomplete.push((number - first, differing));
        }
    }
    assert!(
        incomplete.is_empty(),
        "after a failed read (restore read number, diffs): {incomplete:#x?}"
    );
}

// Admission (#1201 review of addc8d4f). Both paths program the latched N at P = 1 while the GPC
// is on the PLL at the raised voltage, and restore writes the latched P back while it is still
// selected. Only the entry states observed and qualified on this board are admitted: latched N
// 0x12 or 0x14, P = 2. Everything else is refused before any write.
#[test]
fn only_the_qualified_entry_states_are_admitted() {
    let refused = [
        0x20808u32, 0x21108, 0x21308, 0x21508, 0x22308, 0x22408, 0x22508, 0x23008, 0x2ff08,
        0x01208, 0x11208, 0x31208, 0x3f1208, 0x01408, 0x11408,
    ];
    for coeff in refused {
        let mut io = Io::default();
        io.regs.insert(GPC_COEFF, coeff);
        let result = run(&mut io);
        assert!(
            matches!(
                result,
                Err(BoostError::Preflight(ClockError::Readback {
                    offset: GPC_COEFF,
                    ..
                }))
            ),
            "entry {coeff:#x} must be refused in preflight"
        );
        assert_eq!(
            io.write_count, 0,
            "entry {coeff:#x}: no write before the refusal"
        );
    }
    for coeff in [0x21208u32, 0x21408] {
        let mut io = Io::default();
        io.regs.insert(GPC_COEFF, coeff);
        let saved = run(&mut io).unwrap();
        restore_gm107_p0(&mut io, saved, |_| {}).unwrap();
        assert_eq!(io.regs[&GPC_COEFF], coeff);
    }
}

fn refused_before_any_write(coeff: u32) -> bool {
    let mut io = Io::default();
    io.regs.insert(GPC_COEFF, coeff);
    let refused = matches!(
        run(&mut io),
        Err(BoostError::Preflight(ClockError::Readback {
            offset: GPC_COEFF,
            ..
        }))
    );
    refused && io.write_count == 0
}

// Exhaustive over latched N (8 bits) x P (6 bits) with M = 8; exhaustive over M at both
// qualified N/P; every single bit outside the N, M and P fields on both qualified coefficients.
// Not exhaustive over all 2^32 values: the admission predicate is an exact match against two
// coefficients, so these sweeps cover each field independently.
#[test]
fn admission_is_exactly_the_two_qualified_coefficients() {
    let mut admitted = Vec::new();
    for n in 0..=0xffu32 {
        for p in 0..=0x3fu32 {
            let coeff = (p << 16) | (n << 8) | 0x08;
            if !refused_before_any_write(coeff) {
                admitted.push(coeff);
            }
        }
    }
    assert_eq!(admitted, [0x21208, 0x21408]);
    for qualified in [0x21208u32, 0x21408] {
        for m in (0..=0xffu32).filter(|&m| m != 8) {
            assert!(
                refused_before_any_write((qualified & !0xff) | m),
                "M {m:#x}"
            );
        }
        for bit in 22..32 {
            assert!(
                refused_before_any_write(qualified | (1 << bit)),
                "bit {bit} on {qualified:#x}"
            );
        }
    }
}

// Admission and the saved restore target must be the same validated coefficient: if the
// coefficient read for the saved state differs from the one admitted, preflight refuses.
#[test]
fn the_saved_entry_is_the_admitted_coefficient() {
    // GPC_COEFF reads in capture: admission, the field check, the saved state.
    for (admitted, saved) in [
        (0x21208u32, 0x21408u32),
        (0x21408, 0x21208),
        (0x21208, 0x22408),
    ] {
        let mut io = Io::default();
        io.regs.insert(GPC_COEFF, admitted);
        io.read_once = Some((GPC_COEFF, 3, saved));
        let result = run(&mut io);
        assert!(
            matches!(
                result,
                Err(BoostError::Preflight(ClockError::Readback {
                    offset: GPC_COEFF,
                    ..
                }))
            ),
            "admitted {admitted:#x}, saved read {saved:#x}"
        );
        assert_eq!(io.write_count, 0);
    }
}

// A write the register access acknowledges but that never reaches the device (silently
// dropped). Restore must not report success unless every register matches an uninterrupted
// restore; if it reports failure, retries without the fault must complete it.
#[test]
fn a_restore_that_reports_success_after_a_silently_dropped_write_is_complete() {
    let (writes, clean) = clean_restore();
    let mut incomplete = Vec::new();
    for &(_, write) in &writes {
        let (mut io, saved) = boosted();
        io.drop_write = Some(write);
        let first = restore_gm107_p0(&mut io, saved, |_| {});
        io.drop_write = None;
        let reported = first.is_ok();
        if let Err(error) = first {
            let mut pending = error.saved;
            let mut done = false;
            for _ in 0..3 {
                match restore_gm107_p0(&mut io, pending, |_| {}) {
                    Ok(()) => {
                        done = true;
                        break;
                    }
                    Err(error) => pending = error.saved,
                }
            }
            assert!(done, "restore never completed after dropping {write:x?}");
        }
        let differing: Vec<(u32, u32, u32)> = clean
            .iter()
            .filter(|(offset, value)| io.regs[offset] != **value)
            .map(|(&offset, &value)| (offset, io.regs[&offset], value))
            .collect();
        if !differing.is_empty() {
            incomplete.push((
                write,
                if reported {
                    "reported success at once"
                } else {
                    "after retry"
                },
                differing,
            ));
        }
    }
    assert!(
        incomplete.is_empty(),
        "silently dropped write, restore incomplete ((register, got, expected)): {incomplete:#x?}"
    );
}
