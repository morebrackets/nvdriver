//! Prospective composition across the same core code used by nvdriver's
//! profile/class list and lifecycle planner. Synthetic only; no hardware I/O.
use core::num::NonZeroU64;
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    gpu::{
        bringup::ExecutedStatus,
        capability_contract::{
            Activation, Capability, ComponentId, ComponentKind, Contract, InterfaceVersion,
            Qualification, Requirement,
        },
        chip_arch::BootId,
        class_list_gmc::{chip_db, class_list, Eng, Engines, ReportedEngine},
        component_manifest::{Candidate, DeviceScope, Error, Firmware, Manifest, Policy},
        engine_set::{
            Binding, Bodies, Callback, Class, Construction, Dispatcher, EngineSet, List, Order,
            Slot,
        },
        gv100::load::access::PciAddress,
    },
    profile::ChipClasses,
};
const MEM: u32 = 0x00ff_fffe;
const EXT: u32 = 0x00ff_ffff;
const V: InterfaceVersion = InterfaceVersion { major: 1, minor: 0 };
const MEMORY: Requirement = Requirement {
    component: ComponentId {
        kind: ComponentKind::Memory,
        instance: 0,
    },
    version: V,
};
const FUTURE: Requirement = Requirement {
    component: ComponentId {
        kind: ComponentKind::Extension {
            namespace: 1,
            kind: 42,
        },
        instance: 0,
    },
    version: V,
};
const REQUIRES: [Requirement; 1] = [MEMORY];
const CLASS_ROWS: [(u32, Eng); 2] = [
    (0xf001, Eng::Gpu),
    (0xf002, Eng::Reported(ReportedEngine::Caps(80))),
];

struct Evidence(bool);
impl Engines for Evidence {
    fn in_fifo(&self, _: u32) -> bool {
        false
    }
    fn in_caps(&self, t: u32) -> bool {
        t == 80 && self.0
    }
}

