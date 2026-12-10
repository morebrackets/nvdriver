//! GV100 FECS/GPCCS start and context size discovery: `_nv033633rm(gpu,
//! graphics)`, as KernelGraphics PostLoad first reaches it on a first open
//! (transcript lines 166380-167097), and the Graphics PostUnload.
//!
//! Original chain, in call-site order:
//!
//! 1. nothing when GRinfo+154 (the main context size) is already set;
//! 2. KernelGraphics+198 `_nv041053rm(gpu, kgr, 0)`: 0x409044 is read
//!    (+180 `_nv041021rm`) and written back with bit 31 clear;
//!    KernelGraphics+1a9 = 0;
//! 3. Graphics+10e0 `_nv031609rm`: the start of FECS and then GPCCS. One
//!    provider call here (`Io::start_falcons`; core `falcon_ls_start`); a
//!    status other than 0 is the result;
//! 4. `_nv027644rm`: the wait for mailbox 0 == 1 (`_nv031757rm` ->
//!    `_nv055403rm`: failure operator 5 "never", no extra work), then
//!    FECS+1f8 = 1 and FECS+90 `_nv027352rm`, which reads 0x409818. After a
//!    wait that ended by time the same function is called, FECS+1f8 stays
//!    clear and the result is 0x65;
//! 5. Graphics+10f8 `_nv033346rm` -> `_nv033345rm` -> +1100 `_nv033527rm`:
//!    0x409800 = 0, method 0x21 with data 0x3fffffff, no wait. Then, for each
//!    of Graphics+15b1, +15b2, +15b3 that is set: 0x409800 = 0, method 0xd,
//!    0xf, 0xe and a wait for mailbox 0 == 1; a failed wait gives 0xffff;
//! 6. Graphics+bf0 `_nv032221rm`: 0x409c24 = 0xe0002;
//! 7. Graphics+1290 `_nv032877rm` (three times 0x100) and +c78:
//!    GRinfo+4f0 = 0x200 + GPC count * 0x100;
//! 8. MemorySystem+1130 `_nv045007rm`: the slice count of every LTC (+b28
//!    `_nv044978rm`: bits 31:28 of unit register 0x480; the broadcast unit
//!    first), the LTC count (+b10 `_nv044754rm`: 0x12006c bits 4:0). The mask
//!    it builds goes to Graphics+1458, which is empty on a GV100, so only the
//!    reads and the failure statuses remain (transcript lines 167042-167059);
//!    then Graphics+1460 (empty);
//! 9. ten calls of `_nv031818rm`, one per context buffer: `_nv041186rm`
//!    selects all ten with Graphics+160c set and 0, 2 and 8 without; +1098
//!    `_nv031821rm` asks FECS for four of them (0x409800 = 0, a method, a
//!    wait for mailbox 0 != 0: main 0x10, zcull 0x16, PM 0x25, preemption
//!    0x1a) and computes four (spill, beta, page pool, patch); the other two
//!    are zero;
//! 10. the Lpwr tests, Graphics+1418 and +ab0 (empty).
//!
//! The Graphics object keeps FECS+1f8 and GRinfo+154 across StateUnload:
//! `_nv033671rm` makes the same accesses whether they are set or not (rows U
//! of the oracle).
//!
//! Not reproduced, and refused before any access: GPU+4de4, a Graphics
//! instance other than 0 or MIG in use, GRinfo+0 clear (Graphics not
//! initialised: method 0xc and other size sources), an Lpwr control object
//! with a control or a mask bit set (on a GV100 its dword +e0 and its masks
//! at +1820 are zero from construction). A value 0x16, 0x17 or 0x18 in
//! 0x409818 makes the original spin in `_nv027352rm` (`jmp .`); here that is
//! `Error::Unsupported` after the same accesses.
//!
//! Compared with the original instructions by
//! `tools/check_gpu_graphics_fecs_start_binary.py`.
use super::fecs_mailbox::{self, Condition, Request, Submission, SubmitIo, Timing, WaitIo};
use super::registers::RegisterIo;
use nv_rs_abi::NvStatus;

