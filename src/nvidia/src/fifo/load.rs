//! GV100 OBJFIFO StateLoad: _nv028309rm -> _nv028308rm, composed from the
//! verified leaves of this crate in the original order.
//!
//! 1. `timeout_start(0)` (_nv059509rm on a record the load never checks).
//! 2. Without the OBJMC object: status 0x56. Otherwise the reset
//!    _nv028145rm -> _nv028143rm -> _nv043611rm: OBJMC+130 with engine 4
//!    listed and delay 0 (`gpu::mc_reset::reset_engines`).
//! 3. OBJBIF+318 _nv017752rm (`init::initialize_bif_fifo_shadow`).
//! 4. _nv028025rm: interrupt enables (+660, masks of +630), PBDMA interrupt
//!    enables (+1d8), the GPU object's register override table for the range
//!    0x2000..=0x3fff (+128), and, when the GPU+22c8 object has its +11d8
//!    child with byte 183 clear, the two clock-gating tables of key 0x2000
//!    (+118: _nv030976rm and the function at GPU+5c8).
//! 5. GPU+99f is set. Unless load flag bit 0 is set: +160 _nv027753rm with
//!    the context-switch timeout of the constructor: every engine's runlist
//!    is stopped (_nv027770rm -> _nv027771rm), register 0x2a0c is written,
//!    and every engine's runlist is enabled again (_nv027803rm).
//! 6. Timeouts: +640, +508, +518 (`init::initialize_timeouts`).
//!
//! Stopping a runlist (_nv027771rm with its flag set): the busy check
//! _nv027871rm reads the status word of the engine's first PBDMA and of the
//! engine; scheduling is disabled (+2d8 _nv028277rm, under the LPWR
//! reference of _nv027655rm); _nv028181rm asks the runlist's owner object to
//! submit its current buffer twice (_nv015976rm with length 0, _nv015977rm
//! with the buffer's entry count, each through +3b0 _nv028192rm ->
//! _nv028190rm -> +3b8 _nv028203rm) and preempts the runlist (_nv028101rm).
//!
//! The GV100 functions at +710, +608, +668, +1d0, +540, +150, +140, +500,
//! +510, +780, +5d8, +5c0, +5c8 and +5d0 and the MIGManager function at +168
//! return without effect. The channel-id managers hold their channel count
//! from InitLocked, so the loop over them reads nothing.
//!
//! Not implemented, reported as `NOT_SUPPORTED` in the outer error: a runlist
//! for which `Services::restricted` answers true (the original then goes
//! through the scheduling object at OBJFIFO+860, which PostLoad creates), and
//! an owner whose buffer record has a non-zero word at +504 (the original
//! asks the scheduler's function at vtable +120). Lookups in the engine table
//! by a descriptor the table itself supplied cannot fail; the original's
//! diagnostics for such failures are not reproduced.
//!
//! tools/check_gpu_fifo_load_binary.py runs the original instructions.
use super::{context, init, lpwr, preempt};
use crate::gpu::{clock_gating, mc_reset, registers::RegisterIo};
use crate::mmu::engine_discovery::{
    hardware_engine_count, translate, Column, EngineRecord, Selector,
};
use nv_rs_abi::NvStatus;

/// Key of the FIFO clock-gating tables and first register of the override range.
pub const FIFO_BLOCK: u32 = 0x2000;
pub const PBDMA_STATUS: u32 = 0x3080;
pub const ENGINE_STATUS: u32 = 0x2640;
pub const SCHEDULING_DISABLE: u32 = 0x2630;
pub const CONTEXT_SWITCH_TIMEOUT: u32 = 0x2a0c;
pub const BAR1_USERD_BASE: u32 = 0x2254;
/// Default of OBJFIFO+808 when RmEngineContextSwitchTimeoutUs is absent.
pub const DEFAULT_CONTEXT_SWITCH_TIMEOUT: u32 = 0x3f_ffff;
/// The engine _nv028143rm lists for OBJMC+130.
pub const MC_ENGINE_FIFO: u32 = 4;
/// Size of one runlist entry: KernelFifo+1f8 (_nv040407rm).
pub const RUNLIST_ENTRY_BYTES: u64 = 0x10;
/// Alignment of a runlist buffer: 1 << KernelFifo+200 (_nv040404rm).
pub const RUNLIST_BUFFER_ALIGNMENT: u64 = 0x1000;
/// Buffers per runlist owner (_nv040400rm).
pub const BUFFERS_PER_RUNLIST: usize = 2;
/// Tag _nv040400rm stores in each buffer descriptor (+a0).
pub const RUNLIST_BUFFER_TAG: u32 = 0x86;

