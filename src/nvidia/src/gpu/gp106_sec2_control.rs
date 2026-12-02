//! Selected GP106 SEC2 reset, VID context binding and HS completion leaves.
//! The owner supplies the actual FIFO-derived PMC enable mask and timeout
//! services. These interfaces do not construct a GPU or authenticate firmware.
use super::{gp106_sec2_boot::BASE, registers::RegisterIo};
use crate::mmu::gp106_sec2::Mapping;
use nv_rs_abi::NvStatus;

pub const TIMEOUT: NvStatus = NvStatus(0x65);

pub trait Io: RegisterIo {
    type Timer;
    /// Original _nv059509rm with duration=0, flags=0 (configured default).
    fn timeout_start(&mut self) -> Result<Self::Timer, NvStatus>;
    /// Original _nv059505rm; executed status is distinct from transport error.
    fn timeout_check(&mut self, timer: &mut Self::Timer, line: u32) -> Result<NvStatus, NvStatus>;
    fn delay_us(&mut self, us: u32) -> Result<(), NvStatus>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindStatus {
    pub request: Option<NvStatus>,
    pub finish: Option<NvStatus>,
}

fn bind_wait<I: Io>(io: &mut I, request: bool) -> Result<NvStatus, NvStatus> {
    let mut timer = io.timeout_start()?;
    loop {
        let done = if request {
            let pending = io.read32(BASE + 8)? & 8 != 0;
            let state = io.read32(BASE + 0xdc)? >> 12 & 7;
            pending && state == 5
        } else {
            io.read32(BASE + 0xdc)? & 0x7000 == 0
        };
        let status = io.timeout_check(&mut timer, 0x2a5)?;
        if status == TIMEOUT {
            for offset in [0xa4, 8, 0xdc] {
                io.read32(BASE + offset)?;
            }
            return Ok(status);
        }
        // _nv049819rm is empty on this path. Timeout wins over done.
        if done {
            if request {
                let value = io.read32(BASE + 4)?;
                io.write32(BASE + 4, value | 8)?;
            }
            return Ok(status);
        }
    }
}

/// _nv028759rm, DMA index 1, owned contiguous VID instance. The caller has
/// completed reset and made the Mapping's page tables visible. The original
/// void binder discards wait statuses; return them for the owner to record,
/// preserving the original second-wait ordering and timeout diagnostic reads.
pub fn bind<I: Io>(io: &mut I, mapping: &Mapping, skip_wait: bool) -> Result<BindStatus, NvStatus> {
    let value = io.read32(BASE + 0x48)?;
    io.write32(BASE + 0x48, value | 1)?;
    let value = io.read32(BASE + 0x604)?;
    io.write32(BASE + 0x604, value & !4)?;
    io.write32(
        BASE + 0x54,
        ((mapping.address(0) >> 12) as u32 & 0x0fff_ffff) | 0x4000_0000,
    )?;
    let value = io.read32(BASE + 0x90)?;
    io.write32(BASE + 0x90, value | 0x1_0000)?;
    let value = io.read32(BASE + 0xa4)?;
    io.write32(BASE + 0xa4, value | 8)?;
    let mut result = BindStatus {
        request: None,
        finish: None,
    };
    if !skip_wait {
        let request = bind_wait(io, true)?;
        result.request = Some(request);
        if request != TIMEOUT {
            let value = io.read32(BASE + 0x58)?;
            io.write32(BASE + 0x58, value | 2)?;
            result.finish = Some(bind_wait(io, false)?);
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResetFields {
    pub capable: bool, // Falcon+3a0, sticky when HWCFG1[5:4] == 3
    pub flag_3ab: bool,
    pub byte_5d4: u8,
    pub byte_5d5: u8,
    pub word_582: u16,
}
#[derive(Clone, Copy, Debug)]
pub struct ResetInputs {
    /// One enable bit from the actual KernelFifo/OBJMC translation. It is not
    /// a fixed GP106 constant; the core never substitutes a V100 mask.
    pub enable_mask: u32,
    pub boot0: u32,
    pub interrupt_managed: bool, // Falcon+3a6
}
impl ResetInputs {
    pub(super) fn validate(self) -> Result<(), ResetError> {
        if self.enable_mask.count_ones() != 1 {
            return Err(ResetError::EnableMask);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetError {
    EnableMask,
    Service(NvStatus),
}
impl From<NvStatus> for ResetError {
    fn from(status: NvStatus) -> Self {
        Self::Service(status)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetStatus {
    pub interface_scrub: Option<NvStatus>,
    pub engine_scrub: Option<NvStatus>,
}

fn scrub<I: Io>(io: &mut I) -> Result<NvStatus, NvStatus> {
    let value = io.read32(BASE + 0x40)?;
    io.write32(BASE + 0x40, value)?;
    let mut timer = io.timeout_start()?;
    let mut status = NvStatus::OK;
    while io.read32(BASE + 0x10c)? & 6 != 0 {
        status = io.timeout_check(&mut timer, 0x56)?;
        if status != NvStatus::OK {
            if status == TIMEOUT {
                io.read32(BASE + 0x10c)?;
            }
            break;
        }
    }
    Ok(status)
}

fn pulse<I: Io>(io: &mut I) -> Result<NvStatus, NvStatus> {
    // GP106 OBJSEC2+268 _nv055862rm, reached by interface+c8, followed
    // by that interface wrapper's Falcon+1a0 _nv028785rm.
    let value = io.read32(BASE + 0x3c0)?;
    io.write32(BASE + 0x3c0, value | 1)?;
    let value = io.read32(BASE + 0x3c0)?;
    io.write32(BASE + 0x3c0, value & !1)?;
    scrub(io)
}

/// _nv028467rm's privileged, single physical GPU, present OBJMC/engine path.
/// GP106 MC+158 is _nv043618rm; its single-engine mask is supplied by the
/// owner. Original scrub timeouts are logged and the sequence continues;
/// expose them explicitly, without treating the void reset as a ready grant.
pub fn reset<I: Io>(
    io: &mut I,
    fields: &mut ResetFields,
    inputs: ResetInputs,
    enable: bool,
) -> Result<ResetStatus, ResetError> {
    inputs.validate()?;
    let mask = inputs.enable_mask;
    let mut result = ResetStatus {
        interface_scrub: None,
        engine_scrub: None,
    };
    let current = io.read32(0x200)?;
    if !enable {
        if current & mask != 0 {
            let old = io.read32(BASE + 0x48)?;
            let next = old & !(2 | u32::from(inputs.interrupt_managed));
            if next != old {
                io.write32(BASE + 0x48, next)?;
            }
            io.delay_us(1)?;
            io.write32(BASE + 0x14, u32::MAX)?;
            let value = io.read32(0x200)?;
            io.write32(0x200, value & !mask)?;
            io.delay_us(2)?;
            result.interface_scrub = Some(pulse(io)?);
            io.read32(0x200)?;
        }
        fields.word_582 = 0;
        return Ok(result);
    }
    result.interface_scrub = Some(pulse(io)?);
    let value = io.read32(0x200)?;
    io.write32(0x200, value | mask)?;
    io.delay_us(2)?;
    let config = io.read32(BASE + 0x12c)?;
    if config >> 4 & 3 == 3 {
        fields.capable = true;
    }
    fields.byte_5d5 = (config >> 4 & 3) as u8;
    let again = io.read32(BASE + 0x12c)?;
    fields.flag_3ab = config >> 30 & 1 != 0;
    fields.byte_5d4 = (again << 4 | (again & 255) >> 6) as u8;
    result.engine_scrub = Some(scrub(io)?);
    io.read32(0x200)?;
    io.write32(BASE + 0x84, inputs.boot0)?;
    Ok(result)
}

/// _nv028782rm with the HS runner's default duration and flags. A halt read
/// precedes the timeout check. Return the last timer status, or OK when
/// the first read finds HALTED. TIMEOUT ends the loop immediately.
pub fn wait_halt<I: Io>(io: &mut I) -> Result<NvStatus, NvStatus> {
    let mut timer = io.timeout_start()?;
    let mut status = NvStatus::OK;
    while io.read32(BASE + 0x100)? & 0x10 == 0 {
        status = io.timeout_check(&mut timer, 0x76)?;
        if status == TIMEOUT {
            break;
        }
    }
    Ok(status)
}

/// Actual VM/mapping services consumed after a successful native halt. Each
/// method must finish its named operation before returning; transport errors
/// leave the owner's partial teardown state retained for recovery. A provider
/// with multiple release substeps must retain their progress internally.
pub trait Retire: Io {
    fn unmap_image(&mut self) -> Result<(), NvStatus>;
    fn unpin_space(&mut self) -> Result<(), NvStatus>;
    fn destroy_space(&mut self) -> Result<(), NvStatus>;
    fn release_instance(&mut self) -> Result<(), NvStatus>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunState {
    pub running: bool,
    pub mapped: bool,
    pub pinned: bool,
    pub space: bool,
    pub instance: bool,
}
/// _nv028781rm's single-mapping path with successful teardown services.
/// A nonzero final halt status retains all resources. Completed service
/// stages are tracked separately so recovery can resume at the failed release.
pub fn finish<I: Retire>(io: &mut I, state: &mut RunState) -> Result<NvStatus, NvStatus> {
    if !state.running {
        return Ok(NvStatus::OK);
    }
    let status = wait_halt(io)?;
    if status != NvStatus::OK {
        return Ok(status);
    }
    io.write32(BASE + 4, 0)?;
    if state.mapped {
        io.unmap_image()?;
        state.mapped = false;
    }
    if state.pinned {
        io.unpin_space()?;
        state.pinned = false;
    }
    if state.space {
        io.destroy_space()?;
        state.space = false;
    }
    if state.instance {
        io.release_instance()?;
        state.instance = false;
    }
    state.running = false;
    Ok(status)
}

#[cfg(test)]
#[path = "gp106_sec2_control_tests.rs"]
mod tests;
