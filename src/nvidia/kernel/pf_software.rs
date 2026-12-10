//! CPU-owned canonical PF GPU base object. This owner is embedded in KernelGpu
//! and intentionally holds no GpuLease back to it. Engine children and physical
//! initialization are later stages; no constructor result establishes ready.
use core::{ffi::c_void, num::NonZeroU64, ptr::NonNull};
#[path = "gpu_arch.rs"]
mod architecture;
#[path = "register_aperture.rs"]
mod register_aperture;
pub use architecture::{ArchitectureRegistry, GpuArchOwner};
use nv_rs_abi::NvStatus;
use nv_rs_core::gpu::pf_construct::{self, Constructed, Identity, Io, Outcome, Profile};
unsafe extern "C" {
    fn nv_rs_clock_store_process_context() -> bool;
    fn nv_rs_clock_store_alloc(bytes: usize) -> *mut c_void;
    fn nv_rs_clock_store_free(pointer: *mut c_void) -> i32;
}
struct Buffer {
    pointer: Option<NonNull<u8>>,
    bytes: usize,
    logical: NonZeroU64,
}
pub struct PfSoftware {
    buffers: [Buffer; 3],
    constructed: Option<Constructed>,
    closed: bool,
    diagnostic: Option<ConstructorDiagnostic>,
    architecture: Option<GpuArchOwner>,
    primary_mapping: bool,
    register_aperture: Option<register_aperture::RegisterAperture>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstructorDiagnostic {
    pub message_id: u32,
    pub site: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeoutFields {
    pub defaults: nv_rs_core::gpu::timeout::config::Defaults,
    pub gpu_link: u64,
    pub instance: u32,
    pub policy: nv_rs_core::gpu::timeout::config::LinuxPolicy,
    pub force_os_timer: bool,
    pub override_internal_ms: u32,
}
struct Backend<'a>(&'a mut PfSoftware);
pub struct CreationFailure {
    pub error: i32,
    pub status: Option<NvStatus>,
    pub owner: PfSoftware,
}
impl PfSoftware {
    /// Construct only a proven selected profile. Logical base is scoped to this
    /// canonical CPU owner, not a host/native pointer or a physical aperture.
    /// Actual parent GPU graph selects runtime/identity before this call.
    #[allow(clippy::result_large_err)] // return actual owned cleanup without another allocation
    fn construct_base(
        profile: Profile,
        identity: &Identity,
        base: NonZeroU64,
    ) -> Result<Self, CreationFailure> {
        let logical = base
            .get()
            .checked_add(0x10000)
            .and_then(|v| v.checked_add(0xa0));
        let mut owner = Self {
            buffers: [
                Buffer {
                    pointer: None,
                    bytes: pf_construct::GPU_BYTES,
                    logical: base,
                },
                Buffer {
                    pointer: None,
                    bytes: 0xa0,
                    logical: NonZeroU64::new(base.get().saturating_add(0x10000)).unwrap_or(base),
                },
                Buffer {
                    pointer: None,
                    bytes: 0x2c,
                    logical: NonZeroU64::new(logical.unwrap_or(base.get())).unwrap_or(base),
                },
            ],
            constructed: None,
            closed: false,
            diagnostic: None,
            architecture: None,
            primary_mapping: false,
            register_aperture: None,
        };
        let result = owner.populate_base(profile, identity, base);
        match result {
            Ok(()) => Ok(owner),
            Err((error, status)) => Err(CreationFailure {
                error,
                status,
                owner,
            }),
        }
    }
    fn populate_base(
        &mut self,
        profile: Profile,
        identity: &Identity,
        base: NonZeroU64,
    ) -> Result<(), (i32, Option<NvStatus>)> {
        let logical = base
            .get()
            .checked_add(0x10000)
            .and_then(|v| v.checked_add(0xa0));
        if logical.is_none()
            || base
                .get()
                .checked_add(pf_construct::GPU_BYTES as u64)
                .is_none()
        {
            return Err((-75, None));
        }
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err((-11, None));
        }
        self.buffers[0].pointer =
            NonNull::new(unsafe { nv_rs_clock_store_alloc(pf_construct::GPU_BYTES) }.cast());
        if self.buffers[0].pointer.is_none() {
            return Err((-12, None));
        }
        match pf_construct::construct(&mut Backend(self), base, profile, identity) {
            Ok(Outcome::Constructed(proof)) => {
                self.constructed = Some(proof);
                Ok(())
            }
            Ok(Outcome::AllocationFailure) => Err((-12, Some(NvStatus(0x51)))),
            Err(status) => Err((
                if status == NvStatus::NOT_SUPPORTED {
                    -95
                } else {
                    -22
                },
                Some(status),
            )),
        }
    }
    /// Initialize final owner storage, returning only a small error receipt.
    /// Even Err leaves a valid owner whose actual partial allocations must close.
    /// # Safety
    /// out is aligned, exclusive uninitialized PfSoftware storage. Every field
    /// is initialized before any fallible operation; caller retains it on Err.
    pub(crate) unsafe fn construct_in_place(
        out: *mut Self,
        profile: Profile,
        identity: &Identity,
        base: NonZeroU64,
        architecture: GpuArchOwner,
    ) -> Result<(), (i32, Option<NvStatus>)> {
        unsafe {
            let matches = architecture
                .logical_base()
                .is_ok_and(|v| v.get() == identity.owner_9d0)
                && architecture.key().is_ok_and(|key| {
                    key.architecture == profile.architecture
                        && key.implementation == profile.implementation
                        && key.hidrev == profile.hidrev
                        && key.tegra_type == profile.tegra_type
                });
            let logical = base
                .get()
                .checked_add(0x10000)
                .and_then(|v| v.checked_add(0xa0));
            let buffers = core::ptr::addr_of_mut!((*out).buffers).cast::<Buffer>();
            buffers.write(Buffer {
                pointer: None,
                bytes: pf_construct::GPU_BYTES,
                logical: base,
            });
            buffers.add(1).write(Buffer {
                pointer: None,
                bytes: 0xa0,
                logical: NonZeroU64::new(base.get().saturating_add(0x10000)).unwrap_or(base),
            });
            buffers.add(2).write(Buffer {
                pointer: None,
                bytes: 0x2c,
                logical: NonZeroU64::new(logical.unwrap_or(base.get())).unwrap_or(base),
            });
            core::ptr::addr_of_mut!((*out).constructed).write(None);
            core::ptr::addr_of_mut!((*out).closed).write(false);
            core::ptr::addr_of_mut!((*out).diagnostic).write(None);
            core::ptr::addr_of_mut!((*out).architecture).write(Some(architecture));
            core::ptr::addr_of_mut!((*out).primary_mapping).write(false);
            core::ptr::addr_of_mut!((*out).register_aperture).write(None);
            (&mut *out).populate_base(profile, identity, base)?;
            if !matches {
                (*out).constructed = None;
                return Err((-22, Some(NvStatus(0x40))));
            }
            Ok(())
        }
    }
    /// Production path: retain an actual immutable Rust architecture owner and
    /// verify the constructor's9d0 identity and all four cached HAL factors.
    #[allow(clippy::result_large_err)] // retain actual CPU owner cleanup on every failure
    pub fn construct_with_architecture(
        profile: Profile,
        identity: &Identity,
        base: NonZeroU64,
        architecture: GpuArchOwner,
    ) -> Result<Self, CreationFailure> {
        let matches = architecture
            .logical_base()
            .is_ok_and(|v| v.get() == identity.owner_9d0)
            && architecture.key().is_ok_and(|key| {
                key.architecture == profile.architecture
                    && key.implementation == profile.implementation
                    && key.hidrev == profile.hidrev
                    && key.tegra_type == profile.tegra_type
            });
        let mut result = Self::construct_base(profile, identity, base);
        match &mut result {
            Ok(owner) => owner.architecture = Some(architecture),
            Err(failure) => failure.owner.architecture = Some(architecture),
        }
        if !matches {
            match result {
                Ok(mut owner) => {
                    owner.constructed = None;
                    Err(CreationFailure {
                        error: -22,
                        status: Some(NvStatus(0x40)),
                        owner,
                    })
                }
                Err(failure) => Err(failure),
            }
        } else {
            result
        }
    }
    /// Bind actual BOOT register snapshots to the retained selected OBJHAL.
    /// A successful result establishes only original030179 software binding.
    pub fn bind_legacy_boot(
        &mut self,
        boot0: u32,
        boot42: u32,
        soc_chip_id: u32,
    ) -> Result<NvStatus, i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err(-11);
        }
        let mut architecture = self.architecture.as_ref().ok_or(-19)?.try_clone()?;
        let result = architecture
            .with_legacy_hal(|hal| hal.bind_boot(&mut Backend(self), boot0, boot42, soc_chip_id))?;
        architecture.close()?;
        result.map_err(|_| -22)
    }
    /// Install this driver's actual retained primary BAR0 mapping metadata.
    /// Internal kernel_base is never a UAPI value. No register is read/written.
    ///
    /// # Safety
    /// The same owning PCI lease/operation guard supplied these actual mapping
    /// facts and retains the mapping until this software GPU is quiesced/closed.
    /// Normal PCI attachment is selected; SOC/intercepted maps need their route.
    pub unsafe fn attach_primary_mapping(
        &mut self,
        kernel_base: NonZeroU64,
        physical: u64,
        bytes: u64,
    ) -> Result<(), i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        if self.primary_mapping {
            return Err(-114);
        }
        let length = u32::try_from(bytes).ok().filter(|v| *v != 0).ok_or(-95)?;
        for (offset, width, value) in [
            (0xe30, 64, kernel_base.get()),
            (0xd40, 64, physical),
            (0xe40, 32, u64::from(length)),
            (0xe2c, 32, 1),
            (0xc98, 8, 0),
        ] {
            Backend(self)
                .store_gpu(offset, width, value)
                .map_err(|_| -22)?;
        }
        self.primary_mapping = true;
        Ok(())
    }
    /// Exact initial053897->030477->006535 normal-PCI CPU aperture path.
    /// Readiness here means only software ownership; checked RegisterIo and
    /// full engine/hardware prerequisites remain mandatory for physical access.
    pub fn construct_primary_register_access(&mut self) -> Result<NvStatus, i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        if !self.primary_mapping {
            return Err(-95);
        }
        if self.register_aperture.is_some() {
            return Err(-114);
        }
        let gpu = self.logical_base()?;
        Backend(self)
            .store_gpu(0x4120, 64, gpu.get())
            .map_err(|_| -22)?;
        let (skip, soc, cached, length) = self.with_image(|image| {
            (
                image[0x921] != 0,
                image[0xc98] != 0,
                u64::from_le_bytes(image[0x1d98..0x1da0].try_into().unwrap()),
                u32::from_le_bytes(image[0xe40..0xe44].try_into().unwrap()),
            )
        })?;
        if skip {
            return Ok(NvStatus::OK);
        }
        if soc {
            return Err(-95);
        }
        let mapping = NonZeroU64::new(gpu.get().checked_add(0xe30).ok_or(-75)?).ok_or(-75)?;
        if cached != 0 && cached != mapping.get() {
            return Err(-95);
        }
        if cached == 0 {
            Backend(self)
                .store_gpu(0x1d98, 64, mapping.get())
                .map_err(|_| -22)?;
        }
        let length = core::num::NonZeroU32::new(length).ok_or(-22)?;
        let logical = NonZeroU64::new(gpu.get().checked_add(0x20000).ok_or(-75)?).ok_or(-75)?;
        let aperture =
            match register_aperture::RegisterAperture::primary(logical, gpu, mapping, length) {
                Ok(aperture) => aperture,
                Err(register_aperture::CreateError::Executed(status)) => return Ok(status),
                Err(register_aperture::CreateError::Backend(error)) => return Err(error),
            };
        let address = aperture.logical_base();
        self.register_aperture = Some(aperture);
        Backend(self)
            .store_gpu(0x1d30, 64, address.get())
            .map_err(|_| -22)?;
        Ok(NvStatus::OK)
    }
    /// Scoped immutable actual constructed bytes; no image-only ready token.
    pub fn with_image<R>(&self, read: impl FnOnce(&[u8]) -> R) -> Result<R, i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        if self.buffers[0].bytes < pf_construct::REQUIRED_IMAGE_BYTES {
            return Err(-19);
        }
        let pointer = self.buffers[0].pointer.ok_or(-19)?;
        Ok(read(unsafe {
            core::slice::from_raw_parts(pointer.as_ptr(), self.buffers[0].bytes)
        }))
    }
    pub fn profile(&self) -> Result<Profile, i32> {
        self.constructed
            .as_ref()
            .map(Constructed::profile)
            .ok_or(-19)
    }
    pub fn logical_base(&self) -> Result<NonZeroU64, i32> {
        self.constructed.as_ref().map(Constructed::base).ok_or(-19)
    }
    /// Actual canonical software fields consumed by selected timeout policy.
    /// This immutable snapshot grants neither hardware readiness nor ownership
    /// of a timeout GPU identity. The enclosing GPU serializes live updates.
    pub fn timeout_fields(&self) -> Result<TimeoutFields, i32> {
        self.with_image(|image| {
            let word = |offset| u32::from_le_bytes(image[offset..offset + 4].try_into().unwrap());
            let link = u64::from_le_bytes(image[0x1e20..0x1e28].try_into().unwrap());
            TimeoutFields {
                defaults: nv_rs_core::gpu::timeout::config::Defaults {
                    overridden: image[0x1e08] != 0,
                    scaled: image[0x1e09] != 0,
                    default_us: word(0x1e0c),
                    reset_us: word(0x1e10),
                    flags: word(0x1e14),
                    scale: word(0x1e18),
                    // NativeData+18 is an actual object pointer. Only the
                    // owning identity map may resolve it into core GpuId.
                    gpu: None,
                },
                gpu_link: link,
                instance: word(0xc9c),
                policy: nv_rs_core::gpu::timeout::config::LinuxPolicy {
                    compute_refs: word(0x1e30) as i32,
                    gsp_client: image[0xe01] != 0,
                    extended_gsp_init_timeout: image[0x975] != 0,
                    gsp_initialized: image[0xcd9] != 0,
                    emulation: image[0x90e] != 0,
                    simulation: image[0x4de2] != 0,
                },
                force_os_timer: image[0xe00] != 0 || image[0xe01] != 0 || image[0x921] != 0,
                override_internal_ms: word(0x1e28),
            }
        })
    }
    /// Live canonical reset/connection fields for the same owning timeout key.
    /// A nonzero timer link is only a software link; actual timer reads still
    /// require that child owner's retained typed service and runtime admission.
    pub fn timeout_gpu_state(&self) -> Result<nv_rs_core::gpu::timeout::GpuState, i32> {
        self.with_image(|image| nv_rs_core::gpu::timeout::GpuState {
            attached_915: image[0x915] != 0,
            reset_917: image[0x917] != 0,
            reset_918: u16::from_le_bytes(image[0x918..0x91a].try_into().unwrap()),
            reset_926: image[0x926] != 0,
            emulation_90e: image[0x90e] != 0,
            timer_present: u64::from_le_bytes(image[0x1f60..0x1f68].try_into().unwrap()) != 0,
        })
    }
    /// Publish only selected TIMEOUT_DATA fields, retaining exact partial state.
    /// # Safety
    /// The actual same-GPU operation/configuration serialization is held. Any
    /// Defaults.gpu resolves through a retained owner map to this object's
    /// logical identity; no caller-generated or PCI-derived ID is permitted.
    pub unsafe fn commit_timeout_defaults(
        &mut self,
        defaults: &nv_rs_core::gpu::timeout::config::Defaults,
    ) -> Result<(), i32> {
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err(-11);
        }
        let logical = self.logical_base()?.get();
        for (offset, width, value) in [
            (0x1e08, 8, u64::from(defaults.overridden)),
            (0x1e09, 8, u64::from(defaults.scaled)),
            (0x1e0c, 32, u64::from(defaults.default_us)),
            (0x1e10, 32, u64::from(defaults.reset_us)),
            (0x1e14, 32, u64::from(defaults.flags)),
            (0x1e18, 32, u64::from(defaults.scale)),
            (0x1e20, 64, if defaults.gpu.is_some() { logical } else { 0 }),
        ] {
            Backend(self)
                .store_gpu(offset, width, value)
                .map_err(|_| -22)?;
        }
        Ok(())
    }
    /// # Safety
    /// Same owning GPU/configuration serialization as commit_timeout_defaults;
    /// value is the executed original registry policy's1e28 result.
    pub unsafe fn commit_timeout_override_internal(&mut self, value: u32) -> Result<(), i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err(-11);
        }
        Backend(self)
            .store_gpu(0x1e28, 32, u64::from(value))
            .map_err(|_| -22)
    }
    /// Apply only the selected MMU policy field; no general mutable image view.
    ///
    /// # Safety
    /// The same owning KernelGpu operation guard is held. The selected value
    /// comes from this exact graph's completed MMU policy with actual retained
    /// registry/platform/FB children, not another GPU or a caller default.
    pub unsafe fn commit_mmu_92c(&mut self, value: bool) -> Result<(), i32> {
        if self.closed || self.constructed.is_none() {
            return Err(-19);
        }
        Backend(self)
            .store_gpu(0x92c, 8, u64::from(value))
            .map_err(|_| -22)
    }
    /// Bind the actual independently owned SYS200/OBJOS child selected by the
    /// parent dispatcher. The matching typed reference must outlive this link.
    ///
    /// # Safety
    /// Same GPU operation/parent ownership is held; logical identifies the real
    /// retained SystemOs owner, and the caller retains its typed OsReference.
    pub unsafe fn attach_system_os(&mut self, logical: NonZeroU64) -> Result<(), i32> {
        unsafe {
            if self.closed || self.constructed.is_none() {
                return Err(-19);
            }
            let pointer = self.buffers[0].pointer.ok_or(-19)?;
            let bytes = core::slice::from_raw_parts(pointer.as_ptr().add(0x1e60), 8);
            let old = u64::from_le_bytes(bytes.try_into().map_err(|_| -22)?);
            if old != 0 && old != logical.get() {
                return Err(-16);
            }
            Backend(self)
                .store_gpu(0x1e60, 64, logical.get())
                .map_err(|_| -22)
        }
    }
    /// Link this exact GPU's retained, typed Linux device context. This is
    /// GPU9d8, not the separate global OBJOS child at1e60.
    /// # Safety
    /// The actual same-GPU operation guard is held. The private per-device
    /// owner retains the corresponding DeviceContext through all users/close.
    pub(crate) unsafe fn attach_device_context(&mut self, logical: NonZeroU64) -> Result<(), i32> {
        let old =
            self.with_image(|image| u64::from_le_bytes(image[0x9d8..0x9e0].try_into().unwrap()))?;
        if old != 0 && old != logical.get() {
            return Err(-16);
        }
        Backend(self)
            .store_gpu(0x9d8, 64, logical.get())
            .map_err(|_| -22)
    }
    pub fn diagnostic(&self) -> Option<ConstructorDiagnostic> {
        self.diagnostic
    }
    /// Called after all borrowing engine users are quiescent and before closing
    /// DMA/module lifetime. Partial failures retain every remaining allocation.
    pub fn close(&mut self) -> Result<(), i32> {
        if self.closed {
            return Ok(());
        }
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err(-11);
        }
        if let Some(aperture) = &mut self.register_aperture {
            aperture.close()?;
        }
        self.register_aperture = None;
        for buffer in self.buffers.iter_mut().rev() {
            if let Some(pointer) = buffer.pointer {
                let error = unsafe { nv_rs_clock_store_free(pointer.as_ptr().cast()) };
                if error != 0 {
                    return Err(error);
                }
                buffer.pointer = None;
            }
        }
        if let Some(architecture) = &mut self.architecture {
            architecture.close()?;
        }
        self.architecture = None;
        self.constructed = None;
        self.closed = true;
        Ok(())
    }
}
impl Io for Backend<'_> {
    fn zero_gpu(&mut self) -> Result<(), NvStatus> {
        let buffer = &self.0.buffers[0];
        let pointer = buffer.pointer.ok_or(NvStatus(0x40))?;
        for index in 0..buffer.bytes {
            unsafe { pointer.as_ptr().add(index).write(core::hint::black_box(0)) };
        }
        Ok(())
    }
    fn store_gpu(&mut self, offset: u16, width: u8, value: u64) -> Result<(), NvStatus> {
        if !matches!(width, 8 | 16 | 32 | 64) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let buffer = &self.0.buffers[0];
        let pointer = buffer.pointer.ok_or(NvStatus(0x40))?;
        let start = usize::from(offset);
        let bytes = usize::from(width / 8);
        if start
            .checked_add(bytes)
            .filter(|end| *end <= buffer.bytes)
            .is_none()
        {
            return Err(NvStatus(0x40));
        }
        for i in 0..bytes {
            unsafe {
                pointer
                    .as_ptr()
                    .add(start + i)
                    .write((value >> (8 * i)) as u8)
            };
        }
        Ok(())
    }
    fn allocate(&mut self, bytes: u32) -> Result<Option<NonZeroU64>, NvStatus> {
        if !unsafe { nv_rs_clock_store_process_context() } {
            return Err(NvStatus(0x40));
        }
        let buffer = self
            .0
            .buffers
            .iter_mut()
            .skip(1)
            .find(|b| b.bytes == bytes as usize && b.pointer.is_none())
            .ok_or(NvStatus(0x40))?;
        buffer.pointer = NonNull::new(unsafe { nv_rs_clock_store_alloc(buffer.bytes) }.cast());
        Ok(buffer.pointer.map(|_| buffer.logical))
    }
    fn zero_allocation(&mut self, address: NonZeroU64, bytes: u32) -> Result<(), NvStatus> {
        let buffer = self
            .0
            .buffers
            .iter_mut()
            .skip(1)
            .find(|b| b.logical == address && b.bytes == bytes as usize)
            .ok_or(NvStatus(0x40))?;
        let pointer = buffer.pointer.ok_or(NvStatus(0x40))?;
        unsafe { core::ptr::write_bytes(pointer.as_ptr(), 0, buffer.bytes) };
        Ok(())
    }
    fn scratch_failure_diagnostic(&mut self) -> Result<(), NvStatus> {
        self.0.diagnostic = Some(ConstructorDiagnostic {
            message_id: 0xe813abb,
            site: 999,
        });
        Ok(())
    }
}
impl Drop for PfSoftware {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl nv_rs_core::gpu::legacy_hal::Io for Backend<'_> {
    fn store_gpu(&mut self, offset: u16, width: u8, value: u64) -> Result<(), NvStatus> {
        Io::store_gpu(self, offset, width, value)
    }
}
