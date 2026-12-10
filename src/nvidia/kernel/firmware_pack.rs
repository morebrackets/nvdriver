//! Owner of the packed firmware container loaded through the Linux firmware
//! loader. The container replaces the read-only data the original driver
//! carries: tools/extract_gv100_firmware.py copies the stored descriptor bytes
//! out of the user's own 580.178.04 driver. Loading proves only that the file
//! is present and well formed; the payloads remain packed and untrusted.
use core::{ffi::c_void, ptr::NonNull};
use nv_rs_core::gpu::firmware_pack::{self, Pack};

/// Path below the firmware search directories, NUL terminated.
const GV100: &[u8] = b"nvidia-rs/580.178.04/gv100.fw\0";
const GM20X: &[u8] = b"nvidia-rs/580.178.04/gm20x.fw\0";
const GP100: &[u8] = b"nvidia-rs/580.178.04/gp100.fw\0";
const GP10X: &[u8] = b"nvidia-rs/580.178.04/gp10x.fw\0";

unsafe extern "C" {
    fn nv_rs_firmware_request(
        pci: *mut c_void,
        name: *const u8,
        data: *mut *const u8,
        size: *mut usize,
        handle: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_firmware_release(handle: *mut c_void);
}

/// A file held by the Linux firmware loader until `nv_rs_firmware_release(handle)`.
pub(crate) struct Requested {
    pub handle: NonNull<c_void>,
    pub data: NonNull<u8>,
    pub size: usize,
}

/// A failed request holds nothing; any returned handle was released.
pub(crate) use nv_rs_core::gpu::gsp_image::FirmwareRequestError as RequestError;

/// `nv_rs_firmware_request` for the NUL-terminated `name`.
/// # Safety
/// `pci` is the live adapter token of the calling owner, `name` points to a NUL-terminated
/// string, and the caller is in sleepable process context without spinlocks held.
#[inline(never)]
pub(crate) unsafe fn request_cstr(
    pci: *mut c_void,
    name: *const u8,
) -> Result<Requested, RequestError> {
    let mut data = core::ptr::null();
    let mut size = 0usize;
    let mut handle = core::ptr::null_mut();
    let error = unsafe { nv_rs_firmware_request(pci, name, &mut data, &mut size, &mut handle) };
    if let (0, Some(handle), Some(data)) =
        (error, NonNull::new(handle), NonNull::new(data.cast_mut()))
    {
        return Ok(Requested { handle, data, size });
    }
    // Whatever the loader handed back on a failure is released, also with an
    // errno (the C loader sets no handle then; the GA10x path always did this).
    if !handle.is_null() {
        unsafe { nv_rs_firmware_release(handle) };
    }
    Err(if error != 0 {
        RequestError::Loader(error)
    } else {
        RequestError::NoData
    })
}

/// [`request_cstr`] for a path given without its NUL (a driver profile's firmware name):
/// empty or 96 bytes and longer is `Loader(-EINVAL)`. The path is terminated in a stack buffer with
/// volatile stores, which keep the copy from becoming a `memcpy` call.
/// # Safety
/// Same requirements as [`request_cstr`].
#[inline(never)]
pub(crate) unsafe fn request_bytes(
    pci: *mut c_void,
    raw: &[u8],
) -> Result<Requested, RequestError> {
    if raw.is_empty() || raw.len() >= 96 {
        return Err(RequestError::Loader(-22));
    }
    let mut buf = core::mem::MaybeUninit::<[u8; 96]>::uninit();
    let dst = buf.as_mut_ptr().cast::<u8>();
    for (i, &b) in raw.iter().enumerate() {
        unsafe { core::ptr::write_volatile(dst.add(i), b) };
    }
    unsafe { core::ptr::write_volatile(dst.add(raw.len()), 0) };
    unsafe { request_cstr(pci, dst.cast_const()) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The Linux firmware loader's errno; -2 when the file is not installed.
    Request(i32),
    Format(firmware_pack::Error),
}

pub struct LoadedPack {
    handle: NonNull<c_void>,
    data: NonNull<u8>,
    size: usize,
}

impl LoadedPack {
    /// Load and validate a named packed firmware container for this PCI function.
    /// # Safety
    /// `pci` is the live adapter token of the calling owner, `path_cstr` is NUL-terminated,
    /// and the caller is in sleepable process context without spinlocks held.
    pub unsafe fn request_named(pci: *mut c_void, path_cstr: &[u8]) -> Result<Self, Error> {
        let Requested { handle, data, size } =
            unsafe { request_cstr(pci, path_cstr.as_ptr()) }.map_err(|e| Error::Request(e.errno()))?;
        let loaded = Self { handle, data, size };
        // Validate once here; `pack` relies on it.
        Pack::parse(loaded.bytes()).map_err(Error::Format)?;
        Ok(loaded)
    }

    /// Load and validate the GV100 container for this PCI function.
    /// # Safety
    /// `pci` is the live adapter token of the calling owner and the caller is
    /// in sleepable process context without spinlocks held.
    pub unsafe fn request_gv100(pci: *mut c_void) -> Result<Self, Error> {
        unsafe { Self::request_named(pci, GV100) }
    }

    /// Load and validate the Maxwell/Pascal pre-GSP container for `chip_id`.
    /// # Safety
    /// Same requirements as [`Self::request_gv100`].
    pub unsafe fn request_legacy(
        pci: *mut c_void,
        chip_id: nv_rs_core::gpu::legacy_hal::chip::ChipId,
    ) -> Result<Self, Error> {
        use nv_rs_core::gpu::legacy_hal::chip::ChipId;
        let path = match chip_id {
            ChipId::Gm107 | ChipId::Gm108 | ChipId::Gm200 | ChipId::Gm204 | ChipId::Gm206 => GM20X,
            ChipId::Gp100 => GP100,
            ChipId::Gp102 | ChipId::Gp104 | ChipId::Gp106 | ChipId::Gp107 | ChipId::Gp108 => GP10X,
        };
        unsafe { Self::request_named(pci, path) }
    }

    fn bytes(&self) -> &[u8] {
        // The loader keeps the buffer alive and unchanged until release.
        unsafe { core::slice::from_raw_parts(self.data.as_ptr(), self.size) }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn pack(&self) -> Result<Pack<'_>, Error> {
        Pack::parse(self.bytes()).map_err(Error::Format)
    }
}

impl Drop for LoadedPack {
    fn drop(&mut self) {
        unsafe { nv_rs_firmware_release(self.handle.as_ptr()) };
    }
}