pub const FECS_CTXSW_CONTROL: u32 = 0x40_9044;
pub const FECS_MAILBOX0: u32 = 0x40_9800;
pub const FECS_MAILBOX6: u32 = 0x40_9818;
pub const FECS_HOST_INTERRUPT_ENABLE: u32 = 0x40_9c24;
pub const FECS_HOST_INTERRUPT_VALUE: u32 = 0xe_0002;
pub const LTC_COUNT: u32 = 0x12_006c;
/// LTC unit registers as `_nv044445rm` cuts them on a GV100
/// (MemorySystem+11a8): unit `n` at 0x140000 + 0x2000 * n and the broadcast
/// unit, the last object of the table, at 0x17e000.
pub const LTC_BASE: u32 = 0x14_0000;
pub const LTC_STRIDE: u32 = 0x2000;
pub const LTC_BROADCAST: u32 = 0x17_e000;
pub const LTC_SLICES: u32 = 0x480;
pub const PMC_ENABLE: u32 = 0x200;
pub const PMC_ENABLE_GRAPHICS: u32 = 0x1000;
pub const SUBCONTEXT_COUNT: u32 = 0x40_4030;

pub const METHOD_WATCHDOG: u32 = 0x21;
pub const WATCHDOG_DATA: u32 = 0x3fff_ffff;
/// The table at `.rodata` 0x5e06128 (main, zcull, PM) and the constant of
/// `_nv031821rm` (preemption).
pub static SIZE_METHODS: [u32; 4] = [0x10, 0x16, 0x25, 0x1a];
/// Graphics+15b1, +15b2, +15b3: method and the line of the failed wait.
static OPTIONAL_METHODS: [(u32, u32); 3] = [(0xd, 0x83b), (0xf, 0x852), (0xe, 0x868)];

pub const TIMEOUT: NvStatus = NvStatus(0x65);
pub const INVALID_STATE: NvStatus = NvStatus(0x40);
pub const INSUFFICIENT: NvStatus = NvStatus(0x5b);
pub const GENERIC: NvStatus = NvStatus(0xffff);

/// Context buffers in the order of GRinfo+154.
pub const MAIN: usize = 0;
pub const ZCULL: usize = 1;
pub const PM: usize = 2;
pub const PREEMPT: usize = 3;
pub const SPILL: usize = 4;
pub const BETA_CB: usize = 5;
pub const PAGEPOOL: usize = 6;
pub const RTV_CB: usize = 7;
pub const PATCH: usize = 8;
pub const SETUP: usize = 9;
pub const BUFFERS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// An original branch this module does not reproduce.
    Unsupported(&'static str),
    /// A provider or a register access failed.
    Provider(NvStatus),
}

pub trait Io: SubmitIo<Unavailable = NvStatus> + WaitIo<Unavailable = NvStatus> {
    /// Graphics+10e0 `_nv031609rm(gpu, graphics)`: FECS start, then GPCCS
    /// start; the status it returns.
    fn start_falcons(&mut self) -> Result<NvStatus, NvStatus>;
    /// `_nv046745rm(line)`.
    fn assertion(&mut self, line: u32) -> Result<(), NvStatus>;
    /// `_nv046747rm(status, line)`.
    fn status_report(&mut self, status: NvStatus, line: u32) -> Result<(), NvStatus>;
}

/// The values GPU+420 `_nv030624rm` returns on a chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Ids 0x14 and 0x17: their product is the TPC count without GRinfo+530.
    pub id_14: u32,
    pub id_17: u32,
    pub id_1c: u32,
    pub id_1e: u32,
    /// Id 0x25: the number of LTC units (MemorySystem+8d08 less one).
    pub id_25: u32,
    pub id_2f: u32,
}

/// GV100 (chip HAL 0x23), row C of the oracle.
pub const GV100: Chip = Chip {
    id_14: 6,
    id_17: 7,
    id_1c: 3,
    id_1e: 3,
    id_25: 0x10,
    id_2f: 0,
};

/// GRinfo words the computed sizes read. Graphics+d80 `_nv033724rm` clamps
/// the first six in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffers {
    pub grinfo_c: u32,
    pub grinfo_14: u32,
    pub grinfo_18: u32,
    pub grinfo_1c: u32,
    pub grinfo_20: u32,
    pub grinfo_28: u32,
    pub grinfo_2c: u32,
    pub grinfo_40: u32,
}