const LOG_FIFO: u32 = 0x0e48_c8c4;
const LOG_LOAD: u32 = 0x0ea7_c382;
const LOG_ENGINES: u32 = 0x0e96_9e57;
const LOG_TIMEOUT: u32 = 0x0e5a_ea9b;
const LOG_RUNLIST: u32 = 0x0e14_19f7;
const LOG_OWNERS: u32 = 0x0e28_29d9;
const LOG_SUBMIT: u32 = 0x0e84_a2f3;
const LOG_SCHEDULER: u32 = 0x0eb6_122f;
const INVALID_STATE: NvStatus = NvStatus(0x40);
const TIMEOUT: NvStatus = NvStatus(0x65);

/// GPU object bytes the load reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuFlags {
    pub byte_911: bool,
    pub byte_93b: bool,
    pub byte_917: bool,
    pub word_918: u16,
    pub byte_926: bool,
    pub byte_52f2: bool,
    pub byte_52f3: bool,
}
impl GpuFlags {
    fn policy(&self) -> preempt::Policy {
        preempt::Policy {
            blocked_917: u8::from(self.byte_917),
            lost_or_disabled_918: self.word_918,
            blocked_926: u8::from(self.byte_926),
            restriction_enabled_52f3: self.byte_52f3,
            restriction_disabled_52f2: self.byte_52f2,
        }
    }
}

/// OBJFIFO fields the constructor _nv027761rm stores and the load reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// +808.
    pub context_switch_timeout: u32,
    /// +80c, tested for non-zero.
    pub context_switch_enable: u8,
    /// +80d: cleared around the timeout programming and restored after it.
    pub debug_80d: u8,
    /// +810: the wait of each runlist preempt, copied from GPU+1e0c.
    pub wait_timeout_us: u32,
    /// +814: RmPbdmaTimeout.
    pub pbdma_timeout: u32,
    /// +7c7. No GV100 initializer sets it.
    pub forced_7c7: bool,
}

/// Messages of the constructor for the context-switch timeout key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigLog {
    /// _nv047867rm(0xea7c382, 0x2241000, value): the key was present.
    pub key_present: bool,
    /// _nv047867rm(0xea7c382, 0x2451000, timeout): bit 31 of the key was set.
    pub debug_requested: bool,
}

/// The part of _nv027761rm that stores the fields of `Config`.
/// `pbdma_timeout` and `context_switch` are the registry values of
/// RmPbdmaTimeout and RmEngineContextSwitchTimeoutUs when present; `gpu_1e0c`
/// and `gpu_1e28` are those words of the GPU object.
pub const fn config(
    pbdma_timeout: Option<u32>,
    context_switch: Option<u32>,
    gpu_1e0c: u32,
    gpu_1e28: u32,
) -> (Config, ConfigLog) {
    let (mut timeout, enable, debug, log) = match context_switch {
        Some(value) => (
            value & 0x7fff_ffff,
            (value & 0x7fff_ffff != 0) as u8,
            (value >> 31) as u8,
            ConfigLog {
                key_present: true,
                debug_requested: value >> 31 != 0,
            },
        ),
        None => (
            DEFAULT_CONTEXT_SWITCH_TIMEOUT,
            1,
            0,
            ConfigLog {
                key_present: false,
                debug_requested: false,
            },
        ),
    };
    if gpu_1e28 & 0x2000_0000 != 0 {
        timeout = (gpu_1e28 & 0xff_ffff).wrapping_mul(1000);
    }
    (
        Config {
            context_switch_timeout: timeout,
            context_switch_enable: enable,
            debug_80d: debug,
            wait_timeout_us: gpu_1e0c,
            pbdma_timeout: match pbdma_timeout {
                Some(value) => value,
                None => 0,
            },
            forced_7c7: false,
        },
        log,
    )
}

/// The request each of a runlist owner's buffers makes at InitLocked
/// (_nv040400rm with the size of _nv040339rm): the channel count of the
/// channel-id manager twice (channels and groups) times the entry size.
/// Contiguous framebuffer memory with tag `RUNLIST_BUFFER_TAG`.
pub const fn runlist_buffer_bytes(channels: u32) -> u64 {
    (channels as u64 * 2) * RUNLIST_ENTRY_BYTES
}

