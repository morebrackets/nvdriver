//! Direct bring-up level 6: the GV100 host (PFIFO) load, OBJFIFO StateLoad
//! (core `fifo::load`), as the original first runs it on a V100 before its
//! copy-engine utility channel: host reset, 14 PBDMAs, 13 runlists, timeouts
//! and interrupt enables, then the BAR1 USERD base write of the early caller
//! (physical transcript lines 140621 to 140934). No channel is created.
//!
//! No OBJFIFO, KernelFifo, OBJMC, Lpwr or scheduler object exists in this
//! graph. Every input comes from one of: (a) hardware registers, (b) the
//! retained GPU software image and the registry providers of this module,
//! (c) a GV100 value an original-instruction oracle or an instruction read
//! established, cited at its use. An input with none of these makes the
//! level refuse before its first register write.
//!
//! Declared differences from the traced run:
//! - The runlist buffers are placed by the verified heap model on the heap
//!   as this path left it after the BAR2 test page. The original made the
//!   WPR primary and shadow requests and the PMU surface request first, so
//!   its buffers are lower (0x7fdb70000 downward on the traced board). The
//!   buffers are submitted with length zero and are never written.
//! - The LPWR reference of the scheduling switch is not taken: the engine
//!   mask of the Lpwr child at +11c0 is taken as zero, which is what the
//!   transcript shows at this point (no PMU mutex access).
//! - The interrupt service _nv037737rm of the preempt wait has no effect
//!   here: its ISR predicate needs the interrupt object's vector at
//!   Intr+430, which this graph does not construct, so it makes no register
//!   access. As in the original, the wait then polls 0x2638 again until the
//!   runlist bit clears or the thread timeout expires.
//!
//! Afterwards the level logs the key registers, runs the level a caller put
//! between the load and the unload (`Between`: the Graphics level 7, as the
//! original has the host loaded when Graphics StateLoad runs), then runs what
//! the original's teardown of the early load runs (KernelFifo+208 with zero and
//! OBJFIFO StateUnload, core `fifo::load::unload`, transcript lines 141004
//! to 141012). The remaining programming (PBDMA enables and timeouts,
//! 0x12d0, 0x26e0, 0x2a04, 0x2a0c) is left as the original leaves it; the
//! caller restores PMC enable and the bus interrupt mask.
use crate::{
    adapter_start::McReset,
    device_software,
    gpu::{GpuLease, LockedGpuRegisters},
    nvdec_bringup::{Notes, Registry, Storage},
    registry::CompleteDwordRegistry,
    timeout_runtime::InitialNbsi,
};
use core::{hint::black_box, mem::MaybeUninit, num::NonZeroU32};
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    fifo::{load, lpwr},
    gpu::{
        bringup::ExecutedStatus,
        clock_gating, clock_gating_providers as providers, mc_reset,
        registers::RegisterIo,
        timeout::GpuId,
        timer::{self, delay},
        RuntimeVariant,
    },
    mmu::{
        engine_cache::EngineCache,
        engine_discovery::{
            hardware_engine_count, translate, Column, EngineRecord, Selector, Topology,
        },
        placement,
    },
};

/// Note codes of this level. tools/run_hardware_first_open.py names them.
pub(crate) const NOTE_STAGE: u32 = 0x4649_0001;
const NOTE_MISSING: u32 = 0x4649_0002;
const NOTE_PMC_ENTRY: u32 = 0x4649_0003;
/// Image bytes 911, 93b, 917, 926, 52f2, 52f3 in bits 0 to 5 and word 918
/// in bits 31:16.
const NOTE_GPU_BYTES: u32 = 0x4649_0004;
/// Engines in bits 23:16, runlists in 15:8, PBDMAs in 7:0.
const NOTE_ENGINES: u32 = 0x4649_0005;
/// Register 0x2008.
const NOTE_CHANNELS: u32 = 0x4649_0006;
/// OBJFIFO+808 with the enable of +80c in bit 31.
const NOTE_CONFIG_TIMEOUT: u32 = 0x4649_0007;
/// OBJFIFO+810.
const NOTE_CONFIG_WAIT: u32 = 0x4649_0008;
/// OBJFIFO+814.
const NOTE_CONFIG_PBDMA: u32 = 0x4649_0009;
/// The executed status of the load, or 0x8000_0000 with a provider status.
const NOTE_STATUS: u32 = 0x4649_000a;
/// OBJFIFO+7f0 after the load.
const NOTE_INTERRUPT_MASK: u32 = 0x4649_000b;
/// Reads of 0x2638 in bits 15:0, those that showed the bit pending in 31:16.
const NOTE_PREEMPT_READS: u32 = 0x4649_000c;
const NOTE_USERD_BASE: u32 = 0x4649_000d;
/// The executed status of the unload, or 0x8000_0000 with a provider status.
const NOTE_UNLOAD: u32 = 0x4649_000e;
const NOTE_LOAD_US: u32 = 0x4649_000f;
/// The value 0x2100 held when the unload read it first.
const NOTE_UNLOAD_PENDING: u32 = 0x4649_0010;
/// Why a provider stopped the load: a `STOP_*` value.
const NOTE_STOP: u32 = 0x4649_0011;
const NOTE_DIAGNOSTIC: u32 = 0x4649_00d0;
/// Plus the runlist: its first buffer in 4 KiB pages (the 0x2270 value).
const NOTE_RUNLIST_BUFFER: u32 = 0x4649_0100;
/// Plus the index in `WATCHED`: the first value read during the load.
const NOTE_REGISTER: u32 = 0x4649_0200;
/// Plus the index in `READBACK`: the value after the load.
const NOTE_READBACK: u32 = 0x4649_0300;
/// Plus the index in `AFTER_UNLOAD`: the value after the unload.
const NOTE_AFTER_UNLOAD: u32 = 0x4649_0400;