#[derive(Default)]
struct SimulatedBodies {
    calls: Vec<Callback>,
    unavailable: bool,
}
impl Bodies for SimulatedBodies {
    fn call(&mut self, callback: &Callback, _: u32) -> Result<ExecutedStatus, NvStatus> {
        self.calls.push(*callback);
        if self.unavailable {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(ExecutedStatus::completed(NvStatus::OK))
        }
    }
    fn is_present(&mut self, _: &Callback) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn gpu_slot_128(&mut self, _: u32) -> Result<bool, NvStatus> {
        Ok(true)
    }
}
fn scope() -> DeviceScope {
    DeviceScope {
        pci: PciAddress {
            domain: 0,
            bus: 1,
            slot: 1,
            function: 0,
        },
        generation: NonZeroU64::new(1).unwrap(),
        chip: BootId::decode(0, 0x3f10_0000),
        product: 0xffff,
        subsystem_vendor: 0xffff,
        subsystem_device: 0xffff,
        firmware: Firmware::Verified {
            image_digest: [1; 32],
            abi_digest: [2; 32],
        },
        topology_digest: [3; 32],
        board_limits_digest: [4; 32],
    }
}
fn class(id: u32) -> Class {
    let mut stage = [None; 14];
    for slot in [
        Slot::PreInitLocked,
        Slot::Load,
        Slot::Unload,
        Slot::StateDestroy,
    ] {
        stage[slot.index()] = Some(Binding {
            wrapper: 0xff00_0001,
            body: id,
            hal_slot: 0,
        });
    }
    Class {
        class_id: id,
        gpu_offset: 0,
        fields: 1,
        name: "synthetic",
        early: false,
        gv100_instances: 0,
        stage,
    }
}
fn requirement(descriptor: u32) -> Requirement {
    match descriptor >> 8 {
        MEM => MEMORY,
        EXT => FUTURE,
        _ => panic!("unknown fixture descriptor"),
    }
}
#[test]
fn future_chip_from_metadata_through_existing_dispatch() {
    let scope = scope();
    let profiles = [ChipClasses {
        name: "synthetic",
        chip_id: scope.chip.chip_id,
        classes: &CLASS_ROWS,
    }];
    let db = chip_db(
        &profiles,
        scope.chip.architecture,
        scope.chip.implementation,
    )
    .unwrap();
    let mut out = [0; 2];
    assert_eq!(class_list(db, &Evidence(false), &mut out), Ok(1));
    assert_eq!(&out[..1], &[0xf001]);
    assert_eq!(class_list(db, &Evidence(true), &mut out), Ok(2));
    assert_eq!(out, [0xf001, 0xf002]);

    let candidate = |component: Requirement, requires| Candidate {
        scope,
        contract: Contract {
            component: component.component,
            version: component.version,
            requires,
        },
        capability: Capability::Compatible {
            activation: Activation::Disabled,
            qualification: Qualification::Offline,
        },
    };
    let entries = [candidate(MEMORY, &[]), candidate(FUTURE, &REQUIRES)];
    let manifest = Manifest::new(scope, &entries).unwrap();
    let roots = [FUTURE];
    let plan = [MEMORY, FUTURE];
    manifest
        .validate_plan(scope, &roots, &plan, Policy::CompatibilityOnly)
        .unwrap();
    assert_eq!(
        manifest.validate_plan(scope, &roots, &plan, Policy::PhysicallyQualified),
        Err(Error::Unqualified(MEMORY.component))
    );
    let foreign = DeviceScope {
        generation: NonZeroU64::new(2).unwrap(),
        ..scope
    };
    assert_eq!(
        manifest.validate_plan(foreign, &roots, &plan, Policy::CompatibilityOnly),
        Err(Error::ForeignScope)
    );

    let order = [
        Order {
            class_id: MEM,
            flags: 15,
        },
        Order {
            class_id: EXT,
            flags: 15,
        },
    ];
    let mut engines = EngineSet::build(&order, |_| 1, |_| Construction::Constructed).unwrap();
    for list in List::ALL {
        let mut mapped = engines
            .list(list)
            .iter()
            .copied()
            .map(requirement)
            .collect::<Vec<_>>();
        if matches!(list, List::Unload | List::Destroy) {
            mapped.reverse();
        }
        manifest
            .validate_plan(scope, &roots, &mapped, Policy::CompatibilityOnly)
            .unwrap();
    }
    let classes = [class(MEM), class(EXT)];
    let mut bodies = SimulatedBodies::default();
    let mut dispatcher = Dispatcher::with_classes(&mut engines, &mut bodies, &classes).unwrap();
    for (list, slot) in [
        (List::Init, Slot::PreInitLocked),
        (List::Load, Slot::Load),
        (List::Unload, Slot::Unload),
        (List::Destroy, Slot::StateDestroy),
    ] {
        let descriptors = dispatcher.set.list(list).to_vec();
        for descriptor in descriptors {
            assert_eq!(
                dispatcher.stage(descriptor, slot, 0),
                Ok(ExecutedStatus::completed(NvStatus::OK))
            );
        }
    }
    let observed = dispatcher
        .bodies
        .calls
        .iter()
        .map(|c| (c.descriptor >> 8, c.slot))
        .collect::<Vec<_>>();
    assert_eq!(
        observed,
        [
            (MEM, Slot::PreInitLocked),
            (EXT, Slot::PreInitLocked),
            (MEM, Slot::Load),
            (EXT, Slot::Load),
            (EXT, Slot::Unload),
            (MEM, Slot::Unload),
            (EXT, Slot::StateDestroy),
            (MEM, Slot::StateDestroy),
        ]
    );
    dispatcher.bodies.unavailable = true;
    assert_eq!(
        dispatcher.stage(EXT << 8, Slot::Load, 0),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(dispatcher.unavailable.unwrap().descriptor, EXT << 8);
}