/// The buffer record of one runlist owner (the object _nv015974rm creates).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffers {
    /// Framebuffer addresses of the descriptors at +80 and +88.
    pub address: [u64; BUFFERS_PER_RUNLIST],
    /// +490: the buffer in use.
    pub current: u32,
    /// +4f8: entries in the buffer in use.
    pub entries: u32,
    /// +504.
    pub word_504: u32,
    /// +500.
    pub byte_500: bool,
    /// +50c.
    pub byte_50c: bool,
}
impl Buffers {
    /// The record as InitLocked leaves it (reports/gpu-fifo-load-original.json).
    pub const fn at_init(address: [u64; BUFFERS_PER_RUNLIST]) -> Self {
        Self {
            address,
            current: 0,
            entries: 0,
            word_504: 0,
            byte_500: false,
            byte_50c: true,
        }
    }
}

/// One runlist's owner object in the scheduler manager (OBJFIFO+7e0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    /// None: the owner has no buffer record, and submits nothing.
    pub buffers: Option<Buffers>,
    /// Byte +50 of the owner's scheduler, cleared by a successful submit.
    pub scheduler_50: bool,
}

#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    /// The engine table of KernelFifo, with its trailing SOFTWARE record.
    pub records: &'a [EngineRecord],
    /// KernelFifo+2f0: the low byte of register 0x2004.
    pub pbdma_count: u8,
    /// GPU+1ea0 is set.
    pub objmc: bool,
    pub gpu: GpuFlags,
    pub mc: mc_reset::Inputs,
    pub clock: clock_gating::Inputs,
    /// The table at GPU+6a38.
    pub overrides: &'a [init::RegisterOverride],
    pub config: Config,
    pub flags: u32,
}

/// Fields the load stores.
pub struct State<'a> {
    pub mc: mc_reset::State,
    pub gpu_99f: bool,
    /// OBJFIFO+7f0: the interrupt enable mask written to 0x2140.
    pub fifo_7f0: u32,
    /// OBJFIFO+80d.
    pub debug_80d: u8,
    /// Owner objects by runlist; None where the manager has none.
    pub owners: &'a mut [Option<Owner>],
    /// OBJFIFO+838 with the mutex token.
    pub lpwr: lpwr::Reference,
}

pub trait Services: mc_reset::Services + clock_gating::Services + lpwr::Services {
    /// _nv059509rm(gpu+1e08, record, microseconds, 0). Zero asks for the
    /// GPU's default interval. Only the last started record is checked.
    fn timeout_start(&mut self, microseconds: u32) -> Result<(), NvStatus>;
    /// _nv059505rm(gpu+1e08, record, line): the executed status.
    fn timeout_check(&mut self, line: u32) -> Result<NvStatus, NvStatus>;
    /// _nv047869rm(module, location, ...).
    fn log(&mut self, module: u32, location: u32) -> Result<(), NvStatus>;
    /// _nv046745rm(line).
    fn assert_failed(&mut self, line: u32) -> Result<(), NvStatus>;
    /// _nv046747rm(status, line).
    fn assert_status(&mut self, status: NvStatus, line: u32) -> Result<(), NvStatus>;
    /// _nv040361rm's lookup of the runlist in the tree at KernelFifo+428,
    /// asked only when the GPU bytes allow a restriction.
    fn restricted(&mut self, runlist: u32) -> Result<bool, NvStatus>;
    /// _nv049631rm before the two register writes of a submit.
    fn write_combine_flush(&mut self) -> Result<(), NvStatus>;
    /// _nv037737rm(gpu, the GPU+2110 object, 0, 0) between two polls. The
    /// original's function returns void, so the wait reads no status from
    /// it and cannot end on one.
    fn service_recovery(&mut self);
}

fn runlist_count(records: &[EngineRecord]) -> Result<u32, NvStatus> {
    // KernelFifo+338: one more than the highest runlist of a hardware engine.
    let engines = hardware_engine_count(records)?;
    let mut count = 0;
    for index in 0..engines {
        let runlist = translate(records, Selector::Index(index as u32), Column::RUNLIST)?.value;
        count = count.max(runlist);
    }
    Ok(count + 1)
}