/// Values of `NOTE_STAGE`.
const STAGE_HOST_DISABLED: u32 = 0xffff_0001;
const STAGE_REFUSED: u32 = 0xffff_0002;
/// Logged by the caller: level 4 or level 5 did not complete.
pub(crate) const STAGE_NOT_RUN: u32 = 0xffff_0003;
const STAGE_FAILED: u32 = 0xffff_0004;
const STAGE_COMPLETED: u32 = 0x0006_0000;

/// Values of `NOTE_MISSING`.
const MISSING_REGISTRY: u32 = 1;
const MISSING_ENGINE_TABLE: u32 = 2;
const MISSING_STORAGE: u32 = 3;
/// Register 0x2008 is zero or carries the PRI error signature.
const MISSING_CHANNELS: u32 = 4;
/// The heap model has no state after the BAR2 test page, or no room.
const MISSING_HEAP: u32 = 5;
/// GPU+6a40 counts register overrides whose table (GPU+6a38) this graph
/// does not hold.
const MISSING_OVERRIDE_TABLE: u32 = 6;
/// More runlists than the scheduler manager model holds.
const MISSING_RUNLISTS: u32 = 7;

/// Values of `NOTE_STOP`.
const STOP_TIMER_DELAY: u32 = 1;
const STOP_CLOCK_SERVICE: u32 = 2;
const STOP_LPWR: u32 = 3;
const STOP_RESTRICTION_TREE: u32 = 4;
const STOP_CE_RESET_BIT: u32 = 6;

const PMC_ENABLE: u32 = 0x200;
const PMC_ENABLE_HOST: u32 = 0x100;
const PREEMPT: u32 = 0x2638;
/// _nv000790rm stores 0x0101 at GPU+911 after _nv031492rm and before any
/// stage (instruction at +0x891 of the routine; osinit.c line 807 of the
/// matching source sets PDB_PROP_GPU_ALTERNATE_TREE_ENABLED). The first-open
/// steps of this graph do not make that store, so the image byte is logged
/// and this value is used.
pub(crate) const FIRST_OPEN_GPU_911: bool = true;
const MAX_RUNLISTS: usize = 16;
type Cache = EngineCache<22>;
type Owners = [MaybeUninit<Option<load::Owner>>; MAX_RUNLISTS];

/// Registers whose first value read during the load is logged.
static WATCHED: [u32; 10] = [
    0x8_8004, 0x200, 0x1100, 0x9080, 0x8_8714, 0x8_8014, 0x8_8018, 0x4_013c, 0x2630, 0x2a04,
];
/// Registers logged after the load. The transcript shows 0x2140 reading
/// back 0x61810101 and 0x2a04 0x800f4240.
static READBACK: [u32; 20] = [
    0x2140, 0x2528, 0x2100, 0x2630, 0x2638, 0x2a00, 0x2a04, 0x2a0c, 0x2254, 0x12d0, 0x26e0, 0x26ec,
    0x4_010c, 0x4_012c, 0x4_013c, 0x4_014c, 0x5_a12c, 0x2270, 0x2274, 0x200,
];
static AFTER_UNLOAD: [u32; 6] = [0x2100, 0x2140, 0x2528, 0x2a00, 0x26ec, 0x2254];

