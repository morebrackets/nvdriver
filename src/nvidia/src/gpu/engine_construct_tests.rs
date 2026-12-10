extern crate std;
use super::*;
use crate::gpu::{
    bringup::ExecutedStatus,
    engine_live_support::{image, load, Live},
    engine_set::Construction,
};
use std::{collections::BTreeMap, string::String, vec::Vec};

type Service<T> = Result<T, NvStatus>;

/// The constructors' callees as the oracle's emulation answers them: the
/// registry has no key, the vector and list initialisers succeed, the OBJTMR
/// spinlock is created.
#[derive(Default)]
struct Fixture {
    calls: Vec<String>,
    fail_vector: Option<u32>,
    no_timer_lock: bool,
}

impl intr_init::Diagnostics for Fixture {
    fn print(&mut self, _line: u32, _value: u32) {}
    fn assert_failed(&mut self, _status: NvStatus, _line: u32) {}
}
impl intr_init::ConstructServices for Fixture {
    fn vector_init(
        &mut self,
        offset: u32,
        capacity: u32,
        element_size: u32,
    ) -> Service<ExecutedStatus> {
        self.calls.push(std::format!(
            "vector {offset:x} {capacity:x} {element_size:x}"
        ));
        Ok(ExecutedStatus::completed(
            if self.fail_vector == Some(offset) {
                NvStatus(0x51)
            } else {
                NvStatus::OK
            },
        ))
    }
    fn list_init(&mut self, offset: u32, node_size: u32) -> Service<()> {
        self.calls
            .push(std::format!("list {offset:x} {node_size:x}"));
        Ok(())
    }
}
impl timer::construct::ConstructServices for Fixture {
    fn timer_lock_create(&mut self) -> Service<bool> {
        self.calls.push("timer lock".into());
        Ok(!self.no_timer_lock)
    }
    fn timer_lock_unavailable(&mut self) {}
    fn timer_event_create_24f8(&mut self) -> Service<NvStatus> {
        self.calls.push("timer event".into());
        Ok(NvStatus::OK)
    }
    fn timer_event_create_failed(&mut self, _status: NvStatus) {}
}
impl bus_stage::ConstructServices for Fixture {
    fn disable_fast_flush(&mut self) -> Service<Result<u32, NvStatus>> {
        Ok(Err(NvStatus(0x57)))
    }
    fn xal_ep_egress_forward(&mut self) -> Service<Result<u32, NvStatus>> {
        Ok(Err(NvStatus(0x57)))
    }
    fn fbhub_relaxed_ordering_override(&mut self) -> Service<Result<u32, NvStatus>> {
        Ok(Err(NvStatus(0x57)))
    }
}

const NO_FOREIGN: Foreign = Foreign {
    gpu_2068_337: 0,
    gpu_1ec0_4384: 0,
    gmmu_4a0: 0,
    therm_7180: 0,
    therm_7788: 0,
};

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

/// The foreign fields as the original's constructed objects hold them.
pub(in crate::gpu) fn foreign_of(live: &Live) -> Foreign {
    let field = |name: &str| live.foreign[name].clone().expect(name);
    let therm = |offset| {
        let (_, _, bytes) = live
            .construct
            .iter()
            .find(|(name, at, _)| name == "Therm" && *at == offset)
            .expect("capture initial Therm pointer state");
        u64::from_le_bytes(bytes.as_slice().try_into().unwrap())
    };
    Foreign {
        gpu_2068_337: field("gpu_2068_337")[0],
        gpu_1ec0_4384: word(&field("gpu_1ec0_4384")),
        gmmu_4a0: word(&field("gpu_1f90_4a0")),
        therm_7180: therm(0x7180),
        therm_7788: therm(0x7788),
    }
}

pub(in crate::gpu) fn set_of(live: &Live) -> EngineSet {
    EngineSet::gv100(|descriptor| {
        if live.absent.contains(&descriptor) {
            Construction::NotConstructed
        } else {
            Construction::Constructed
        }
    })
    .unwrap()
}

pub(in crate::gpu) fn constructed(live: &Live) -> Constructed {
    gv100(&mut Fixture::default(), foreign_of(live))
        .unwrap()
        .unwrap()
}

#[test]
fn foreign_thermal_state_is_preserved_without_fabricating_addresses() {
    let foreign = Foreign {
        therm_7180: 0x1234,
        therm_7788: 0x5678,
        ..NO_FOREIGN
    };
    let built = gv100(&mut Fixture::default(), foreign).unwrap().unwrap();
    assert_eq!(built.states.therm_load.therm_7180, foreign.therm_7180);
    assert_eq!(built.states.therm_load.therm_7788, foreign.therm_7788);
}