fn restricted<S: Services>(services: &mut S, gpu: &GpuFlags, runlist: u32) -> Result<(), NvStatus> {
    if gpu.policy_applies() && services.restricted(runlist)? {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    Ok(())
}
impl GpuFlags {
    /// The predicate of _nv040361rm before its tree lookup.
    pub const fn policy_applies(&self) -> bool {
        !self.byte_917 && self.word_918 == 0 && !self.byte_926 && self.byte_52f3 && !self.byte_52f2
    }
}

/// OBJFIFO+2d8 _nv028277rm(gpu, fifo, descriptor, disable, 1).
fn set_scheduling<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    reference: &mut lpwr::Reference,
    runlist: u32,
    disable: bool,
) -> Result<NvStatus, NvStatus> {
    restricted(services, &inputs.gpu, runlist)?;
    let held = reference.acquire(services)?;
    let raw = services.read32(SCHEDULING_DISABLE)?;
    let bit = 1 << (runlist & 0x1f);
    services.write32(
        SCHEDULING_DISABLE,
        if disable { raw | bit } else { raw & !bit },
    )?;
    if held {
        reference.release(services)?;
    }
    Ok(NvStatus::OK)
}

/// OBJFIFO+3b0 _nv028192rm with _nv028190rm and +3b8 _nv028203rm for a
/// framebuffer descriptor. The original ignores the result of _nv028190rm.
fn submit<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    reference: &mut lpwr::Reference,
    runlists: u32,
    runlist: u32,
    address: u64,
    entries: u32,
) -> Result<NvStatus, NvStatus> {
    restricted(services, &inputs.gpu, runlist)?;
    if runlists <= runlist {
        services.log(LOG_SUBMIT, 0x6b_4100)?;
        return Ok(TIMEOUT);
    }
    let held = reference.acquire(services)?;
    let descriptor = context::Descriptor {
        address,
        address_space_70: 2,
        coherency_7c: 0,
    };
    let mut command = context::Command::new(&descriptor, runlist as u8, runlists, entries)?;
    services.write_combine_flush()?;
    let policy = inputs.gpu.policy();
    // _nv028203rm asks again; the answer above was that it is not restricted.
    command.submit_locked(services, &policy, |_| Ok(false))?;
    if held {
        reference.release(services)?;
    }
    Ok(NvStatus::OK)
}

/// _nv028101rm without a deferred completion: issue and wait.
///
/// The wait is _nv028344rm, which the original does not bound by a poll
/// count: it ends when the runlist's bit of 0x2638 reads clear, or when the
/// thread timeout record reads 0x65 at line 0x3e1 (exits 0 and 3). The
/// service _nv037737rm between two polls returns void, so neither its
/// outcome nor a slow preempt can end the wait early.
fn preempt<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    runlist: u32,
) -> Result<NvStatus, NvStatus> {
    restricted(services, &inputs.gpu, runlist)?;
    services.write32(preempt::PREEMPT, 1 << (runlist & 0x1f))?;
    let mask = 1 << (runlist & 0x1f);
    loop {
        if services.read32(preempt::PREEMPT)? & mask == 0 {
            return Ok(NvStatus::OK);
        }
        if services.timeout_check(0x3e1)? == TIMEOUT {
            services.log(LOG_RUNLIST, 0x3e3_1000)?;
            return Ok(NvStatus(3));
        }
        services.service_recovery();
    }
}