/// What the Graphics constructor `_nv031721rm` leaves on a GV100 when none
/// of the registry keys RMFermiCBSize, RMFermiAlphaCBSize, RMGfxpCBSize,
/// RMGfxpSpillSize and RMFermiPagepoolSize has a value (row C).
pub const GV100_BUFFERS: Buffers = Buffers {
    grinfo_c: 0x6c0,
    grinfo_14: 0x480,
    grinfo_18: 0xc00,
    grinfo_1c: 0x800,
    grinfo_20: 0xd10,
    grinfo_28: 0xd10,
    grinfo_2c: 0x4b0,
    grinfo_40: 0x200,
};
/// Graphics+15c0 from the GV100 property initializer; registry key
/// RMSetupBetaAsTpcPerPpcMax replaces it.
pub const GV100_GR_15C0: bool = true;

/// The Lpwr control object (Lpwr+11c0) as far as the routine tests it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lpwr {
    /// Dword +e0: the supported controls (0 on a GV100, `gr_level::pg_controls`).
    pub controls_e0: u32,
    /// Dword +1820 (0 on a GV100, row C).
    pub mask_1820: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// GPU+4de4 (refused).
    pub gpu_4de4: bool,
    /// GPU+e00: two assertions around the 0x409044 accesses.
    pub gpu_e00: bool,
    /// GPU+1e18, GPU+90e and GPU+4de2: the interval of every wait.
    pub gpu_1e18: u32,
    pub gpu_90e: bool,
    pub gpu_4de2: bool,
    /// `_nv041838rm`: GPU+92d with the KernelMIGManager's partitioning
    /// fields (refused; GPU+92d is clear on a GV100).
    pub mig: bool,
    /// Graphics+1600 (refused unless 0).
    pub instance: u32,
    /// GRinfo+0: 1 once `_nv033662rm` (InitLocked) completed (refused when 0).
    pub grinfo_0: u32,
    /// Graphics+15b1, +15b2, +15b3: no property initializer of the class
    /// stores them on a GV100.
    pub gr_15b1: bool,
    pub gr_15b2: bool,
    pub gr_15b3: bool,
    /// Graphics+15c0.
    pub gr_15c0: bool,
    /// Graphics+160c.
    pub three_d: bool,
    /// Graphics+45f4: one assertion at the end.
    pub gr_45f4: bool,
    /// Graphics+c78 `_nv032989rm`: the GPC count.
    pub gpc_count: u32,
    pub chip: Chip,
    /// GRinfo+530 and +550: the TPC total of InitLocked (`gr_init`).
    pub grinfo_530: bool,
    pub grinfo_550: u32,
    /// KernelFifo+170 `_nv040326rm(gpu, kfifo, 0)`: see [`subcontext_count`].
    pub max_subcontexts: u32,
    /// The Lpwr+11c0 object, if GPU+22c8 and it exist.
    pub lpwr: Option<Lpwr>,
}

/// Object state the routine reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// GRinfo+154: ten sizes; the first doubles as "sizes discovered".
    pub sizes: [u32; BUFFERS],
    pub buffers: Buffers,
    pub grinfo_4f0: u32,
    /// FECS+1f8.
    pub fecs_running: bool,
    /// KernelGraphics+1a9.
    pub kgr_1a9: bool,
}

