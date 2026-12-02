//! GP106 _nv034591rm/_nv040843rm's ordinary Falcon single-VID-PDB path:
//! address-space flags=0x4000000, mode=1, no routed PASID on this HAL.
//! Caller holds the physical PF's operation/register lease, keeps it attached
//! and outside reset, and owns the live sysmem flush backing programmed at
//! 0x100c10. The unbound Mapping and every backing remain owned on errors.
//! Publication also requires KernelBus+acc1=0 (ordinary FB-flush path).
use super::registers::RegisterIo;
use crate::mmu::gp106_sec2::Mapping;
use nv_rs_abi::NvStatus;

pub trait Io: RegisterIo {
    type Timer;
    fn timeout_start(&mut self, flags: u32) -> Result<Self::Timer, NvStatus>;
    fn timeout_check(&mut self, timer: &mut Self::Timer, line: u32) -> Result<NvStatus, NvStatus>;
    fn reset_thread_timeout(&mut self) -> Result<NvStatus, NvStatus>;
    /// GPU+1a0 reached only by _nv018613rm's timeout diagnostic.
    fn flush_timeout_diagnostic(&mut self) -> Result<(), NvStatus>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Space,
    Ack,
    Flush,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Service(NvStatus),
    Executed { phase: Phase, status: NvStatus },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Publication {
    /// The original mapper discards this executed bus-flush status and still
    /// invalidates. Preserve it for the owner instead of claiming full success.
    pub pre_flush: NvStatus,
}
impl From<NvStatus> for Error {
    fn from(status: NvStatus) -> Self {
        Self::Service(status)
    }
}

fn wait<I: Io>(io: &mut I, timer: &mut I::Timer, phase: Phase) -> Result<(), Error> {
    let (mask, line) = if phase == Phase::Space {
        (0xff0000, 0xb2)
    } else {
        (0x8000, 0xdd)
    };
    while io.read32(0x100c80)? & mask == 0 {
        let status = io.timeout_check(timer, line)?;
        if status != NvStatus::OK {
            return Err(Error::Executed { phase, status });
        }
    }
    Ok(())
}

/// Post-upload PDB invalidate before context bind. Native GP106 +178 returns
/// one post-flush, +180 reports NOT_SUPPORTED (accepted by the RM wrapper),
/// and +170 encodes the VID root. The shared Space/Ack timer uses 0x105;
/// the subsequent FB flush starts its own ordinary default timeout.
pub fn invalidate<I: Io>(io: &mut I, mapping: &Mapping) -> Result<(), Error> {
    let root = mapping.address(1);
    let mut timer = io.timeout_start(0x105)?;
    wait(io, &mut timer, Phase::Space)?;
    io.write32(0x100cb8, ((root >> 12) as u32) << 4)?;
    io.write32(0x100cec, (root >> 40) as u32)?;
    io.write32(0x100cbc, 0x8000_0081)?;
    wait(io, &mut timer, Phase::Ack)?;
    let status = framebuffer_flush(io)?;
    if status == NvStatus::OK {
        Ok(())
    } else {
        Err(Error::Executed {
            phase: Phase::Flush,
            status,
        })
    }
}

/// _nv026124rm's ordinary mapping tail: KernelBus+4a8(flags=3), then
/// GVASPACE+1d8(mode=1). A native pre-flush timeout does not skip invalidate.
pub fn publish<I: Io>(io: &mut I, mapping: &Mapping) -> Result<Publication, Error> {
    let pre_flush = framebuffer_flush(io)?;
    invalidate(io, mapping)?;
    Ok(Publication { pre_flush })
}

fn framebuffer_flush<I: Io>(io: &mut I) -> Result<NvStatus, NvStatus> {
    // Original executed reset status is discarded; unavailable service is not.
    let _ = io.reset_thread_timeout()?;
    let mut timer = io.timeout_start(0)?;
    io.write32(0x70000, 1)?;
    let mut previous = NvStatus::OK;
    loop {
        if io.read32(0x70000)? & 3 == 0 {
            return Ok(NvStatus::OK);
        }
        if previous == NvStatus(0x65) {
            io.read32(0x70000)?;
            io.read32(0x70000)?;
            io.flush_timeout_diagnostic()?;
            return Ok(previous);
        }
        previous = io.timeout_check(&mut timer, 0x2a3)?;
        // _nv049819rm is empty. Completion is checked before previous timeout;
        // executed statuses other than 0x65 do not end this flush wait.
    }
}

#[cfg(test)]
#[path = "gp106_sec2_tlb_tests.rs"]
mod tests;