/// _nv028181rm(gpu, fifo, timeout, runlist, 0, 0, 0, 0).
fn stop_runlist<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    state: &mut State<'_>,
    runlists: u32,
    runlist: u32,
) -> Result<NvStatus, NvStatus> {
    restricted(services, &inputs.gpu, runlist)?;
    let Some(owner) = state
        .owners
        .get_mut(runlist as usize)
        .and_then(Option::as_mut)
    else {
        // _nv055498rm.
        services.log(LOG_OWNERS, 0x53d_0000)?;
        services.assert_failed(0x53d)?;
        services.log(LOG_RUNLIST, 0x4ba_1000)?;
        return Ok(NvStatus::INVALID_ARGUMENT);
    };
    // The owner's function at vtable +88: _nv004422rm -> _nv055557rm.
    if let Some(buffers) = owner.buffers {
        if buffers.byte_50c && buffers.word_504 != 0 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let address = *buffers
            .address
            .get(buffers.current as usize)
            .ok_or(INVALID_STATE)?;
        // _nv015976rm: length 0.
        let first = submit(
            services,
            inputs,
            &mut state.lpwr,
            runlists,
            runlist,
            address,
            0,
        )?;
        if first != NvStatus::OK {
            services.log(LOG_SCHEDULER, 0x451_1100)?;
            services.log(LOG_SCHEDULER, 0x117d_1000)?;
        }
        // _nv015977rm: the current entry count.
        let second = submit(
            services,
            inputs,
            &mut state.lpwr,
            runlists,
            runlist,
            address,
            buffers.entries,
        )?;
        if second != NvStatus::OK {
            services.log(LOG_SCHEDULER, 0x4dc_1100)?;
            services.log(LOG_SCHEDULER, 0x1184_1000)?;
            services.log(LOG_RUNLIST, 0x4c2_1000)?;
            services.log(LOG_RUNLIST, 0x4c7_1000)?;
            services.assert_status(second, 0x4c7)?;
            return Ok(second);
        }
        owner.scheduler_50 = false;
    }
    let status = preempt(services, inputs, runlist)?;
    if status != NvStatus::OK
        && !inputs.gpu.byte_917
        && inputs.gpu.word_918 == 0
        && !inputs.gpu.byte_926
    {
        return Ok(status);
    }
    Ok(NvStatus::OK)
}

/// The engine table row `index`: descriptor, runlist, FIFO tag, first PBDMA.
fn row(records: &[EngineRecord], index: u32) -> Result<(u32, u32, u32), NvStatus> {
    let selector = Selector::Index(index);
    let runlist = translate(records, selector, Column::RUNLIST)?.value;
    let tag = translate(records, selector, Column::FIFO_TAG)?.value;
    let pbdma = records
        .get(index as usize)
        .ok_or(NvStatus::INVALID_ARGUMENT)?
        .first_pbdma_word();
    Ok((runlist, tag, pbdma))
}

/// OBJFIFO+160 _nv027753rm(gpu, fifo, 0, enable, timeout).
fn program_context_switch_timeout<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    state: &mut State<'_>,
) -> Result<NvStatus, NvStatus> {
    let mut value = inputs.config.context_switch_timeout;
    let enable = inputs.config.context_switch_enable != 0;
    if value & 0x8000_0000 != 0 || (enable && value == 0) {
        return Ok(NvStatus::INVALID_ARGUMENT);
    }
    if enable {
        value |= 0x8000_0000;
    }
    let engines = hardware_engine_count(inputs.records)? as u32;
    let runlists = runlist_count(inputs.records)?;
    // _nv027770rm.
    for index in 0..engines {
        let (runlist, tag, pbdma) = row(inputs.records, index)?;
        // _nv027871rm; with the caller's flag set the busy answer is unused.
        services.read32(PBDMA_STATUS.wrapping_add(pbdma.wrapping_mul(4)))?;
        services.read32(ENGINE_STATUS.wrapping_add(tag.wrapping_mul(8)))?;
        restricted(services, &inputs.gpu, runlist)?;
        set_scheduling(services, inputs, &mut state.lpwr, runlist, true)?;
        services.timeout_start(inputs.config.wait_timeout_us)?;
        let status = stop_runlist(services, inputs, state, runlists, runlist)?;
        if status != NvStatus::OK {
            services.log(LOG_FIFO, 0xa15_1000)?;
            services.assert_status(status, 0xa15)?;
            services.log(LOG_ENGINES, 0xce1_1000)?;
            services.assert_status(status, 0xce1)?;
            services.log(LOG_TIMEOUT, 0x4b8_1000)?;
            services.assert_status(status, 0x4b8)?;
            return Ok(status);
        }
    }
    services.write32(CONTEXT_SWITCH_TIMEOUT, value)?;
    // _nv027803rm.
    for index in 0..engines {
        let (runlist, _, _) = row(inputs.records, index)?;
        restricted(services, &inputs.gpu, runlist)?;
        let status = set_scheduling(services, inputs, &mut state.lpwr, runlist, false)?;
        if status != NvStatus::OK {
            services.log(LOG_ENGINES, 0xcfe_1000)?;
            services.assert_status(status, 0xcfe)?;
            services.log(LOG_TIMEOUT, 0x4be_1000)?;
            services.assert_status(status, 0x4be)?;
            return Ok(status);
        }
    }
    Ok(NvStatus::OK)
}

