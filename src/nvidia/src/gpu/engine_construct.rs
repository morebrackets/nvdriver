//! Construction-time state of the first engines of a GV100: what the engine
//! objects of OBJMC, KernelMc, Intr, OBJTMR and OBJBUS, and the GPU-object
//! fields their stage bodies take, hold after `gpumgrAttachGpu` and before
//! any stage pass.
//!
//! The original builds this in `gpuCreateChildObjects` (`_nv030241rm`): per
//! engine a zeroed allocation, the class's property binder for the chip, then
//! the ConstructEngine slot. `gv100` does the same with what exists in core:
//!
//! | engine | property binder (GV100 values) | constructor |
//! |---|---|---|
//! | OBJMC | `_nv003374rm`: no field of `mc_init::State` | `_nv043560rm` = `mc_init::construct_engine`, stores nothing |
//! | KernelMc | none | none; both fields are stored by InitLocked |
//! | Intr | `_nv005787rm`: Intr+3f7 = 1 | `_nv037522rm` = `intr_init::construct_engine` |
//! | OBJTMR | none of the fields below (+24b is zero) | `_nv059547rm` = `timer::construct::construct_engine` |
//! | OBJBUS | `_nv005812rm`: OBJBUS+460, +461, +467, +469 = 0 | `_nv018445rm` = `bus_stage::construct_engine` |
//!
//! Binder values are those of reports/gv100-engine-hal-bindings.json
//! (`hal_properties`); the GPU-object values are those of the GV100 property
//! initializer `_nv005825rm` (analysis/closed-driver-580/first-open-spine.json,
//! `gpu_object_properties_gv100`: GPU+e00 = 0, +e01 = 0, +6d29 = 0, +4dd8 = 1)
//! and zero where no construction step writes the field.
//!
//! Oracle: tools/check_gpu_engine_live_binary.py reads every field named
//! here from the objects the original constructs (`construct` lines of
//! target/gpu-stage/original-engine-live.txt); `tests` compares them one by
//! one with what `gv100` returns.
//!
//! Not derived here, and passed in as `Foreign`: fields of engine objects
//! whose constructors have no body in this driver (Perf, MemorySystem,
//! KernelGmmu, Lpwr, Therm).
//!
//! These are the values after the attach. The pre-stage steps of
//! `_nv000790rm` that run before the PreInit pass change some of them on a
//! physical first open (for example the engine reset runs `_nv018640rm`, so
//! OBJBUS+668 is 0x8c0001fe by the time of OBJBUS Load); those steps are not
//! part of this module.
use super::{
    bus_stage,
    engine_bodies::States,
    engine_set::{EngineSet, EngineState, CLASSES},
    intr_init, mc_init, mc_load, timer,
};
use nv_rs_abi::NvStatus;

/// GPU-object fields the bodies of the first engines take as arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFields {
    pub gpu_90b: bool,
    pub gpu_90f: u8,
    pub gpu_998: bool,
    pub gpu_e00: bool,
    pub gpu_e01: bool,
    pub gpu_69e4: u32,
    pub gpu_52fc: bool,
    pub gpu_6d29: bool,
}

/// After the attach of a GV100: `_nv005825rm` stores GPU+e00, +e01 and +6d29
/// as zero; nothing writes the others before the first stage pass.
pub const GV100_GPU: GpuFields = GpuFields {
    gpu_90b: false,
    gpu_90f: 0,
    gpu_998: false,
    gpu_e00: false,
    gpu_e01: false,
    gpu_69e4: 0,
    gpu_52fc: false,
    gpu_6d29: false,
};

/// GPU+4dd8 as `_nv005825rm` stores it for a GV100: the number of GPU+598
/// calls OBJBUS InitLocked makes.
pub const GV100_GPU_4DD8: u32 = 1;
/// Intr+3f7, GV100 value of the property binder `_nv005787rm`.
pub const GV100_INTR_3F7: bool = true;
/// OBJTMR+24e after construction.
pub const GV100_TIMER_24E: bool = false;
/// OBJTMR+24b, the byte `_nv049710rm` tests before creating the +24f8
/// event: zero in the object the original constructs for a GV100.
pub const GV100_TIMER_24B: bool = false;

/// Fields of other engines' objects that a body of the first engines reads
/// or writes. Their constructors have no body in this driver, so the caller
/// supplies the values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Foreign {
    /// Byte 337 of the GPU+2068 object (Perf). OBJMC InitUnlocked writes it
    /// when the registry has EnableCoreVoltage.
    pub gpu_2068_337: u8,
    /// Word 4384 of the GPU+1ec0 object (MemorySystem). OBJBUS Load reads it
    /// when OBJBUS+460 is set, which it is not on a GV100.
    pub gpu_1ec0_4384: u32,
    /// Word 4a0 of the GPU+1f90 object (KernelGmmu). Intr InitLocked stores
    /// 0xff.
    pub gmmu_4a0: u32,
    /// Opaque, caller-supplied initial values from the Therm constructor,
    /// whose allocation/ownership behavior is not implemented here.
    /// These are state tokens, not addresses to dereference in this model.
    pub therm_7180: u64,
    pub therm_7788: u64,
}