/// A level that runs while the host is loaded: after the load and its
/// read-back, before the unload. It is not called when the load did not
/// return status 0.
pub(crate) trait Between {
    /// `records` is the engine table the load used and `heap` the heap
    /// model with the runlist buffers placed.
    fn run(
        &mut self,
        guard: &mut LockedGpuRegisters,
        records: &[EngineRecord],
        heap: &placement::InternalHeap<4>,
    );
}

/// What the retained software graph supplies.
struct Software {
    default_us: u32,
    gpu: GpuId,
    flags: load::GpuFlags,
    image_911: bool,
    attached_915: bool,
    timer: delay::GpuState,
    gpu_1e0c: u32,
    gpu_1e28: u32,
    gpu_52fc: bool,
    gpu_6d29: bool,
    gpu_69e4: u32,
    gpu_dec: u32,
    /// GPU+6a40, or none when the image ends before it.
    override_count: Option<u32>,
    overrides: Result<providers::RegistryOverrides, NvStatus>,
    /// RmPbdmaTimeout and RmEngineContextSwitchTimeoutUs.
    keys: Result<[Option<u32>; 2], NvStatus>,
}

#[inline(never)]
fn software(lease: &GpuLease, guard: &mut LockedGpuRegisters) -> Result<Software, i32> {
    let pci = guard.pci_token();
    unsafe {
        device_software::with(lease, guard, |mut view| {
            let default_us = view
                .with_timeout_data(|data| data.default_us)
                .map_err(|_| -95)?;
            let gpu = view.timeout_key();
            let mut software = view.parent.with_image(|image| {
                let dword = |at: usize| {
                    image
                        .get(at..at + 4)
                        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                };
                let byte = |at: usize| image.get(at).is_some_and(|value| *value != 0);
                let word_918 = u16::from_le_bytes([image[0x918], image[0x919]]);
                Software {
                    default_us,
                    gpu,
                    flags: load::GpuFlags {
                        byte_911: FIRST_OPEN_GPU_911,
                        byte_93b: byte(0x93b),
                        byte_917: byte(0x917),
                        word_918,
                        byte_926: byte(0x926),
                        byte_52f2: byte(0x52f2),
                        byte_52f3: byte(0x52f3),
                    },
                    image_911: byte(0x911),
                    attached_915: byte(0x915),
                    timer: delay::GpuState {
                        attached_915: byte(0x915),
                        reset_917: byte(0x917),
                        reset_918: word_918,
                        reset_926: byte(0x926),
                        trace_4de0: byte(0x4de0),
                        simulation_4de2: byte(0x4de2),
                    },
                    gpu_1e0c: dword(0x1e0c).unwrap_or(0),
                    gpu_1e28: dword(0x1e28).unwrap_or(0),
                    gpu_52fc: byte(0x52fc),
                    gpu_6d29: byte(0x6d29),
                    gpu_69e4: dword(0x69e4).unwrap_or(0),
                    gpu_dec: dword(0xdec).unwrap_or(0),
                    override_count: dword(0x6a40),
                    overrides: Err(NvStatus::NOT_SUPPORTED),
                    keys: Err(NvStatus::NOT_SUPPORTED),
                }
            })?;
            let mut nbsi = InitialNbsi(view.platform);
            let mut registry = Registry {
                complete: CompleteDwordRegistry::new(view.registry, view.parent, &mut nbsi),
                notes: Notes(pci),
            };
            software.overrides = providers::read_registry_overrides(&mut registry, false, false);
            // The two keys of _nv027761rm whose fields the load reads.
            software.keys = (|| {
                Ok([
                    registry.dword("RmPbdmaTimeout")?,
                    registry.dword("RmEngineContextSwitchTimeoutUs")?,
                ])
            })();
            Ok(software)
        })
    }
    .map_err(|error| error.kernel)?
}

/// Values the register accesses showed, for the notes.
struct Observed {
    first: [Option<u32>; WATCHED.len()],
    preempt_reads: u32,
    preempt_pending: u32,
    unload_pending: Option<u32>,
    stop: u32,
}

struct FifoIo<'a> {
    registers: &'a mut LockedGpuRegisters,
    notes: Notes,
    words: providers::FeatureWords,
    record: providers::FeatureRecord,
    timer: delay::GpuState,
    default_us: u32,
    deadline_ns: u64,
    observed: Observed,
}
impl FifoIo<'_> {
    fn stop<T>(&mut self, reason: u32) -> Result<T, NvStatus> {
        self.observed.stop = reason;
        Err(NvStatus::NOT_SUPPORTED)
    }
}