/// _nv028308rm.
fn load_body<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    state: &mut State<'_>,
) -> Result<NvStatus, NvStatus> {
    if !inputs.objmc {
        services.log(LOG_FIFO, 0x1057_0000)?;
        services.assert_failed(0x1057)?;
        return Ok(NvStatus(0x56));
    }
    // _nv028145rm: GV100 is in the chip list that resets the host here.
    let mut engines = mc_reset::EngineList([0; 3]);
    engines.0[0] = 1 << MC_ENGINE_FIFO;
    mc_reset::reset_engines(services, inputs.mc, &mut state.mc, engines, 0)?;
    init::initialize_bif_fifo_shadow(services)?;
    // _nv028025rm.
    let masks = init::interrupt_masks(inputs.gpu.byte_911, inputs.gpu.byte_93b);
    state.fifo_7f0 = masks.fifo;
    init::initialize_interrupts(services, masks)?;
    init::initialize_pbdma_interrupts(services, inputs.pbdma_count)?;
    init::apply_register_overrides(services, inputs.overrides)?;
    let child = inputs.clock.gpu_22c8.and_then(|object| object.child_11d8);
    if child.is_some_and(|child| !child.byte_183) {
        // +118 _nv027681rm.
        clock_gating::load_blcg(services, inputs.clock, FIFO_BLOCK)?;
        clock_gating::load_slcg(services, inputs.clock, FIFO_BLOCK)?;
    }
    state.gpu_99f = true;
    if inputs.flags & 1 == 0 {
        let saved = state.debug_80d;
        state.debug_80d = 0;
        let status = program_context_switch_timeout(services, inputs, state)?;
        if status != NvStatus::OK {
            services.log(LOG_FIFO, 0x10a3_1000)?;
            services.assert_status(status, 0x10a3)?;
            return Ok(status);
        }
        state.debug_80d = saved;
    }
    init::initialize_timeouts(
        services,
        inputs.pbdma_count,
        inputs.config.pbdma_timeout,
        inputs.config.forced_7c7,
    )?;
    Ok(NvStatus::OK)
}

/// _nv028309rm(gpu, fifo, flags). Returns the executed original status; a
/// provider failure or an unsupported path is the outer error, and `state`
/// then holds the stores made up to that point.
pub fn load<S: Services>(
    services: &mut S,
    inputs: &Inputs<'_>,
    state: &mut State<'_>,
) -> Result<NvStatus, NvStatus> {
    services.timeout_start(0)?;
    let status = load_body(services, inputs, state)?;
    if status != NvStatus::OK {
        services.log(LOG_LOAD, 0x166_0000)?;
    }
    Ok(status)
}

/// What the unload reads besides the engine table.
#[derive(Clone, Copy)]
pub struct UnloadInputs<'a> {
    pub records: &'a [EngineRecord],
    /// GPU+915.
    pub attached_915: bool,
    pub gpu: GpuFlags,
    pub clock: clock_gating::Inputs,
    /// OBJFIFO+810.
    pub wait_timeout_us: u32,
    pub flags: u32,
    /// The pointer at +498 of the GPU+1ed0 object is set.
    pub memory_manager_498: bool,
}

pub const INTERRUPT: u32 = 0x2100;
pub const INTERRUPT_ENABLE: u32 = 0x2140;
pub const RUNLIST_EVENTS: u32 = 0x2a00;
/// Pending bits `unload` cannot service: the function at +718 (bit 8), the
/// PBDMA service +1f0 (bit 29) and _nv026827rm (bit 31) are not implemented.
pub const UNSERVICED_INTERRUPTS: u32 = 0xa000_0100;

/// OBJFIFO+688 _nv028258rm: every runlist with an event is handed to its
/// owner (_nv028263rm; the owners' function at vtable +b8 is empty and the
/// deferred-preempt table of OBJFIFO+7d8 is empty after a load), then the
/// events are acknowledged.
fn service_runlist_events<S: Services>(
    services: &mut S,
    records: &[EngineRecord],
    owners: &[Option<Owner>],
) -> Result<(), NvStatus> {
    let events = services.read32(RUNLIST_EVENTS)?;
    let runlists = runlist_count(records)?;
    let mut remaining = events;
    let mut runlist = 0;
    while remaining != 0 {
        if remaining & 1 != 0 {
            let status = if runlists <= runlist {
                services.log(LOG_RUNLIST, 0x433_1100)?;
                NvStatus::INVALID_ARGUMENT
            } else if owners
                .get(runlist as usize)
                .is_some_and(|owner| owner.is_some())
            {
                NvStatus::OK
            } else {
                services.log(LOG_OWNERS, 0x53d_0000)?;
                services.assert_failed(0x53d)?;
                services.log(LOG_RUNLIST, 0x462_1000)?;
                NvStatus::INVALID_ARGUMENT
            };
            if status != NvStatus::OK {
                services.log(LOG_RUNLIST, 0x2c9_1000)?;
                services.assert_status(status, 0x2c9)?;
                return Ok(());
            }
        }
        runlist += 1;
        remaining >>= 1;
    }
    services.write32(RUNLIST_EVENTS, events)
}