/// The two event lists of OBJTMR that StateLoad `_nv059665rm` walks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerLists {
    /// OBJTMR+250 is not null: an alarm event is queued.
    pub alarm_250: bool,
    /// OBJTMR+258 is not null: an OS timer event is queued.
    pub os_258: bool,
}

/// Both lists are empty after construction: the constructor stores both
/// heads as null.
pub const CONSTRUCTED_TIMER_LISTS: TimerLists = TimerLists {
    alarm_250: false,
    os_258: false,
};

/// The constructed first engines.
pub struct Constructed {
    pub states: States,
    pub gpu: GpuFields,
    pub intr_3f7: bool,
    pub timer_24e: bool,
    pub timer_lists: TimerLists,
    /// What the OBJTMR constructor stored.
    pub timer_construct: timer::construct::Constructed,
}

/// What the constructors with registry reads and allocations call.
pub trait Services:
    intr_init::ConstructServices + timer::construct::ConstructServices + bus_stage::ConstructServices
{
}
impl<
        T: intr_init::ConstructServices
            + timer::construct::ConstructServices
            + bus_stage::ConstructServices,
    > Services for T
{
}

/// Which constructor returned a status other than success. The original
/// deletes such an object, so the engine is then not constructed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declined {
    pub class_id: u32,
    pub status: NvStatus,
}

const fn zeroed_intr() -> intr_init::State {
    intr_init::State {
        intr_3f0: 0,
        intr_3f5: 0,
        intr_3f6: 0,
        intr_448: 0,
        intr_1518: [0; 5],
        intr_1540: [0; 5],
        intr_1608: [0; 7],
        intr_1640: 0,
        intr_1668: 0,
        intr_1670: 0,
        intr_1678: 0,
        intr_1684: 0,
        intr_1688: [0; 3],
        intr_16b8: 0,
        intr_16c8: 0,
        intr_16cc: 0,
        gpu_dec: 0,
        gmmu_4a0: 0,
    }
}

/// The five engine objects as the GV100 creation leaves them. The outer
/// `Err` is an unavailable service; the inner one a constructor that
/// declined.
pub fn gv100<S: Services>(
    services: &mut S,
    foreign: Foreign,
) -> Result<Result<Constructed, Declined>, NvStatus> {
    // OBJMC: zeroed object; the constructor stores nothing.
    let status = mc_init::construct_engine();
    if status != NvStatus::OK {
        return Ok(Err(Declined {
            class_id: super::engine_bodies::OBJMC,
            status,
        }));
    }
    let mc = mc_init::State {
        mc_1b8: 0,
        mc_1b9: 0,
        mc_1bb: 0,
        mc_1c4: 0,
        mc_1c5: 0,
        mc_1c6: 0,
        mc_1c7: 0,
        gpu_98d: 0,
        gpu_99c: 0,
        gpu_99e: 0,
        gpu_2068_337: foreign.gpu_2068_337,
    };
    // Intr: zeroed object, then the constructor.
    let mut intr = zeroed_intr();
    intr.gmmu_4a0 = foreign.gmmu_4a0;
    let status = intr_init::construct_engine(services, &mut intr)?;
    if status != NvStatus::OK {
        return Ok(Err(Declined {
            class_id: super::engine_bodies::INTR,
            status,
        }));
    }
    // OBJTMR: zeroed object, then the constructor.
    let (timer_construct, status) = timer::construct::construct_engine(services, GV100_TIMER_24B)?;
    if status != NvStatus::OK {
        return Ok(Err(Declined {
            class_id: super::engine_bodies::OBJTMR,
            status,
        }));
    }
    // OBJBUS: the binder's zeros, GPU+4dd8 from the GPU's own initializer,
    // then the constructor.
    let bus = bus_stage::State {
        bus_460: 0,
        bus_461: 0,
        bus_467: 0,
        bus_469: 0,
        bus_5e4: 0,
        bus_5e8: 0,
        bus_5f0: 0,
        bus_664: 0,
        bus_668: 0,
        gpu_4dd8: GV100_GPU_4DD8,
        gpu_1ec0_4384: foreign.gpu_1ec0_4384,
    };
    let (bus, status) = bus_stage::construct_engine(services, bus)?;
    if status != NvStatus::OK {
        return Ok(Err(Declined {
            class_id: super::engine_bodies::OBJBUS,
            status,
        }));
    }
    Ok(Ok(Constructed {
        states: States {
            mc,
            kernel_mc: None,
            intr,
            intr_services: [0; intr_init::SERVICE_TABLE_BYTES],
            // OBJTMR+2518 is zero in the constructed object.
            timer: timer::init::InitState::from_owner(0),
            bus,
            hdacodec_218: 0,
            vma_120: 0,
            gcx_1f8: 0,
            gcx_1fb: 0,
            objce_485: [0; 9],
            objce_489: [0; 9],
            objbsp_448: 0,
            objhwpm_82c: 0,
            kmemsys_290: 0,
            gmgr_650: 0,
            therm_708e: 0,
            memsys_8cb5: 0,
            memsys_8bfc: 0,
            memsys_8c11: 0,
            memsys_8c15: 0,
            memsys_13e8: 0,
            memsys_3f58: 0,
            // The original GV100 constructor leaves this byte set;
            // MemorySystem InitUnlocked (_nv045883rm) clears it.
            memsys_8cf1: 1,
            memsys_8c48: 0,
            fan_14c: 0,
            fan_154: 0,
            fan_178: [0xffff_ffff; 6],
            lpwr_1208: 0,
            inforom_1f80: 0,
            kgr_1e0: 0,
            objbsp_4b8: 0,
            objmsenc_308: [0; 3],
            kce0_24c: 0,
            kce0_238: 0,
            objuvm_230: 0,
            objuvm_218: 0,
            khwpm_118: 0,
            khwpm_11c: 0,
            khwpm_124: 0,
            khwpm_130: 0,
            khwpm_138: 0,
            khwpm_140: 0,
            khwpm_148: 0,
            objhwpm_8a0: [0; 9],
            nvlink_c70: 0,
            nvlink_c88: 0,
            nvlink_c90: 0,
            nvlink_30700: 0,
            nvlink_30740: 0,
            nvlink_link_d30: [0; 6],
            objbif_a54: [0; 0x144],
            objbif_bcb: 0,
            kmemsys_298: 0,
            memmgr_460: 0,
            memmgr_bc0: 0,
            memmgr_cfc: 0,
            kgmmu_490: 0,
            lsfm_194: 0,
            perf_35d: 0,
            perf_35f: 0,
            perf_1b64: 0,
            perf_8e0c8: [0; 6],
            perf_8e0e4: 0,
            perf_8f210: 0,
            perf_881ec: 0,
            therm_load: super::engine_bodies::ThermLoadState {
                therm_7180: foreign.therm_7180,
                therm_7788: foreign.therm_7788,
                ..Default::default()
            },
            gr_1589: 0,
            gr_1604: 0,
            gr_1620: 0,
            gr_162c: 0,
        },
        gpu: GV100_GPU,
        intr_3f7: GV100_INTR_3F7,
        timer_24e: GV100_TIMER_24E,
        timer_lists: CONSTRUCTED_TIMER_LISTS,
        timer_construct,
    }))
}