impl RegisterIo for FifoIo<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = RegisterIo::read32(self.registers, offset)?;
        if let Some(index) = WATCHED.iter().position(|&watched| watched == offset) {
            self.observed.first[index].get_or_insert(value);
        }
        if offset == PREEMPT {
            self.observed.preempt_reads += 1;
            if value != 0 {
                self.observed.preempt_pending += 1;
            }
        }
        if offset == load::INTERRUPT {
            self.observed.unload_pending.get_or_insert(value);
        }
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        RegisterIo::write32(self.registers, offset, value)
    }
}

/// The zero-length delay of OBJTMR+180 (_nv059553rm, core
/// `timer::delay::delay_ns`): it returns from the GPU state bytes before
/// any register access.
struct ZeroDelay<'a> {
    state: delay::GpuState,
    notes: &'a Notes,
}
impl delay::Io for ZeroDelay<'_> {
    fn gpu_state(&mut self) -> Result<Option<delay::GpuState>, NvStatus> {
        Ok(Some(self.state))
    }
    fn attached_now(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn trace_enabled_now(&mut self) -> Result<bool, NvStatus> {
        Err(NvStatus::NOT_SUPPORTED)
    }
    fn time_lo_ns(&mut self) -> Result<timer::LowSample, timer::Error> {
        Err(timer::Error::Unavailable(NvStatus::NOT_SUPPORTED))
    }
    fn time_ns(&mut self) -> Result<timer::Sample, timer::Error> {
        Err(timer::Error::Unavailable(NvStatus::NOT_SUPPORTED))
    }
    fn diagnostic(&mut self, _event: delay::Diagnostic) {
        self.notes.note(NOTE_DIAGNOSTIC, 0x59553);
    }
}

impl mc_reset::Services for FifoIo<'_> {
    fn delay_us(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        mc_reset::Services::delay_us(&mut McReset(self.registers), microseconds)
    }
    /// Asked only for a listed copy engine; the load lists engine 4 alone.
    fn fifo_engine_reset_bit(
        &mut self,
        _descriptor: u32,
    ) -> Result<Result<u32, NvStatus>, NvStatus> {
        self.stop(STOP_CE_RESET_BIT)
    }
    fn timer_slot_180(&mut self, argument: u32) -> Result<ExecutedStatus, NvStatus> {
        if argument != 0 {
            return self.stop(STOP_TIMER_DELAY);
        }
        let mut io = ZeroDelay {
            state: self.timer,
            notes: &self.notes,
        };
        match delay::delay_ns(&mut io, 0, NonZeroU32::MIN) {
            Ok(status) => Ok(ExecutedStatus::completed(status)),
            Err(_) => self.stop(STOP_TIMER_DELAY),
        }
    }
    /// As at level 3: _nv018640rm on the bus object its constructor leaves.
    fn bus_slot_220(&mut self) -> Result<ExecutedStatus, NvStatus> {
        mc_reset::Services::bus_slot_220(&mut McReset(self.registers))
    }
    fn log_status(
        &mut self,
        _module: u32,
        location: u32,
        _status: NvStatus,
    ) -> Result<(), NvStatus> {
        self.notes.note(NOTE_DIAGNOSTIC, location);
        Ok(())
    }
    fn nv046747(&mut self, _status: NvStatus, line: u32) -> Result<(), NvStatus> {
        self.notes.note(NOTE_DIAGNOSTIC, line);
        Ok(())
    }
}

impl clock_gating::Services for FifoIo<'_> {
    /// _nv031034rm on the registry words (reports/
    /// gpu-clock-gating-providers-validation.json, item 1).
    fn feature_state(&mut self, feature: u32, descriptor: u32) -> Result<u32, NvStatus> {
        providers::feature_state(
            &mut self.notes,
            &self.words,
            &mut self.record,
            feature,
            descriptor,
        )
    }
    fn record_feature(
        &mut self,
        feature: u32,
        descriptor: u32,
        flag: bool,
    ) -> Result<(), NvStatus> {
        providers::record_feature(&mut self.notes, &mut self.record, feature, descriptor, flag)
    }
    // Table 0x2000 is not a Graphics table and not table 0x240000, and byte
    // 269 of the GPU+22c8 object is clear, so none of the following is reached.
    fn graphics_select(&mut self) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn graphics_write32(&mut self, _offset: u32, _value: u32) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn nv042890(&mut self) -> Result<bool, NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn nv042924(&mut self) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn nv042925(&mut self) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn child_slot_118(&mut self, _flag: bool) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn child_slot_178(&mut self, _offset: u32) -> Result<bool, NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn graphics_slot_c78(&mut self) -> Result<u32, NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
    fn graphics_slot_1038(&mut self) -> Result<(), NvStatus> {
        self.stop(STOP_CLOCK_SERVICE)
    }
}