/// OBJFIFO+190 _nv028230rm for the pending bits outside `UNSERVICED_INTERRUPTS`.
fn service_interrupts<S: Services>(
    services: &mut S,
    records: &[EngineRecord],
    owners: &[Option<Owner>],
    pending: u32,
) -> Result<(), NvStatus> {
    let pending = pending & services.read32(INTERRUPT_ENABLE)?;
    if pending & UNSERVICED_INTERRUPTS != 0 {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    for (bit, detail, location) in [
        (1, 0x252c, 0x1445_1000),
        (0x1_0000, 0x256c, 0x1464_1000),
        (0x80_0000, 0, 0x1de6_0000),
        (0x100_0000, 0x258c, 0x1472_1000),
    ] {
        if pending & bit != 0 {
            if detail != 0 {
                services.read32(detail)?;
            }
            services.write32(INTERRUPT, bit)?;
            services.log(LOG_FIFO, location)?;
        }
    }
    if pending & 0x4000_0000 != 0 {
        service_runlist_events(services, records, owners)?;
    }
    Ok(())
}

/// OBJFIFO StateUnload _nv028312rm -> _nv028311rm with flags 0 on a GV100
/// whose scheduling object (OBJFIFO+860) does not exist yet: the second
/// clock-gating table of key 0x2000 gets its unload column (+120
/// _nv027819rm -> _nv030368rm), pending interrupts are serviced (+1c8
/// _nv028265rm), and the interrupt enables are cleared (+6b8 _nv027774rm).
///
/// Outer error `NOT_SUPPORTED`, before the access it would need: flag bit 0
/// (_nv027769rm), an object at +498 of the memory manager, byte 269 of the
/// GPU+22c8 object (the bracket of _nv030368rm), and an enabled pending bit
/// of `UNSERVICED_INTERRUPTS`.
pub fn unload<S: Services>(
    services: &mut S,
    inputs: &UnloadInputs<'_>,
    owners: &[Option<Owner>],
    gpu_99f: &mut bool,
) -> Result<NvStatus, NvStatus> {
    if inputs.flags & 1 != 0
        || inputs.memory_manager_498
        || inputs.clock.gpu_22c8.is_some_and(|object| object.byte_269)
    {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    services.timeout_start(0)?;
    // OBJFIFO+7c4 is set by the GV100 property initializer _nv005820rm.
    for &(offset, _, unloaded) in clock_gating::slcg_table(FIFO_BLOCK) {
        services.write32(offset, unloaded)?;
    }
    let pending = services.read32(INTERRUPT)?;
    if inputs.attached_915
        && !inputs.gpu.byte_917
        && inputs.gpu.word_918 == 0
        && !inputs.gpu.byte_926
    {
        services.timeout_start(inputs.wait_timeout_us)?;
        service_interrupts(services, inputs.records, owners, pending)?;
        services.read32(INTERRUPT)?;
    }
    services.write32(INTERRUPT_ENABLE, 0)?;
    services.write32(0x2528, 0)?;
    *gpu_99f = false;
    Ok(NvStatus::OK)
}

/// KernelFifo+208 _nv040417rm(gpu, fifo, enable, offset): the BAR1 base of
/// the USERD area. The early caller _nv028064rm passes (1, 0) after the load.
pub fn set_bar1_userd_base(
    io: &mut impl RegisterIo,
    enable: u32,
    offset: u64,
) -> Result<(), NvStatus> {
    let base = if enable & 0xff != 0 {
        (offset >> 12) as u32 & 0x0fff_ffff
    } else {
        0
    };
    io.write32(BAR1_USERD_BASE, base | (enable & 1) << 28)
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