/// Compares every pointer the OBJTMR constructor stores with the oracle's
/// `construct-pointer` lines, and returns its other stores (and the byte
/// +24b it tests) as bytes of the object. The list heads +250 and +258 are
/// left out: they are compared as null or not through `timer_lists`.
fn timer_construct_bytes(live: &Live, built: &Constructed) -> BTreeMap<(&'static str, u32), u8> {
    use timer::construct::Value;
    let pointer_lines: BTreeMap<u32, &str> = live
        .construct_pointers
        .iter()
        .filter(|(object, _, _)| object == "OBJTMR")
        .map(|(_, offset, target)| (*offset, target.as_str()))
        .collect();
    let mut bytes = BTreeMap::new();
    bytes.insert(("OBJTMR", 0x24b), u8::from(built.timer_construct.tmr_24b));
    let mut pointers = 0;
    built.timer_construct.for_each_store(|offset, value| {
        if let Some(target) = pointer_lines.get(&offset) {
            let expected = match value {
                Value::Quad(0) => String::from("null"),
                Value::Object(at) => std::format!("+{at:x}"),
                // `outside` shows only a non-null pointer outside OBJTMR,
                // not that it is the lock _nv052744rm returned.
                Value::Lock => String::from("outside"),
                other => panic!("OBJTMR+{offset:x} {other:?} is not a pointer"),
            };
            assert_eq!(*target, expected, "OBJTMR+{offset:x}");
            pointers += 1;
            return;
        }
        let stored: Vec<u8> = match value {
            Value::Byte(byte) => std::vec![byte],
            Value::Quad(quad) => quad.to_le_bytes().to_vec(),
            other => panic!("OBJTMR+{offset:x} {other:?} has no pointer line"),
        };
        if matches!(offset, 0x250 | 0x258) {
            assert_eq!(value, Value::Quad(0));
            return;
        }
        for (index, byte) in stored.into_iter().enumerate() {
            assert!(bytes
                .insert(("OBJTMR", offset + index as u32), byte)
                .is_none());
        }
    });
    // The +24f8 event is created only when +24b is set; on a GV100 it is
    // not, and the pointer stays null.
    assert_eq!(built.timer_construct.event_24f8, None);
    assert_eq!(pointer_lines.get(&0x24f8), Some(&"null"));
    assert_eq!(pointers + 1, pointer_lines.len());
    bytes
}

#[test]
#[ignore = "requires the engine live oracle"]
fn the_timer_constructor_equals_the_object_the_original_constructs() {
    let live = load();
    let built = constructed(&live);
    let bytes = timer_construct_bytes(&live, &built);
    // +248 (4 bytes) and +24b overlap, so count bytes, not lines.
    let mut compared = std::collections::BTreeSet::new();
    for (object, offset, expected) in &live.construct {
        if object != "OBJTMR" {
            continue;
        }
        for (index, byte) in expected.iter().enumerate() {
            let at = offset + index as u32;
            if let Some(stated) = bytes.get(&("OBJTMR", at)) {
                assert_eq!(stated, byte, "OBJTMR+{at:x}");
                compared.insert(at);
            }
        }
    }
    // +24b, +251c, 8 bytes each of +2068, +2510 and +2520, and two bytes
    // of each of the 96 alarm entries: every one is in the oracle.
    assert_eq!(compared.len(), bytes.len());
    assert_eq!(compared.len(), 1 + 1 + 3 * 8 + 2 * 96);
    assert_eq!(live.construct_pointers.len(), 4 + 96 + 36);
}

#[test]
#[ignore = "requires the engine live oracle"]
fn every_field_equals_the_object_the_original_constructs() {
    let live = load();
    let built = constructed(&live);
    // The states' own fields, then the arguments and properties.
    let mut bytes: BTreeMap<(&str, u32), u8> = image(&built.states);
    let gpu = built.gpu;
    for (offset, value) in [
        (0x90b, u8::from(gpu.gpu_90b)),
        (0x90f, gpu.gpu_90f),
        (0x998, u8::from(gpu.gpu_998)),
        (0xe00, u8::from(gpu.gpu_e00)),
        (0xe01, u8::from(gpu.gpu_e01)),
        (0x52fc, u8::from(gpu.gpu_52fc)),
        (0x6d29, u8::from(gpu.gpu_6d29)),
    ] {
        bytes.insert(("GPU", offset), value);
    }
    for (index, byte) in gpu.gpu_69e4.to_le_bytes().into_iter().enumerate() {
        bytes.insert(("GPU", 0x69e4 + index as u32), byte);
    }
    bytes.insert(("Intr", 0x3f7), u8::from(built.intr_3f7));
    bytes.insert(("OBJTMR", 0x24e), u8::from(built.timer_24e));
    // The OBJTMR constructor: the byte it tests, then every store it makes.
    for (key, byte) in timer_construct_bytes(&live, &built) {
        assert!(bytes.insert(key, byte).is_none(), "{}+{:x}", key.0, key.1);
    }
    let mut compared = 0;
    let mut seen = Vec::new();
    for (object, offset, expected) in &live.construct {
        match (object.as_str(), *offset) {
            // The list heads are pointers: null or not.
            ("OBJTMR", 0x250) => {
                assert_eq!(
                    expected.iter().any(|byte| *byte != 0),
                    built.timer_lists.alarm_250
                );
                compared += 1;
                continue;
            }
            ("OBJTMR", 0x258) => {
                assert_eq!(
                    expected.iter().any(|byte| *byte != 0),
                    built.timer_lists.os_258
                );
                compared += 1;
                continue;
            }
            // The callback kind: read by StateLoad only when an alarm is
            // queued; no field here holds it.
            ("OBJTMR", 0x248) => continue,
            _ => {}
        }
        for (index, byte) in expected.iter().enumerate() {
            let key = bytes
                .keys()
                .find(|(name, at)| *name == object && *at == offset + index as u32)
                .copied()
                .unwrap_or_else(|| panic!("{object}+{:x} has no field", offset + index as u32));
            assert_eq!(bytes[&key], *byte, "{object}+{:x}", key.1);
            seen.push(key);
            compared += 1;
        }
    }
    // Every field of the image was compared, except the three that live in
    // other engines' objects (taken from the oracle as `Foreign`).
    for key in bytes.keys() {
        let foreign = matches!(key.0, "Perf" | "MemorySystem" | "KernelGmmu");
        assert!(
            foreign || seen.contains(key),
            "{}+{:x} not in the oracle",
            key.0,
            key.1
        );
    }
    assert!(compared > 4500, "{compared}");
    // Child pointers the bodies test.
    let set = set_of(&live);
    for (offset, expected) in &live.pointers {
        assert_eq!(
            child_present(&set, *offset),
            Some(*expected),
            "GPU+{offset:x}"
        );
    }
    assert_eq!(live.pointers.len(), 10);
    // OBJDISP has no object, so OBJMC Load takes no byte from it.
    assert_eq!(live.foreign["gpu_1f70_190a"], None);
    assert_eq!(
        built.mc_load_inputs(&set),
        Ok(mc_load::Inputs {
            gpu_1f70_190a: None,
            gpu_52fc: false,
            gpu_6d29: false,
        })
    );
    let selection = built.timer_selection();
    assert!(!selection.gpu_90b && !selection.timer_24e && !selection.gpu_e01);
}