impl lpwr::Services for FifoIo<'_> {
    /// Lpwr+271 is set by the GV100 property initializer (reports/
    /// gv100-engine-hal-bindings.json). The engine mask at +e0 of the +11c0
    /// child is taken as zero: no LPWR engine exists in this graph, and the
    /// transcript shows no PMU mutex access around lines 140725 to 140903.
    /// With a zero mask _nv027655rm takes no reference.
    fn pmu_policy(&mut self) -> Result<Option<lpwr::Policy>, NvStatus> {
        Ok(Some(lpwr::Policy {
            enabled_271: true,
            engine_mask_e0: 0,
            engine0_policy_130: 0,
        }))
    }
    fn try_acquire(&mut self, _slot: u32, _token: u32) -> Result<lpwr::Attempt, NvStatus> {
        self.stop(STOP_LPWR)
    }
    fn release(&mut self, _slot: u32, _token: u32) -> Result<(), NvStatus> {
        self.stop(STOP_LPWR)
    }
    fn engine_enabled(&mut self, _engine: u8) -> Result<bool, NvStatus> {
        self.stop(STOP_LPWR)
    }
    fn disable_engine(&mut self, _engine: u8) -> Result<(), NvStatus> {
        self.stop(STOP_LPWR)
    }
}

impl load::Services for FifoIo<'_> {
    /// As at levels 4 and 5: the interval on the Linux monotonic clock,
    /// without the thread-state timeout and the flags of _nv059509rm.
    fn timeout_start(&mut self, microseconds: u32) -> Result<(), NvStatus> {
        let duration = if microseconds == 0 {
            self.default_us
        } else {
            microseconds
        };
        self.deadline_ns = crate::clock::LinuxClock
            .monotonic_ns()
            .saturating_add(u64::from(duration) * 1000);
        Ok(())
    }
    fn timeout_check(&mut self, _line: u32) -> Result<NvStatus, NvStatus> {
        Ok(
            if crate::clock::LinuxClock.monotonic_ns() < self.deadline_ns {
                NvStatus::OK
            } else {
                NvStatus(0x65)
            },
        )
    }
    fn log(&mut self, _module: u32, location: u32) -> Result<(), NvStatus> {
        self.notes.note(NOTE_DIAGNOSTIC, location);
        Ok(())
    }
    fn assert_failed(&mut self, line: u32) -> Result<(), NvStatus> {
        self.notes.note(NOTE_DIAGNOSTIC, line);
        Ok(())
    }
    fn assert_status(&mut self, _status: NvStatus, line: u32) -> Result<(), NvStatus> {
        self.notes.note(NOTE_DIAGNOSTIC, line);
        Ok(())
    }
    /// The tree at KernelFifo+428 is not constructed. It is asked only when
    /// GPU+52f3 is set, which the PF constructor does not do.
    fn restricted(&mut self, _runlist: u32) -> Result<bool, NvStatus> {
        self.stop(STOP_RESTRICTION_TREE)
    }
    /// BAR0 is mapped uncached, so no store is buffered.
    fn write_combine_flush(&mut self) -> Result<(), NvStatus> {
        Ok(())
    }
    /// _nv037737rm(gpu, GPU+2110, 0, 0), asked between two polls of the
    /// preempt wait. After the interrupt save/restore of _nv031390rm and
    /// _nv031482rm it reaches the ISR _nv037739rm only when _nv030927rm is
    /// non-zero, GPU+915 is set and GPU+918 is clear, and the ISR walks the
    /// vector at Intr+430. That object does not exist in this graph, so the
    /// walk has nothing to service and the call makes no register access.
    /// The function returns void, which is why a preempt still pending at a
    /// poll does not end the level.
    fn service_recovery(&mut self) {}
}

fn status_code(result: Result<NvStatus, NvStatus>) -> u32 {
    match result {
        Ok(status) => status.0,
        Err(status) => 0x8000_0000 | status.0 & 0x0fff_ffff,
    }
}