impl State {
    pub const fn new(buffers: Buffers) -> Self {
        Self {
            sizes: [0; BUFFERS],
            buffers,
            grinfo_4f0: 0,
            fecs_running: false,
            kgr_1a9: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// What the original returns.
    pub status: NvStatus,
    /// Graphics+10e0 was called.
    pub started: bool,
    /// The mailbox value that ended the ready wait, if it was reached.
    pub ready: Option<u32>,
    /// 0x409818 as FECS+90 read it.
    pub mailbox6: Option<u32>,
    /// Slices per LTC (broadcast unit) and the LTC count, once read.
    pub ltc_slices: Option<u32>,
    pub ltc_count: Option<u32>,
    /// Bit n: FECS answered the size query of buffer n.
    pub answered: u32,
}

impl Default for Outcome {
    fn default() -> Self {
        Self {
            status: NvStatus::OK,
            started: false,
            ready: None,
            mailbox6: None,
            ltc_slices: None,
            ltc_count: None,
            answered: 0,
        }
    }
}

fn provider<T>(result: Result<T, NvStatus>) -> Result<T, Error> {
    result.map_err(Error::Provider)
}

fn mailbox<T>(result: Result<T, fecs_mailbox::Error<NvStatus>>) -> Result<T, Error> {
    result.map_err(|error| match error {
        fecs_mailbox::Error::Mailbox => Error::Provider(NvStatus::INVALID_ARGUMENT),
        fecs_mailbox::Error::Register(status) | fecs_mailbox::Error::Unavailable(status) => {
            Error::Provider(status)
        }
    })
}

/// 0x409800 = 0 and the method, as every sender here does.
fn send<S: Io>(io: &mut S, method: u32, data: u32) -> Result<(), Error> {
    provider(io.write32(FECS_MAILBOX0, 0))?;
    mailbox(fecs_mailbox::submit(
        io,
        Submission {
            method,
            data,
            clear_index: 0,
            clear_value: 0,
        },
    ))
}

/// `_nv031757rm(gpu, gr, 0, &value, operation, value, 5, 0)`.
fn wait<S: Io>(
    io: &mut S,
    inputs: &Inputs,
    operation: u32,
    value: u32,
) -> Result<fecs_mailbox::Completion, Error> {
    mailbox(fecs_mailbox::wait(
        io,
        Request {
            index: 0,
            success: Condition { operation, value },
            failure: Condition {
                operation: 5,
                value: 0,
            },
            extra_work: false,
            timing: Timing {
                field_1e18: inputs.gpu_1e18,
                field_90e: inputs.gpu_90e,
                field_4de2: inputs.gpu_4de2,
            },
        },
    ))
}

/// FECS+90 `_nv027352rm`.
fn fecs_slot_90<S: Io>(io: &mut S, outcome: &mut Outcome) -> Result<(), Error> {
    let value = provider(io.read32(FECS_MAILBOX6))?;
    outcome.mailbox6 = Some(value);
    if value.wrapping_sub(0x16) <= 2 {
        provider(io.assertion(0x50))?;
        return Err(Error::Unsupported(
            "FECS reports error 0x16..0x18 in mailbox 6: the original does not return",
        ));
    }
    Ok(())
}

/// Graphics+d80 `_nv033724rm`.
fn clamp<S: Io>(io: &mut S, chip: &Chip, buffers: &mut Buffers) -> Result<(), Error> {
    if !clamp_buffers(chip, buffers) {
        return provider(io.assertion(0x194));
    }
    Ok(())
}

/// Graphics+d80 `_nv033724rm` (GV100) on the GRinfo words. Returns false, with the words
/// unchanged, where the original asserts (GPU+420 id 0x1e is zero).
pub const fn clamp_buffers(chip: &Chip, buffers: &mut Buffers) -> bool {
    if chip.id_1e == 0 {
        return false;
    }
    let limit = 0x3f_ffff / chip.id_1e;
    buffers.grinfo_c = min(buffers.grinfo_c, limit);
    buffers.grinfo_14 = min(buffers.grinfo_14, buffers.grinfo_c);
    buffers.grinfo_20 = min(buffers.grinfo_20, limit);
    buffers.grinfo_28 = min(buffers.grinfo_28, buffers.grinfo_20);
    buffers.grinfo_14 = min(buffers.grinfo_14, buffers.grinfo_28);
    let small = 0xffff / chip.id_1e;
    if buffers.grinfo_18 > small {
        buffers.grinfo_18 = small & !3;
    }
    buffers.grinfo_1c = min(buffers.grinfo_1c, buffers.grinfo_18);
    true
}

const fn min(a: u32, b: u32) -> u32 {
    if a < b {
        a
    } else {
        b
    }
}

/// Graphics+c90 `_nv033010rm` without MIG.
const fn tpc_total(inputs: &Inputs) -> u32 {
    if inputs.grinfo_530 {
        inputs.grinfo_550
    } else {
        inputs.chip.id_14.wrapping_mul(inputs.chip.id_17)
    }
}

/// Graphics+1158 `_nv031649rm` with `_nv031648rm` (0x1000).
pub const fn patch_bytes(max_subcontexts: u32, tpcs: u32, id_2f: u32) -> u32 {
    let units = tpcs.wrapping_add(id_2f);
    let per_context = (units.wrapping_add(0x1f) >> 5)
        .wrapping_add(2)
        .wrapping_add(units.wrapping_add(3) >> 2);
    (0x200f_u32.wrapping_add(max_subcontexts.wrapping_mul(per_context).wrapping_mul(8))
        & 0xffff_f000)
        .wrapping_add(0x2000)
}

/// MemorySystem+1130 `_nv045007rm` as far as a GV100 keeps anything of it.
fn ltc_query<S: Io>(io: &mut S, inputs: &Inputs, outcome: &mut Outcome) -> Result<NvStatus, Error> {
    let units = inputs.chip.id_25;
    let unit = |index: u32| {
        LTC_BASE
            .wrapping_add(LTC_STRIDE.wrapping_mul(index))
            .wrapping_add(LTC_SLICES)
    };
    // +b28 with index -1: the broadcast unit.
    let slices = provider(io.read32(LTC_BROADCAST + LTC_SLICES))? >> 28;
    if slices == 0 {
        provider(io.assertion(0x409))?;
    }
    outcome.ltc_slices = Some(slices);
    if units == 0 || slices == 0 {
        provider(io.assertion(0x51a))?;
        return Ok(INVALID_STATE);
    }
    if units > 0x40 {
        provider(io.assertion(0x51b))?;
        return Ok(INSUFFICIENT);
    }
    let bits = u64::from(units) * u64::from(slices) + 0x1f;
    let words = (bits >> 5) as u32;
    if bits > 0x11f || words > 8 {
        provider(io.assertion(0x51f))?;
        return Ok(INVALID_STATE);
    }
    let count = provider(io.read32(LTC_COUNT))? & 0x1f;
    if count == 0 {
        provider(io.assertion(0x3f1))?;
    }
    outcome.ltc_count = Some(count);
    if count > units {
        provider(io.assertion(0x56a))?;
        return Ok(INVALID_STATE);
    }
    if count == 0 {
        provider(io.assertion(0x56d))?;
        return Ok(INVALID_STATE);
    }
    let mut bit = 0u32;
    for index in 0..count {
        let own = provider(io.read32(unit(index)))? >> 28;
        if own == 0 {
            provider(io.assertion(0x409))?;
            provider(io.assertion(0x573))?;
            return Ok(INVALID_STATE);
        }
        let word = bit >> 5;
        if words <= word {
            provider(io.assertion(0x578))?;
            return Ok(INVALID_STATE);
        }
        if 0x20 - (bit & 0x1f) < slices && words <= word + 1 {
            provider(io.assertion(0x583))?;
            return Ok(INVALID_STATE);
        }
        bit = bit.wrapping_add(slices);
    }
    Ok(NvStatus::OK)
}

/// One call of `_nv031818rm`: the size of buffer `index`.
fn size<S: Io>(
    io: &mut S,
    inputs: &Inputs,
    state: &mut State,
    outcome: &mut Outcome,
    index: usize,
) -> Result<NvStatus, Error> {
    // _nv041186rm.
    if !inputs.three_d && 0x105 >> index & 1 == 0 {
        state.sizes[index] = 0;
        return Ok(NvStatus::OK);
    }
    match index {
        MAIN | ZCULL | PM | PREEMPT => {
            send(io, SIZE_METHODS[index], 0)?;
            let completion = wait(io, inputs, 1, 0)?;
            state.sizes[index] = completion.value;
            if completion.status != NvStatus::OK {
                let line = if index == PREEMPT { 0xba } else { 0x1061 };
                provider(io.status_report(completion.status, line))?;
                return Ok(completion.status);
            }
            outcome.answered |= 1 << index;
        }
        SPILL => {
            state.sizes[index] = inputs
                .gpc_count
                .wrapping_mul(state.buffers.grinfo_2c)
                .wrapping_mul(0x100);
        }
        BETA_CB => {
            clamp(io, &inputs.chip, &mut state.buffers)?;
            let tpcs = tpc_total(inputs);
            let units = if inputs.gr_15c0 {
                inputs
                    .gpc_count
                    .wrapping_mul(inputs.chip.id_1e)
                    .wrapping_mul(inputs.chip.id_1c)
            } else {
                tpcs
            };
            let words = units
                .wrapping_mul(state.buffers.grinfo_28)
                .wrapping_add(tpcs.wrapping_mul(state.buffers.grinfo_18));
            state.sizes[index] = (words.wrapping_mul(0x20) & 0xffff_ff80).wrapping_add(0x80);
        }
        PAGEPOOL => state.sizes[index] = state.buffers.grinfo_40 << 8,
        PATCH => {
            state.sizes[index] =
                patch_bytes(inputs.max_subcontexts, tpc_total(inputs), inputs.chip.id_2f);
        }
        // RTV_CB and SETUP: `_nv031820rm` stores zero on this chip.
        _ => state.sizes[index] = 0,
    }
    Ok(NvStatus::OK)
}

fn body<S: Io>(
    io: &mut S,
    inputs: &Inputs,
    state: &mut State,
    outcome: &mut Outcome,
) -> Result<NvStatus, Error> {
    // KernelGraphics+198 (_nv041053rm) with +180 (_nv041021rm).
    if inputs.gpu_e00 {
        provider(io.assertion(0x2e))?;
    }
    let control = provider(io.read32(FECS_CTXSW_CONTROL))?;
    if inputs.gpu_e00 {
        provider(io.assertion(0x61))?;
    }
    provider(io.write32(FECS_CTXSW_CONTROL, control & 0x7fff_ffff))?;
    state.kgr_1a9 = false;

    outcome.started = true;
    let status = provider(io.start_falcons())?;
    if status != NvStatus::OK {
        return Ok(status);
    }

    // _nv027644rm.
    let completion = wait(io, inputs, 0, 1)?;
    if completion.status != NvStatus::OK {
        fecs_slot_90(io, outcome)?;
        provider(io.assertion(0x88))?;
        return Ok(TIMEOUT);
    }
    outcome.ready = Some(completion.value);
    state.fecs_running = true;
    fecs_slot_90(io, outcome)?;

    // Graphics+10f8.
    send(io, METHOD_WATCHDOG, WATCHDOG_DATA)?;
    for (index, &(method, line)) in OPTIONAL_METHODS.iter().enumerate() {
        let wanted = match index {
            0 => inputs.gr_15b1,
            1 => inputs.gr_15b2,
            _ => inputs.gr_15b3,
        };
        if !wanted {
            continue;
        }
        send(io, method, 0)?;
        if wait(io, inputs, 0, 1)?.status != NvStatus::OK {
            provider(io.assertion(line))?;
            return Ok(GENERIC);
        }
    }

    provider(io.write32(FECS_HOST_INTERRUPT_ENABLE, FECS_HOST_INTERRUPT_VALUE))?;
    state.grinfo_4f0 = 0x200_u32.wrapping_add(inputs.gpc_count.wrapping_mul(0x100));

    let status = ltc_query(io, inputs, outcome)?;
    if status != NvStatus::OK {
        provider(io.status_report(status, 0x9e8))?;
        return Ok(status);
    }

    for index in 0..BUFFERS {
        let status = size(io, inputs, state, outcome, index)?;
        if status != NvStatus::OK {
            provider(io.status_report(status, 0x9fc))?;
            return Ok(status);
        }
    }
    if inputs.gr_45f4 {
        provider(io.assertion(0xa57))?;
    }
    Ok(NvStatus::OK)
}

/// What [`discover`] refuses, without any access.
pub fn refusal(inputs: &Inputs) -> Option<&'static str> {
    if inputs.gpu_4de4 {
        return Some("GPU+4de4: the FECS and GPCCS error words are preset");
    }
    if inputs.mig || inputs.instance != 0 {
        return Some("a Graphics instance other than 0 or MIG in use");
    }
    if inputs.grinfo_0 == 0 {
        return Some("GRinfo+0 clear: Graphics InitLocked did not complete");
    }
    match inputs.lpwr {
        Some(lpwr) if lpwr.controls_e0 != 0 || lpwr.mask_1820 != 0 => {
            Some("an Lpwr control object with a control or a mask bit set")
        }
        _ => None,
    }
}

/// `_nv033633rm(gpu, graphics)`. The outer `Err` is a refusal or a provider
/// failure; `Outcome::status` is what the original returns. After a status
/// other than 0 the Falcons may be running (`Outcome::started`,
/// `State::fecs_running`).
pub fn discover<S: Io>(io: &mut S, inputs: &Inputs, state: &mut State) -> Result<Outcome, Error> {
    let mut outcome = Outcome::default();
    if state.sizes[MAIN] != 0 {
        return Ok(outcome);
    }
    if let Some(text) = refusal(inputs) {
        return Err(Error::Unsupported(text));
    }
    outcome.status = body(io, inputs, state, &mut outcome)?;
    Ok(outcome)
}

/// KernelFifo+170 `_nv040326rm(gpu, kfifo, 0)`, the subcontext count the
/// patch buffer size uses, at its first call (KernelFifo+3c0 still zero):
/// +178 `_nv040324rm` -> Graphics+14f0 `_nv032981rm`, which reads 0x404030
/// bits 11:0 when Graphics+d10 `_nv033245rm` finds PMC enable bit 12 set.
/// The original caches a value below 0x60 that is not zero at KernelFifo+3c0
/// and does not read again (the traced first open read 0x40 at line 140981,
/// before the FIFO load).
///
/// `kfifo_44d` is KernelFifo+44d (set on a GV100, rows K); with it clear the
/// answer is 2 without an access. Not reproduced: `_nv054300rm` true and
/// Graphics+15ce set (both clear in the rows).
pub fn subcontext_count<S: Io>(io: &mut S, kfifo_44d: bool) -> Result<u32, NvStatus> {
    if !kfifo_44d {
        return Ok(2);
    }
    if io.read32(PMC_ENABLE)? & PMC_ENABLE_GRAPHICS == 0 {
        io.assertion(0xf4c)?;
        return Ok(0);
    }
    let count = io.read32(SUBCONTEXT_COUNT)? & 0xfff;
    if count >= 0x60 {
        io.assertion(0xcb)?;
        return Ok(0);
    }
    Ok(count)
}

/// The delay of the PostUnload.
pub trait PostUnloadIo: RegisterIo {
    /// `_nv049598rm(microseconds)`.
    fn delay_us(&mut self, microseconds: u32) -> Result<(), NvStatus>;
}

/// Graphics PostUnload `_nv033666rm(gpu, graphics)` for instance 0 without
/// MIG: unless Graphics+15ab is set (registry RMSkipGrResetForInstSys = 1),
/// `_nv033520rm(gpu, graphics, 0)` disables the Graphics engine: OBJMC+150
/// `_nv043634rm` with the engine list {0x54} -> +158 `_nv043619rm`, +190
/// `_nv043639rm` -> `_nv041568rm`: PMC enable bit 12 is cleared and 2 us
/// pass; then Graphics+cf8 (empty). Status 0. FECS and GPCCS lose their
/// clock with it.
///
/// PreUnload `_nv033668rm(gpu, graphics, 0)` only releases the descriptor
/// and the buffer at GRinfo+138 and +140 (`_nv032744rm`); with both null, as
/// the direct path leaves them, it makes no access (row P).
pub fn post_unload<S: PostUnloadIo>(io: &mut S, gr_15ab: bool) -> Result<NvStatus, NvStatus> {
    if !gr_15ab {
        let enable = io.read32(PMC_ENABLE)?;
        io.write32(PMC_ENABLE, enable & !PMC_ENABLE_GRAPHICS)?;
        io.delay_us(2)?;
    }
    Ok(NvStatus::OK)
}

#[cfg(test)]
#[path = "gr_fecs_start_tests.rs"]
mod tests;
