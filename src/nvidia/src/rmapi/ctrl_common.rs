//! Helpers shared by the REA-derived control batches.
//!
//! The original handlers clear parameter buffers with `black_box` stores so the
//! kernel module never calls `memset`/`memcpy`; keep that behavior in one place
//! instead of copying it into every batch.
use crate::rmapi::status;
use nv_rs_abi::NvStatus;

#[inline(never)]
pub(crate) fn fill_slice(buf: &mut [u8], val: u8) {
    for b in buf.iter_mut() {
        *b = core::hint::black_box(val);
    }
}

#[inline(never)]
pub(crate) fn zero_slice(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        *b = core::hint::black_box(0);
    }
}

#[inline(never)]
pub(crate) fn zero_and_return(params: &mut [u8], len: usize, ret: NvStatus) -> NvStatus {
    if params.len() < len {
        return status::INVALID_PARAM_STRUCT;
    }
    zero_slice(&mut params[..len]);
    ret
}