/// The engine records and PBDMA count from the device-info registers, as
/// the constructor behind KernelFifo+1a8 builds them (core
/// `mmu::engine_cache`, reports/gv100-physical-topology-validation.json).
#[inline(never)]
fn engine_table<'a>(
    storage: &'a Storage,
    topology: &'a Storage,
    guard: &mut LockedGpuRegisters,
    gpu: GpuId,
) -> Option<(&'a [EngineRecord], u8)> {
    if !storage.aligned_for::<Cache>() || !topology.aligned_for::<Topology>() {
        return None;
    }
    // Both allocations are exclusively owned, large enough and live for 'a.
    // The allocator's zeroes are a valid topology and a valid empty cache
    // (the contract stated at `EngineCache`).
    let (cache, scratch) = unsafe {
        (
            &mut *storage.pointer.cast::<Cache>().as_ptr(),
            &mut *topology.pointer.cast::<Topology>().as_ptr(),
        )
    };
    let owner = cache.adopt(gpu).ok()?;
    cache
        .discover(owner, guard, RuntimeVariant::PfMonolithic, scratch)
        .ok()?;
    let pbdmas = scratch.pbdma_count;
    let cache: &'a Cache = cache;
    Some((cache.published(owner).ok()?.into_records(), pbdmas))
}

/// One owner per runlist in the engine table order of each runlist's first
/// engine, as _nv055508rm creates them, with two buffers each from the heap
/// model (core `placement::fifo_init`). Returns the runlist count.
#[inline(never)]
fn build_owners(
    records: &[EngineRecord],
    heap: &mut placement::InternalHeap<4>,
    channels: u32,
    owners: &mut Owners,
    notes: &Notes,
) -> Result<usize, u32> {
    for owner in owners.iter_mut() {
        owner.write(None);
    }
    // Initialized by the loop above.
    let owners =
        unsafe { &mut *(owners as *mut Owners as *mut [Option<load::Owner>; MAX_RUNLISTS]) };
    let engines = hardware_engine_count(records).map_err(|_| MISSING_ENGINE_TABLE)?;
    let mut runlists = 0;
    for index in 0..engines {
        let runlist = translate(records, Selector::Index(index as u32), Column::RUNLIST)
            .map_err(|_| MISSING_ENGINE_TABLE)?
            .value as usize;
        let slot = owners.get_mut(runlist).ok_or(MISSING_RUNLISTS)?;
        runlists = runlists.max(runlist + 1);
        if slot.is_some() {
            continue;
        }
        let mut pair = [[black_box(0u64); placement::RUNLIST_BUFFERS]; 1];
        placement::fifo_init(
            heap,
            placement::InitRequests {
                wpr: None,
                wpr_shadow: false,
                pmu_surface_bytes: None,
                channels,
            },
            &mut pair,
        )
        .map_err(|_| MISSING_HEAP)?;
        notes.note(
            NOTE_RUNLIST_BUFFER + runlist as u32,
            (pair[0][0] >> 12) as u32,
        );
        *slot = Some(load::Owner {
            buffers: Some(load::Buffers::at_init(pair[0])),
            scheduler_50: false,
        });
    }
    Ok(runlists)
}

#[inline(never)]
fn log_registers(guard: &mut LockedGpuRegisters, notes: &Notes, list: &[u32], code: u32) {
    for (index, &offset) in list.iter().enumerate() {
        if let Ok(value) = guard.read(offset) {
            notes.note(code + index as u32, value);
        }
    }
}

/// Level 6. `heap` is the heap model after the BAR2 test page released its
/// page (`placement::Placement::heap_after_test`).
///
/// Returns the heap model with the runlist buffers placed, which is the
/// state a later level's requests start from: the original keeps the
/// buffers until the FIFO objects are destroyed.
///
/// `between` runs after a successful load and before the unload. Without it
/// the register accesses are those of level 6 alone.
pub(crate) fn run(
    lease: &GpuLease,
    guard: &mut LockedGpuRegisters,
    heap: Option<placement::InternalHeap<4>>,
    between: Option<&mut dyn Between>,
) -> Result<placement::InternalHeap<4>, i32> {
    let notes = Notes(guard.pci_token());
    let entry = guard.read(PMC_ENABLE)?;
    notes.note(NOTE_PMC_ENTRY, entry);
    if entry & PMC_ENABLE_HOST == 0 {
        notes.note(NOTE_STAGE, STAGE_HOST_DISABLED);
        return Err(-95);
    }
    let software = software(lease, guard)?;
    level(guard, &notes, &software, heap, between)
}

/// The core calls on their own frames.
#[inline(never)]
fn run_load(
    io: &mut FifoIo<'_>,
    inputs: &load::Inputs<'_>,
    state: &mut load::State<'_>,
) -> Result<NvStatus, NvStatus> {
    load::load(io, inputs, state)
}
#[inline(never)]
fn run_unload(
    io: &mut FifoIo<'_>,
    inputs: &load::UnloadInputs<'_>,
    owners: &[Option<load::Owner>],
    gpu_99f: &mut bool,
) -> Result<NvStatus, NvStatus> {
    load::set_bar1_userd_base(io, 0, 0)?;
    load::unload(io, inputs, owners, gpu_99f)
}