/// Whether the child pointer at `gpu_offset` of the GPU object is set:
/// for an engine of the lists, whether it has an object now; for a child
/// that is in no list, whether the GV100 children-present table creates it.
/// `None` for an offset that is not the first pointer field of a child.
pub fn child_present(set: &EngineSet, gpu_offset: u16) -> Option<bool> {
    let class = CLASSES
        .iter()
        .find(|class| class.gpu_offset == gpu_offset)?;
    Some(match set.state(class.class_id << 8) {
        Some(state) => state == EngineState::Constructed,
        None => class.gv100_instances > 0,
    })
}

/// GPU child fields the bodies of the first engines test.
pub mod child {
    /// MemorySystem.
    pub const GPU_1EC0: u16 = 0x1ec0;
    /// OBJDISP.
    pub const GPU_1F70: u16 = 0x1f70;
    /// KernelBus.
    pub const GPU_1F80: u16 = 0x1f80;
    /// KernelGmmu.
    pub const GPU_1F90: u16 = 0x1f90;
    /// GraphicsManager.
    pub const GPU_1FB8: u16 = 0x1fb8;
    /// Perf.
    pub const GPU_2068: u16 = 0x2068;
    /// I2c.
    pub const GPU_20E8: u16 = 0x20e8;
    /// Pmu.
    pub const GPU_2120: u16 = 0x2120;
    /// Lpwr.
    pub const GPU_22C8: u16 = 0x22c8;
    /// NvDebugDump.
    pub const GPU_22F8: u16 = 0x22f8;
}

impl Constructed {
    /// The arguments of OBJTMR InitLocked `_nv059663rm`.
    pub fn timer_selection(&self) -> timer::init::Selection {
        timer::init::Selection {
            gpu_90b: self.gpu.gpu_90b,
            timer_24e: self.timer_24e,
            gpu_998: self.gpu.gpu_998,
            gpu_69e4: self.gpu.gpu_69e4,
            gpu_e01: self.gpu.gpu_e01,
        }
    }

    /// The arguments of OBJMC Load `_nv043630rm`. With the GPU+1f70 object
    /// (OBJDISP) present its byte 190a is needed, which nothing here
    /// produces: that is the outer `Err`.
    pub fn mc_load_inputs(&self, set: &EngineSet) -> Result<mc_load::Inputs, NvStatus> {
        if child_present(set, child::GPU_1F70) != Some(false) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(mc_load::Inputs {
            gpu_1f70_190a: None,
            gpu_52fc: self.gpu.gpu_52fc,
            gpu_6d29: self.gpu.gpu_6d29,
        })
    }
}

#[cfg(test)]
#[path = "engine_construct_tests.rs"]
pub(in crate::gpu) mod tests;
