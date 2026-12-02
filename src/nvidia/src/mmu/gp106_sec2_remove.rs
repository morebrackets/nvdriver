//! Fixed single-path removal selected by the GP106 Falcon space walker.
//! The root is pinned; the big-page child is absent; only VA 0x1000's small
//! table is populated. _nv046261rm prunes empty children bottom-up, and the
//! separate _nv046251rm root unpin finally removes and releases the root.
use super::gp106_sec2::Mapping;
use nv_rs_abi::NvStatus;

/// Indices are Mapping indices: instance=0, root=1, PT=5. Clearing must make
/// exactly the requested zero bytes visible before returning. Release must
/// retire the owned descriptor/backing; a provider that reports an error after
/// a partial release must retain its internal progress for the next call.
/// Root removal executes the actual selected root-change callback, including
/// any admitted channel notification. It is separate from backing release.
pub trait Tables {
    fn clear(&mut self, page: usize, offset: u32, bytes: u32) -> Result<(), NvStatus>;
    fn release(&mut self, page: usize) -> Result<(), NvStatus>;
    fn root_removed(&mut self) -> Result<(), NvStatus>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Removal {
    step: u8,
}
impl Removal {
    pub const fn new() -> Self {
        Self { step: 0 }
    }
    pub const fn unmapped(&self) -> bool {
        self.step >= 9
    }
    pub const fn unpinned(&self) -> bool {
        self.step == 11
    }
    /// Caller has confirmed HS CPU halt, holds the same operation and all
    /// remaining backing tokens, and excludes other mappings in this space.
    /// This is the walker's removal stage; outer VM range bookkeeping and
    /// flush/TLB publication remain the owning unmap service's responsibility.
    pub fn unmap<T: Tables>(&mut self, mapping: &Mapping, tables: &mut T) -> Result<(), NvStatus> {
        while self.step < 9 {
            match self.step {
                0 => tables.clear(5, 8, mapping.image_bytes().div_ceil(4096) * 8)?,
                // Dual PD0's big and small halves are cleared together.
                1 => tables.clear(4, 0, 16)?,
                2 => tables.release(5)?,
                3 => tables.clear(3, 0, 8)?,
                4 => tables.release(4)?,
                5 => tables.clear(2, 0, 8)?,
                6 => tables.release(3)?,
                7 => tables.clear(1, 0, 8)?,
                8 => tables.release(2)?,
                _ => unreachable!(),
            }
            self.step += 1;
        }
        Ok(())
    }
    pub fn unpin<T: Tables>(&mut self, tables: &mut T) -> Result<(), NvStatus> {
        if !self.unmapped() {
            return Err(NvStatus(0x40));
        }
        if self.step == 9 {
            tables.root_removed()?;
            self.step = 10;
        }
        if self.step == 10 {
            tables.release(1)?;
            self.step = 11;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "gp106_sec2_remove_tests.rs"]
mod tests;