#[inline(never)]
fn level(
    guard: &mut LockedGpuRegisters,
    notes: &Notes,
    software: &Software,
    heap: Option<placement::InternalHeap<4>>,
    between: Option<&mut dyn Between>,
) -> Result<placement::InternalHeap<4>, i32> {
    notes.note(
        NOTE_GPU_BYTES,
        u32::from(software.image_911)
            | u32::from(software.flags.byte_93b) << 1
            | u32::from(software.flags.byte_917) << 2
            | u32::from(software.flags.byte_926) << 3
            | u32::from(software.flags.byte_52f2) << 4
            | u32::from(software.flags.byte_52f3) << 5
            | u32::from(software.flags.word_918) << 16,
    );
    let mut missing = 0;
    let mut refuse = |input: u32| {
        notes.note(NOTE_MISSING, input);
        missing += 1;
    };
    if software.overrides.is_err() || software.keys.is_err() {
        refuse(MISSING_REGISTRY);
    }
    if software.override_count != Some(0) {
        refuse(MISSING_OVERRIDE_TABLE);
    }
    let cache = Storage::zeroed(core::mem::size_of::<Cache>());
    let topology = Storage::zeroed(core::mem::size_of::<Topology>());
    let owners = Storage::zeroed(core::mem::size_of::<Owners>())
        .filter(|storage| storage.aligned_for::<Owners>());
    let (Some(cache), Some(topology), Some(owners)) = (cache, topology, owners) else {
        notes.note(NOTE_MISSING, MISSING_STORAGE);
        notes.note(NOTE_STAGE, STAGE_REFUSED);
        return Err(-12);
    };
    let table = engine_table(&cache, &topology, guard, software.gpu);
    if table.is_none() {
        refuse(MISSING_ENGINE_TABLE);
    }
    // The channel-id manager's count: KernelFifo+118 reads register 0x2008
    // at InitLocked (transcript line 138793) and no RmNumFifos override is
    // modelled.
    let channels = guard.read(placement::FIFO_CHANNELS)?;
    notes.note(NOTE_CHANNELS, channels);
    if channels == 0 || channels >> 20 == 0xbad {
        refuse(MISSING_CHANNELS);
    }
    if heap.is_none() {
        refuse(MISSING_HEAP);
    }
    let (Some((records, pbdma_count)), Some(mut heap), Ok(overrides), Ok(keys), 0) =
        (table, heap, software.overrides, software.keys, missing)
    else {
        notes.note(NOTE_STAGE, STAGE_REFUSED);
        return Err(-95);
    };
    // Exclusively owned, large enough and aligned (checked above) until the
    // end of this function; `build_owners` writes every element.
    let owners = unsafe { &mut *owners.pointer.cast::<Owners>().as_ptr() };
    let runlists = match build_owners(records, &mut heap, channels, owners, notes) {
        Ok(runlists) => runlists,
        Err(input) => {
            notes.note(NOTE_MISSING, input);
            notes.note(NOTE_STAGE, STAGE_REFUSED);
            return Err(-95);
        }
    };
    // `build_owners` initialized every element.
    let owners =
        unsafe { &mut *(owners as *mut Owners as *mut [Option<load::Owner>; MAX_RUNLISTS]) };
    let engines = records.len().saturating_sub(1);
    notes.note(
        NOTE_ENGINES,
        (engines as u32) << 16 | (runlists as u32) << 8 | u32::from(pbdma_count),
    );
    // _nv027761rm (reports/gpu-fifo-load-validation.json, rows C).
    let (config, _) = load::config(keys[0], keys[1], software.gpu_1e0c, software.gpu_1e28);
    notes.note(
        NOTE_CONFIG_TIMEOUT,
        config.context_switch_timeout | u32::from(config.context_switch_enable != 0) << 31,
    );
    notes.note(NOTE_CONFIG_WAIT, config.wait_timeout_us);
    notes.note(NOTE_CONFIG_PBDMA, config.pbdma_timeout);
    let clock = clock_gating::Inputs {
        // reports/gpu-clock-gating-providers-validation.json, item 4.
        gpu_22c8: Some(providers::GV100_OBJECT_22C8),
        gpu_6d41: overrides.gpu_6d41,
    };
    let inputs = load::Inputs {
        records,
        pbdma_count,
        // The original ran this load on this board, so GPU+1ea0 was set.
        objmc: true,
        gpu: software.flags,
        // The objects at GPU+1f70 and GPU+2328 are not constructed here; the
        // reset of one engine reads neither.
        mc: mc_reset::Inputs {
            gpu_1f70_190a: None,
            gpu_52fc: software.gpu_52fc,
            gpu_6d29: software.gpu_6d29,
            gpu_2328_7f9: None,
            gpu_69e4: software.gpu_69e4,
            gpu_dec: software.gpu_dec,
        },
        clock,
        overrides: &[],
        config,
        // _nv028064rm passes zero to the class's Load function.
        flags: 0,
    };
    let mut state = load::State {
        mc: mc_reset::State {
            gpu_96c: 0,
            gpu_de8: 0,
            mc_1c0: 0,
            kernel_bif_2358: 0,
            intr_16d0: 0,
        },
        gpu_99f: false,
        fifo_7f0: 0,
        debug_80d: config.debug_80d,
        owners: &mut owners[..runlists],
        lpwr: lpwr::Reference::default(),
    };
    let mut io = FifoIo {
        registers: guard,
        notes: Notes(notes.0),
        words: overrides.words,
        record: providers::FeatureRecord::default(),
        timer: software.timer,
        default_us: software.default_us,
        deadline_ns: 0,
        observed: Observed {
            first: core::array::from_fn(|_| black_box(None)),
            preempt_reads: 0,
            preempt_pending: 0,
            unload_pending: None,
            stop: 0,
        },
    };
    let started = crate::clock::LinuxClock.monotonic_ns();
    let outcome = run_load(&mut io, &inputs, &mut state);
    let elapsed = crate::clock::LinuxClock
        .monotonic_ns()
        .saturating_sub(started)
        / 1000;
    notes.note(NOTE_STATUS, status_code(outcome));
    notes.note(NOTE_LOAD_US, elapsed.min(u64::from(u32::MAX)) as u32);
    notes.note(NOTE_INTERRUPT_MASK, state.fifo_7f0);
    notes.note(
        NOTE_PREEMPT_READS,
        io.observed.preempt_reads & 0xffff | io.observed.preempt_pending << 16,
    );
    if io.observed.stop != 0 {
        notes.note(NOTE_STOP, io.observed.stop);
    }
    for (index, value) in io.observed.first.iter().enumerate() {
        if let Some(value) = value {
            notes.note(NOTE_REGISTER + index as u32, *value);
        }
    }
    // KernelFifo+208 with (1, 0), the early caller's step after the load.
    if outcome == Ok(NvStatus::OK) {
        let written = load::set_bar1_userd_base(&mut io, 1, 0).map(|()| NvStatus::OK);
        notes.note(NOTE_USERD_BASE, status_code(written));
    }
    log_registers(io.registers, notes, &READBACK, NOTE_READBACK);
    if let (Some(between), Ok(NvStatus::OK)) = (between, outcome) {
        between.run(io.registers, records, &heap);
    }

    // What the original's teardown of the early load runs (_nv028321rm):
    // KernelFifo+208 with (0, 0), then the class's Unload function.
    io.observed.unload_pending = None;
    io.observed.stop = 0;
    let unloaded = run_unload(
        &mut io,
        &load::UnloadInputs {
            records,
            attached_915: software.attached_915,
            gpu: software.flags,
            clock,
            wait_timeout_us: config.wait_timeout_us,
            flags: 0,
            // The memory manager of this graph holds no such object.
            memory_manager_498: false,
        },
        state.owners,
        &mut state.gpu_99f,
    );
    notes.note(NOTE_UNLOAD, status_code(unloaded));
    if let Some(pending) = io.observed.unload_pending {
        notes.note(NOTE_UNLOAD_PENDING, pending);
    }
    if io.observed.stop != 0 {
        notes.note(NOTE_STOP, io.observed.stop);
    }
    if unloaded.is_err() {
        // The interrupt disable of the unload (+6b8 _nv027774rm) on its own:
        // the service before it met a pending bit it cannot handle.
        let _ = RegisterIo::write32(&mut io, load::INTERRUPT_ENABLE, 0);
        let _ = RegisterIo::write32(&mut io, 0x2528, 0);
    }
    log_registers(io.registers, notes, &AFTER_UNLOAD, NOTE_AFTER_UNLOAD);
    match (outcome, unloaded) {
        (Ok(NvStatus::OK), Ok(NvStatus::OK)) => {
            notes.note(NOTE_STAGE, STAGE_COMPLETED);
            Ok(heap)
        }
        (Err(NvStatus::NOT_SUPPORTED), _) => {
            notes.note(NOTE_STAGE, STAGE_REFUSED);
            Err(-95)
        }
        _ => {
            notes.note(NOTE_STAGE, STAGE_FAILED);
            Err(-5)
        }
    }
}