#[test]
fn the_constructors_run_in_creation_order_with_their_callees() {
    let mut fixture = Fixture::default();
    let built = gv100(&mut fixture, NO_FOREIGN).unwrap().unwrap();
    assert_eq!(
        fixture.calls,
        [
            "vector 430 0 10",
            "list 15c0 28",
            "vector 15e8 0 8",
            "timer lock"
        ]
    );
    assert_eq!(built.timer_construct.retry_times_2510(), 3);
    assert_eq!(built.timer_construct.event_24f8, None);
    assert_eq!(built.states.intr.intr_3f5, 1);
    assert_eq!(
        built.states.bus.bus_668,
        bus_stage::INTERRUPT_MASK_AT_CONSTRUCT
    );
    assert_eq!(built.states.bus.gpu_4dd8, 1);
    assert_eq!(built.states.bus.bus_5e8, 0);
    assert!(built.states.kernel_mc.is_none());
    assert_eq!(built.states.timer.busy(), 0);
    assert_eq!(built.timer_lists, CONSTRUCTED_TIMER_LISTS);
}

#[test]
fn a_declining_constructor_is_reported_and_is_not_a_state() {
    let mut fixture = Fixture {
        fail_vector: Some(0x430),
        ..Fixture::default()
    };
    let declined = gv100(&mut fixture, NO_FOREIGN).unwrap().err().unwrap();
    assert_eq!(
        declined,
        Declined {
            class_id: crate::gpu::engine_bodies::INTR,
            status: NvStatus(0x51),
        }
    );
}

#[test]
fn a_timer_without_a_lock_declines_before_objbus() {
    let mut fixture = Fixture {
        no_timer_lock: true,
        ..Fixture::default()
    };
    let declined = gv100(&mut fixture, NO_FOREIGN).unwrap().err().unwrap();
    assert_eq!(
        declined,
        Declined {
            class_id: crate::gpu::engine_bodies::OBJTMR,
            status: NvStatus::INSUFFICIENT_RESOURCES,
        }
    );
    assert_eq!(fixture.calls.last().map(String::as_str), Some("timer lock"));
}

#[test]
fn child_presence_follows_the_set_and_the_children_table() {
    let set = EngineSet::gv100(|descriptor| {
        // OBJDISP as in the emulated attach; KernelGmmu left out by this driver.
        match descriptor >> 8 {
            0xd1755e => Construction::NotConstructed,
            0x29362f => Construction::Omitted,
            _ => Construction::Constructed,
        }
    })
    .unwrap();
    assert_eq!(child_present(&set, child::GPU_1F70), Some(false));
    assert_eq!(child_present(&set, child::GPU_1F90), Some(false));
    assert_eq!(child_present(&set, child::GPU_1EC0), Some(true));
    // I2c is in no engine list; the children-present table creates it.
    assert_eq!(child_present(&set, child::GPU_20E8), Some(true));
    // Not the first pointer field of any child.
    assert_eq!(child_present(&set, 0x1ec4), None);
    let built = gv100(&mut Fixture::default(), NO_FOREIGN).unwrap().unwrap();
    let with_display = EngineSet::gv100(|_| Construction::Constructed).unwrap();
    assert_eq!(
        built.mc_load_inputs(&with_display),
        Err(NvStatus::NOT_SUPPORTED)
    );
}
