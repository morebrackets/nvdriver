extern crate std;
use super::*;
use crate::gpu::bringup::ExecutedStatus;
use crate::gpu::bus_stage;
use std::{collections::BTreeMap, format, string::String, vec, vec::Vec};

fn hex(text: &str) -> u64 {
    u64::from_str_radix(text.trim(), 16).unwrap_or_else(|_| panic!("not hexadecimal: {text:?}"))
}
fn words(text: &str) -> Vec<u64> {
    text.split_whitespace().map(hex).collect()
}
fn listed(text: &str) -> Vec<u32> {
    if text == "-" {
        return Vec::new();
    }
    text.split('/').map(|value| hex(value) as u32).collect()
}

/// The fixture of tools/check_gpu_fifo_load_binary.py.
struct Model {
    reads: BTreeMap<u32, Vec<u32>>,
    check: Vec<u32>,
    feature: Vec<u32>,
    mutex: Vec<u32>,
    policy: Option<(u32, u32, bool)>,
    events: Vec<String>,
    /// The bus function at OBJBUS+220 runs `bus_stage::load_slot_220` instead
    /// of leaving the oracle's token.
    real_bus: bool,
}
impl Model {
    fn new() -> Self {
        Self {
            reads: BTreeMap::new(),
            check: Vec::new(),
            feature: Vec::new(),
            mutex: Vec::new(),
            policy: None,
            events: Vec::new(),
            real_bus: false,
        }
    }
    fn pop(list: &mut Vec<u32>, default: u32) -> u32 {
        if list.is_empty() {
            default
        } else {
            list.remove(0)
        }
    }
}
impl RegisterIo for Model {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = match self.reads.get_mut(&offset) {
            Some(values) if values.len() > 1 => values.remove(0),
            Some(values) if values.len() == 1 => values[0],
            _ if offset & 0xfff == 0x13c => 0xefff_feff,
            _ => 0,
        };
        self.events.push(format!("r:{offset:x}:{value:x}"));
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.events.push(format!("w:{offset:x}:{value:x}"));
        Ok(())
    }
}
impl mc_reset::Services for Model {
    fn delay_us(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        self.events.push(format!("t:{microseconds:x}"));
        Ok(())
    }
    fn fifo_engine_reset_bit(
        &mut self,
        _descriptor: u32,
    ) -> Result<Result<u32, NvStatus>, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn timer_slot_180(&mut self, argument: u32) -> Result<ExecutedStatus, NvStatus> {
        self.events.push(format!("d:{argument:x}"));
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
    fn bus_slot_220(&mut self) -> Result<ExecutedStatus, NvStatus> {
        if !self.real_bus {
            self.events.push("b220".into());
            return Ok(ExecutedStatus::completed(NvStatus::OK));
        }
        // The bus object as its GV100 constructor leaves it.
        let state = bus_stage::State {
            bus_460: 0,
            bus_461: 0,
            bus_467: 0,
            bus_469: 0,
            bus_5e4: 0,
            bus_5e8: 0,
            bus_5f0: 0,
            bus_664: 0,
            bus_668: bus_stage::INTERRUPT_MASK_AT_CONSTRUCT,
            gpu_4dd8: 0,
            gpu_1ec0_4384: 0,
        };
        let (_, status) = bus_stage::load_slot_220(self, state)?;
        Ok(ExecutedStatus::completed(status))
    }
    fn log_status(
        &mut self,
        module: u32,
        location: u32,
        _status: NvStatus,
    ) -> Result<(), NvStatus> {
        self.events.push(format!("e:{module:x}:{location:x}"));
        Ok(())
    }
    fn nv046747(&mut self, status: NvStatus, line: u32) -> Result<(), NvStatus> {
        self.events.push(format!("S:{:x}:{line:x}", status.0));
        Ok(())
    }
}
impl bus_stage::Diagnostics for Model {
    fn log(&mut self, _module: u32, _location: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn log_status(&mut self, _: u32, _: u32, _: NvStatus) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn log_bus_timeout(&mut self, _: u32, _: u32, _: u32, _: u32, _: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn assert_failed(&mut self, _line: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv046747(&mut self, _status: NvStatus, _line: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv046752(&mut self, _: u32, _: NvStatus, _: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}
impl bus_stage::LoadServices for Model {
    fn nv030976(&mut self, _region: u32) -> Result<ExecutedStatus, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn gpu_slot_5c8(&mut self, _region: u32) -> Result<ExecutedStatus, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn gpu_1f80_slot_4e8(&mut self) -> Result<ExecutedStatus, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn bar2_instance_address(&mut self) -> Result<u64, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn bar2_instance_aperture(&mut self) -> Result<u8, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv039553(&mut self) -> Result<ExecutedStatus, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv036619(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn gpu_22c8_11d8_present(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv019282(&mut self, _id: u32, _byte: u8) -> Result<u8, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv019141(&mut self, _id: u32, _byte: u8) -> Result<u8, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}
impl clock_gating::Services for Model {
    fn feature_state(&mut self, feature: u32, descriptor: u32) -> Result<u32, NvStatus> {
        let value = Self::pop(&mut self.feature, 0);
        self.events
            .push(format!("F:{feature:x}:{descriptor:x}:{value:x}"));
        Ok(value)
    }
    fn record_feature(
        &mut self,
        feature: u32,
        descriptor: u32,
        flag: bool,
    ) -> Result<(), NvStatus> {
        self.events.push(format!(
            "G:{feature:x}:{descriptor:x}:{:x}",
            u32::from(flag)
        ));
        Ok(())
    }
    fn graphics_select(&mut self) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn graphics_write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv042890(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv042924(&mut self) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn nv042925(&mut self) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn child_slot_118(&mut self, _flag: bool) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn child_slot_178(&mut self, _offset: u32) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn graphics_slot_c78(&mut self) -> Result<u32, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn graphics_slot_1038(&mut self) -> Result<(), NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
}
impl lpwr::Services for Model {
    fn pmu_policy(&mut self) -> Result<Option<lpwr::Policy>, NvStatus> {
        Ok(self.policy.map(|(mask, policy, enabled)| lpwr::Policy {
            enabled_271: enabled,
            engine_mask_e0: mask,
            engine0_policy_130: policy,
        }))
    }
    fn try_acquire(&mut self, slot: u32, token: u32) -> Result<lpwr::Attempt, NvStatus> {
        assert_eq!(slot, 6);
        let status = Self::pop(&mut self.mutex, 0);
        self.events.push(format!("ma:{token:x}:{status:x}"));
        Ok(lpwr::Attempt {
            status: ExecutedStatus::completed(NvStatus(status)),
            token: if status == 0 { 0x55 } else { token },
        })
    }
    fn release(&mut self, slot: u32, _token: u32) -> Result<(), NvStatus> {
        assert_eq!(slot, 6);
        self.events.push("mr".into());
        Ok(())
    }
    fn engine_enabled(&mut self, engine: u8) -> Result<bool, NvStatus> {
        Ok(self
            .policy
            .is_some_and(|(mask, _, _)| mask >> engine & 1 != 0))
    }
    fn disable_engine(&mut self, engine: u8) -> Result<(), NvStatus> {
        self.events.push(format!("pd:{engine:x}"));
        Ok(())
    }
}
impl Services for Model {
    fn timeout_start(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        self.events.push(format!("ts:{microseconds:x}:0"));
        Ok(())
    }
    fn timeout_check(&mut self, line: u32) -> Result<NvStatus, NvStatus> {
        let status = Self::pop(&mut self.check, 0);
        self.events.push(format!("tc:{line:x}:{status:x}"));
        Ok(NvStatus(status))
    }
    fn log(&mut self, module: u32, location: u32) -> Result<(), NvStatus> {
        self.events.push(format!("e:{module:x}:{location:x}"));
        Ok(())
    }
    fn assert_failed(&mut self, line: u32) -> Result<(), NvStatus> {
        self.events.push(format!("A:{line:x}"));
        Ok(())
    }
    fn assert_status(&mut self, status: NvStatus, line: u32) -> Result<(), NvStatus> {
        self.events.push(format!("S:{:x}:{line:x}", status.0));
        Ok(())
    }
    fn restricted(&mut self, _runlist: u32) -> Result<bool, NvStatus> {
        // The tree at KernelFifo+428 is empty in every oracle case.
        Ok(false)
    }
    fn write_combine_flush(&mut self) -> Result<(), NvStatus> {
        self.events.push("f".into());
        Ok(())
    }
    fn service_recovery(&mut self) {
        self.events.push("sv".into());
    }
}

const NO_MC: mc_reset::Inputs = mc_reset::Inputs {
    gpu_1f70_190a: None,
    gpu_52fc: false,
    gpu_6d29: false,
    gpu_2328_7f9: None,
    gpu_69e4: 0,
    gpu_dec: 0,
};
const MC_STATE: mc_reset::State = mc_reset::State {
    gpu_96c: 0,
    gpu_de8: 0,
    mc_1c0: 0,
    kernel_bif_2358: 0,
    intr_16d0: 0,
};

fn table(row: &str) -> Vec<EngineRecord> {
    let text = row.trim();
    let bytes: Vec<u8> = (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[2 * index..2 * index + 2], 16).unwrap())
        .collect();
    bytes
        .as_chunks::<100>()
        .0
        .iter()
        .map(|record| EngineRecord::from_bytes(record).unwrap())
        .collect()
}

/// The owners InitLocked creates: one per runlist in the order of each
/// runlist's first engine, two buffers each from the list of addresses.
fn owners(records: &[EngineRecord], buffers: &[u32], dropped: Option<u32>) -> Vec<Option<Owner>> {
    let engines = hardware_engine_count(records).unwrap();
    let mut owners = vec![None; runlist_count(records).unwrap() as usize];
    let mut next = buffers.chunks(2);
    for index in 0..engines {
        let runlist = translate(records, Selector::Index(index as u32), Column::RUNLIST)
            .unwrap()
            .value as usize;
        if owners[runlist].is_none() {
            let pair = next.next().expect("a buffer pair per runlist");
            owners[runlist] = Some(Owner {
                buffers: Some(Buffers::at_init([
                    u64::from(pair[0]) << 12,
                    u64::from(pair[1]) << 12,
                ])),
                scheduler_50: false,
            });
        }
    }
    if let Some(runlist) = dropped {
        owners[runlist as usize] = None;
    }
    owners
}

struct Case {
    inputs_flags: u32,
    objmc: bool,
    gpu: GpuFlags,
    clock: clock_gating::Inputs,
    config: Config,
    overrides: Vec<init::RegisterOverride>,
    owners: Vec<Option<Owner>>,
    model: Model,
}

/// Fields of an L or V row after the kind.
fn case(records: &[EngineRecord], fields: &[&str]) -> Case {
    let gpu = words(fields[3]);
    let lpwr = (fields[4] != "-").then(|| words(fields[4]));
    let config = words(fields[5]);
    assert_eq!(config[6], 0, "OBJFIFO+838 starts clear");
    let mut model = Model::new();
    if fields[7] != "-" {
        for entry in fields[7].split(',') {
            let (offset, values) = entry.split_once(':').unwrap();
            model.reads.insert(hex(offset) as u32, listed(values));
        }
    }
    model.check = listed(fields[8]);
    model.feature = listed(fields[9]);
    model.mutex = listed(fields[10]);
    // Addresses are listed whole; keep them in pages to fit the list type.
    let buffers: Vec<u32> = fields[11]
        .split('/')
        .map(|value| (hex(value) >> 12) as u32)
        .collect();
    let overrides = if fields[12] == "-" {
        Vec::new()
    } else {
        fields[12]
            .split(',')
            .map(|entry| {
                let parts: Vec<u32> = entry.split(':').map(|part| hex(part) as u32).collect();
                init::RegisterOverride {
                    encoded_address: parts[0],
                    mask: parts[1],
                    value: parts[2],
                }
            })
            .collect()
    };
    model.policy = lpwr
        .as_ref()
        .filter(|lpwr| lpwr[0] != 0)
        .map(|lpwr| (lpwr[1] as u32, lpwr[2] as u32, lpwr[3] != 0));
    Case {
        inputs_flags: hex(fields[0]) as u32,
        objmc: fields[1] == "1",
        gpu: GpuFlags {
            byte_911: gpu[0] != 0,
            byte_93b: gpu[1] != 0,
            byte_917: gpu[2] != 0,
            word_918: gpu[3] as u16 | (gpu[4] as u16) << 8,
            byte_926: gpu[5] != 0,
            byte_52f2: gpu[6] != 0,
            byte_52f3: gpu[7] != 0,
        },
        clock: clock_gating::Inputs {
            gpu_22c8: lpwr.as_ref().map(|lpwr| clock_gating::Object22c8 {
                ptr_11c0: lpwr[0] != 0,
                byte_269: false,
                byte_280: false,
                child_11d8: (lpwr[4] != 0).then_some(clock_gating::Child11d8 {
                    byte_183: lpwr[5] != 0,
                    byte_184: lpwr[6] != 0,
                    byte_189: false,
                    byte_18b: false,
                }),
            }),
            gpu_6d41: false,
        },
        config: Config {
            context_switch_timeout: config[0] as u32,
            context_switch_enable: config[1] as u8,
            debug_80d: config[2] as u8,
            wait_timeout_us: config[3] as u32,
            pbdma_timeout: config[4] as u32,
            forced_7c7: config[5] != 0,
        },
        overrides,
        owners: owners(
            records,
            &buffers,
            (fields[6] != "-").then(|| hex(fields[6]) as u32),
        ),
        model,
    }
}

fn run(records: &[EngineRecord], case: &mut Case) -> (Result<NvStatus, NvStatus>, [u32; 4]) {
    let inputs = Inputs {
        records,
        pbdma_count: 14,
        objmc: case.objmc,
        gpu: case.gpu,
        mc: NO_MC,
        clock: case.clock,
        overrides: &case.overrides,
        config: case.config,
        flags: case.inputs_flags,
    };
    let mut state = State {
        mc: MC_STATE,
        gpu_99f: false,
        fifo_7f0: 0,
        debug_80d: case.config.debug_80d,
        owners: &mut case.owners,
        lpwr: lpwr::Reference::default(),
    };
    let result = load(&mut case.model, &inputs, &mut state);
    (
        result,
        [
            u32::from(state.gpu_99f),
            state.fifo_7f0,
            u32::from(state.debug_80d),
            u32::from(state.mc.gpu_96c),
        ],
    )
}

#[test]
fn runlist_buffer_request_of_the_traced_board() {
    // 0x2008 reads 0x1000 on the V100: two buffers of 0x20000 bytes per owner.
    assert_eq!(runlist_buffer_bytes(0x1000), 0x2_0000);
    assert_eq!(runlist_buffer_bytes(1), 0x20);
}

#[test]
fn constructor_defaults() {
    let (config, log) = config(None, None, 0x7a120, 0);
    assert_eq!(
        config,
        Config {
            context_switch_timeout: DEFAULT_CONTEXT_SWITCH_TIMEOUT,
            context_switch_enable: 1,
            debug_80d: 0,
            wait_timeout_us: 0x7a120,
            pbdma_timeout: 0,
            forced_7c7: false,
        }
    );
    assert!(!log.key_present && !log.debug_requested);
}

/// _nv028344rm has no poll count: a bit that stays set for longer than any
/// fixed bound still ends the wait when it clears, and the void service
/// _nv037737rm between two polls cannot end it (#179).
#[test]
fn preempt_wait_is_not_bounded_by_a_poll_count() {
    let mut model = Model::new();
    // The bit reads back set for 80 polls, then clear.
    model
        .reads
        .insert(preempt::PREEMPT, [vec![0xffff_ffff; 80], vec![0]].concat());
    let inputs = Inputs {
        records: &[],
        pbdma_count: 0,
        objmc: false,
        gpu: GpuFlags::default(),
        mc: NO_MC,
        clock: clock_gating::Inputs {
            gpu_22c8: None,
            gpu_6d41: false,
        },
        overrides: &[],
        config: config(None, None, 0, 0).0,
        flags: 0,
    };
    assert_eq!(preempt(&mut model, &inputs, 0), Ok(NvStatus::OK));
    // One service per poll that still read the bit set.
    assert_eq!(
        model.events.iter().filter(|event| *event == "sv").count(),
        80
    );
}

#[test]
#[ignore = "requires the hash-pinned original FIFO load oracle"]
fn compare_original_fifo_load() {
    let path = std::env::var_os("NV_RS_FIFO_LOAD_ORACLE").expect("generate the oracle first");
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut records = Vec::new();
    let mut counts = [0usize; 5];
    for (line, row) in oracle.lines().enumerate() {
        let (kind, rest) = row.split_once(';').unwrap();
        let fields: Vec<&str> = rest.split(';').collect();
        match kind {
            "T" => {
                records = table(rest);
                assert_eq!(records.len(), 16);
                assert_eq!(runlist_count(&records), Ok(13));
            }
            "L" | "V" => {
                let mut case = case(&records, &fields);
                let (result, stored) = run(&records, &mut case);
                let expected: Vec<u32> = words(fields[14]).iter().map(|v| *v as u32).collect();
                let expected_events: Vec<&str> = fields[16].split(' ').collect();
                let first = case
                    .model
                    .events
                    .iter()
                    .zip(&expected_events)
                    .position(|(actual, expected)| actual != expected)
                    .unwrap_or(case.model.events.len().min(expected_events.len()));
                assert!(
                    case.model.events.len() == expected_events.len()
                        && first == expected_events.len(),
                    "line {}: event {first}: {:?} against {:?} (result {result:?})",
                    line + 1,
                    &case.model.events
                        [first.saturating_sub(4)..(first + 3).min(case.model.events.len())],
                    &expected_events
                        [first.saturating_sub(4)..(first + 3).min(expected_events.len())],
                );
                assert_eq!(
                    result,
                    Ok(NvStatus(hex(fields[13]) as u32)),
                    "line {}",
                    line + 1
                );
                // GPU+99f, GPU+6bd8, OBJFIFO+7f0, +80d, +838.
                assert_eq!(
                    [stored[0], 0, stored[1], stored[2], 0],
                    expected[..],
                    "line {}: stores",
                    line + 1
                );
                // Owners that submitted: index, entries, +504, +500, +50c, scheduler +50.
                if fields[15] != "-" {
                    for entry in fields[15].split(' ') {
                        let values: Vec<u32> =
                            entry.split(':').map(|value| hex(value) as u32).collect();
                        let owner = case.owners[values[0] as usize].expect("an owner");
                        let buffers = owner.buffers.unwrap();
                        assert_eq!(
                            [
                                buffers.current,
                                buffers.entries,
                                buffers.word_504,
                                u32::from(buffers.byte_500),
                                u32::from(buffers.byte_50c),
                                u32::from(owner.scheduler_50)
                            ],
                            values[1..],
                            "line {}",
                            line + 1
                        );
                    }
                }
                counts[0] += 1;
            }
            "B" => {
                let request = words(fields[1]);
                assert_eq!(
                    runlist_buffer_bytes(hex(fields[0]) as u32),
                    request[0],
                    "line {}",
                    line + 1
                );
                assert_eq!(
                    request[1..],
                    [RUNLIST_BUFFER_ALIGNMENT, 2, u64::from(RUNLIST_BUFFER_TAG)]
                );
                assert_eq!(hex(fields[2]), 13 * BUFFERS_PER_RUNLIST as u64);
                counts[1] += 1;
            }
            "C" => {
                let key = |text: &str| (text != "-").then(|| hex(text) as u32);
                let gpu = words(fields[2]);
                let (made, log) =
                    config(key(fields[0]), key(fields[1]), gpu[0] as u32, gpu[1] as u32);
                let expected = words(fields[3]);
                assert_eq!(
                    [
                        u64::from(made.context_switch_timeout),
                        u64::from(made.context_switch_enable),
                        u64::from(made.debug_80d),
                        u64::from(made.wait_timeout_us),
                        u64::from(made.pbdma_timeout),
                        u64::from(made.forced_7c7),
                        0
                    ],
                    expected[..],
                    "line {}",
                    line + 1
                );
                let mut events = Vec::new();
                if log.key_present {
                    events.push("e:ea7c382:2241000");
                }
                if log.debug_requested {
                    events.push("e:ea7c382:2451000");
                }
                assert_eq!(events.join(" "), fields[4], "line {}", line + 1);
                counts[2] += 1;
            }
            "U" => {
                let mut model = Model::new();
                set_bar1_userd_base(&mut model, hex(fields[0]) as u32, hex(fields[1])).unwrap();
                assert_eq!(model.events.join(" "), fields[2], "line {}", line + 1);
                counts[3] += 1;
            }
            "X" => {
                let gpu = words(fields[0]);
                let lpwr = words(fields[1]);
                let mut model = Model::new();
                for entry in fields[3].split(',') {
                    let (offset, values) = entry.split_once(':').unwrap();
                    model.reads.insert(hex(offset) as u32, listed(values));
                }
                let buffers: Vec<u32> = (0..26).map(|index| 0x7f_db70 - 0x20 * index).collect();
                let owners = owners(
                    &records,
                    &buffers,
                    (fields[2] != "-").then(|| hex(fields[2]) as u32),
                );
                let inputs = UnloadInputs {
                    records: &records,
                    attached_915: true,
                    gpu: GpuFlags {
                        byte_911: gpu[0] != 0,
                        byte_93b: gpu[1] != 0,
                        byte_917: gpu[2] != 0,
                        word_918: gpu[3] as u16 | (gpu[4] as u16) << 8,
                        byte_926: gpu[5] != 0,
                        byte_52f2: gpu[6] != 0,
                        byte_52f3: gpu[7] != 0,
                    },
                    clock: clock_gating::Inputs {
                        gpu_22c8: Some(clock_gating::Object22c8 {
                            ptr_11c0: lpwr[0] != 0,
                            byte_269: false,
                            byte_280: false,
                            child_11d8: (lpwr[4] != 0).then_some(clock_gating::Child11d8 {
                                byte_183: lpwr[5] != 0,
                                byte_184: lpwr[6] != 0,
                                byte_189: false,
                                byte_18b: false,
                            }),
                        }),
                        gpu_6d41: false,
                    },
                    wait_timeout_us: 0x7a120,
                    flags: 0,
                    memory_manager_498: false,
                };
                let mut gpu_99f = true;
                let result = unload(&mut model, &inputs, &owners, &mut gpu_99f);
                assert_eq!(model.events.join(" "), fields[6], "line {}", line + 1);
                assert_eq!(
                    result,
                    Ok(NvStatus(hex(fields[4]) as u32)),
                    "line {}",
                    line + 1
                );
                assert_eq!(u64::from(gpu_99f), hex(fields[5]), "line {}", line + 1);
                counts[4] += 1;
            }
            other => panic!("line {}: unknown row kind {other}", line + 1),
        }
    }
    assert!(counts[0] >= 300 && counts[1] >= 7 && counts[2] >= 14 && counts[3] >= 36);
    assert!(counts[4] >= 400);
}

#[test]
#[ignore = "requires the FIFO load oracle and the physical BAR0 transcript of 0000:b3:00.0"]
fn traced_read_values_reproduce_the_physical_transcript() {
    let oracle = std::fs::read_to_string(
        std::env::var_os("NV_RS_FIFO_LOAD_ORACLE").expect("generate the oracle first"),
    )
    .unwrap();
    let transcript = std::fs::read_to_string(
        std::env::var_os("NV_RS_B3_BAR0_TRACE").expect("path of b3-bar0.txt"),
    )
    .unwrap();
    let records = table(
        oracle
            .lines()
            .find_map(|row| row.strip_prefix("T;"))
            .expect("the engine table row"),
    );
    // Lines 140621 to 140934: the early load and the USERD base write after it.
    let mut expected = Vec::new();
    let mut model = Model::new();
    model.real_bus = true;
    for line in transcript.lines().skip(140_620).take(314) {
        let mut parts = line.split_whitespace();
        let (kind, offset, value) = (
            parts.next().unwrap(),
            hex(parts.next().unwrap()) as u32,
            hex(parts.next().unwrap().trim_start_matches("0x")) as u32,
        );
        expected.push(format!("{}:{offset:x}:{value:x}", kind.to_lowercase()));
        if kind == "R" {
            model.reads.entry(offset).or_default().push(value);
        }
    }
    assert_eq!(expected.len(), 314);
    // No traced value is an artifact of the tracer's immediate-store decoding
    // (a value of 0x24 or equal to its own displacement).
    assert!(!expected
        .iter()
        .any(|token| token.starts_with("w:") && token.ends_with(":24")));
    // The 26 buffers InitLocked allocated on that board, two per runlist.
    let buffers: Vec<u32> = (0..26).map(|index| 0x7f_db70 - 0x20 * index).collect();
    let mut case = Case {
        inputs_flags: 0,
        objmc: true,
        gpu: GpuFlags {
            byte_911: true,
            ..GpuFlags::default()
        },
        clock: clock_gating::Inputs {
            gpu_22c8: Some(crate::gpu::clock_gating_providers::GV100_OBJECT_22C8),
            gpu_6d41: false,
        },
        config: config(None, None, 0x7a120, 0).0,
        overrides: Vec::new(),
        owners: owners(&records, &buffers, None),
        model,
    };
    // No LPWR engine is supported yet at this point of the traced run.
    case.model.policy = Some((0, 0, true));
    let (result, stored) = run(&records, &mut case);
    assert_eq!(result, Ok(NvStatus::OK));
    assert_eq!(stored, [1, 0x7fff_ffff, 0, 1]);
    set_bar1_userd_base(&mut case.model, 1, 0).unwrap();
    let registers: Vec<&String> = case
        .model
        .events
        .iter()
        .filter(|token| token.starts_with("r:") || token.starts_with("w:"))
        .collect();
    assert_eq!(registers.len(), expected.len());
    for (index, (actual, expected)) in registers.iter().zip(&expected).enumerate() {
        assert_eq!(*actual, expected, "transcript line {}", 140_621 + index);
    }
}
