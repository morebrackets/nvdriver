//! SEC2 projection of the GP106 PTOP table used by _nv027760rm/_nv040255rm.
//! Reads the native table-build register sequence, without constructing FIFO,
//! allocating channels or requiring GR objects. Only valid host SEC2 instance
//! zero records are supported; other engine records are not published here.
use super::registers::RegisterIo;
use nv_rs_abi::NvStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Register(NvStatus),
    Pbdma,
    Format,
    Absent,
    Changed,
}
impl From<NvStatus> for Error {
    fn from(value: NvStatus) -> Self {
        Self::Register(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sec2 {
    pub enable_mask: u32,
    pub mc_engine: u32,
    pub runlist: u8,
    pub reset_bit: u8,
    pub interrupt_bit: u8,
    pub fifo_tag: u8,
}

/// Read the configured physical PF's PTOP/FIFO inputs under its register lease.
/// MC index 0x2f comes from the GP106 metadata selected for device type 13;
/// its PMC enable bit comes from ENUM, never from a chip-independent constant.
pub fn read<R: RegisterIo>(io: &mut R) -> Result<Sec2, Error> {
    let count = io.read32(0x2004)? & 255;
    if count > 16 {
        return Err(Error::Pbdma);
    }
    let mut masks = [0; 16];
    for i in 0..count {
        masks[i as usize] = io.read32(0x2390 + i * 4)?;
    }
    let (mut data, mut device, mut enumeration) = (None, None, None);
    let mut selected = None;
    let mut malformed = false;
    for index in 0..64 {
        let word = io.read32(0x22700 + index * 4)?;
        match word & 3 {
            0 => continue,
            1 => data = Some(word),
            2 => enumeration = Some(word),
            3 => device = Some(word >> 2 & 0x1fff_ffff),
            _ => unreachable!(),
        }
        if word & 0x8000_0000 != 0 {
            continue;
        }
        if selected.is_none() && device == Some(13) {
            if let (Some(raw), Some(header)) = (data, enumeration) {
                if raw >> 26 & 15 == 0 {
                    let bit = (header >> 9 & 31) as u8;
                    let runlist = (header >> 21 & 15) as u8;
                    let lanes = masks[..count as usize]
                        .iter()
                        .filter(|&&mask| mask & (1 << runlist) != 0)
                        .count();
                    malformed |= header & 0x38 != 0x38
                        || (header & 4 == 0 && bit != 0)
                        || raw & 0x4000_0000 != 0
                        || raw & 4 == 0
                        || lanes == 0
                        || lanes > 2;
                    selected = Some(Sec2 {
                        enable_mask: 1 << bit,
                        mc_engine: 0x2f,
                        runlist,
                        reset_bit: bit,
                        interrupt_bit: (header >> 15 & 31) as u8,
                        fifo_tag: (header >> 26 & 15) as u8,
                    });
                }
            } else {
                malformed = true;
            }
        }
        (data, device, enumeration) = (None, None, None);
    }
    // The original builder's final SOFTWARE row reads CFG again. Keep the
    // observable order, and refuse a changed topology before publishing input.
    if io.read32(0x2004)? & 255 != count {
        return Err(Error::Changed);
    }
    if malformed || device == Some(13) {
        return Err(Error::Format);
    }
    selected.ok_or(Error::Absent)
}

#[cfg(test)]
#[path = "gp106_sec2_inputs_tests.rs"]
mod tests;
