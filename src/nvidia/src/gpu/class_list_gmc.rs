//! `NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2` as the 615.71.09 CPU-RM answers it on an AD10x GPU run by GSP-RM
//! (`deviceCtrlCmdGpuGetClasslistV2_IMPL` -> `gpuGetClassList(pGpu, .., ENG_INVALID)`, device_ctrl.c,
//! gpu_resource_desc.c), from the chip's class database ([`super::class_db_615`]).
//!
//! What the RM removes from the database before anyone asks, for a GSP client (`IS_FW_CLIENT`):
//! * an engine with no engine state in CPU-RM keeps its classes only when `gpuCheckEngineWithOrderList_KERNEL`
//!   (gpu.c) says GSP-RM has it: GR0 always, other GR and CE instances when FIFO knows them (`kfifoCheckEngine`,
//!   the device info table), NVDEC / NVENC / NVJPEG / OFA when their bit is set in the static info's engine caps,
//!   KERNEL_DISPLAY always on a GSP client; an engine of the default branch (HDACODEC) is not supported. The
//!   removal is per engine instance (`gpuDeleteClassFromClassDBByEngTag`), so a class stays while one of its
//!   instances does;
//! * `NVA083_GRID_DISPLAYLESS` unless `gpuIsGridDisplaylessClassSupported` (GRID boards without display: never on
//!   the GeForce boards this path serves);
//! * `RM_USER_SHARED_DATA` only under vGPU (not here).
//!
//! The list then skips consecutive duplicates of a class id (the database keeps the instances of one class
//! together) and fails with INVALID_PARAM_STRUCT when it does not fit, the count still reported.

/// The engine descriptor of a class database entry; indexed engines carry their NV2080 engine type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eng {
    Gpu,
    KernelFifo,
    Dma,
    Bus,
    Sw,
    HdaCodec,
    KernelMemorySystem,
    KernelDisplay,
    ConfCompute,
    Gr(u32),
    Ce(u32),
    Nvdec(u32),
    Nvenc(u32),
    Nvjpeg(u32),
    Ofa(u32),
    /// Explicitly classified future firmware-owned engine instance. An extractor
    /// must establish the report source before emitting this descriptor.
    Reported(ReportedEngine),
}

/// Known GSP report sources for class-list filtering, not activation evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportedEngine {
    Fifo(u32),
    Caps(u32),
}

impl ReportedEngine {
    fn present(self, engines: &impl Engines) -> bool {
        match self {
            Self::Fifo(t) => engines.in_fifo(t),
            Self::Caps(t) => engines.in_caps(t),
        }
    }
}

/// `NVA083_GRID_DISPLAYLESS`.
pub const GRID_DISPLAYLESS: u32 = 0xa083;
/// `NV2080_ENGINE_TYPE_GR0`.
const GR0: u32 = 1;
/// `NV0080_CTRL_GPU_CLASSLIST_MAX_SIZE`.
pub const CLASSLIST_MAX: usize = 200;

/// What GSP-RM reported about the GPU's engines.
pub trait Engines {
    /// The engine of this NV2080 type is in FIFO's device info table (`kfifoCheckEngine`).
    fn in_fifo(&self, engine_type: u32) -> bool;
    /// The engine caps of the static info have the bit of this NV2080 engine type. The reference converts the
    /// caps to an RM-engine-type mask (`gpuGetRmEngineTypeCapMask`) and tests `RM_ENGINE_TYPE_NVDEC(i)` etc.;
    /// that conversion maps each NV2080 instance to its RM instance one to one, so testing the NV2080 bit of
    /// `NV2080_ENGINE_TYPE_NVDEC(i)` (the database's engine type) is the same test.
    fn in_caps(&self, engine_type: u32) -> bool;
}

/// Whether the RM keeps a database entry of `eng`.
pub fn kept(eng: Eng, engines: &impl Engines) -> bool {
    match eng {
        Eng::Gpu
        | Eng::KernelFifo
        | Eng::Dma
        | Eng::Bus
        | Eng::Sw
        | Eng::KernelMemorySystem
        | Eng::ConfCompute
        | Eng::KernelDisplay => true,
        Eng::HdaCodec => false,
        Eng::Gr(t) => t == GR0 || ReportedEngine::Fifo(t).present(engines),
        Eng::Ce(t) => ReportedEngine::Fifo(t).present(engines),
        Eng::Nvdec(t) | Eng::Nvenc(t) | Eng::Nvjpeg(t) | Eng::Ofa(t) => {
            ReportedEngine::Caps(t).present(engines)
        }
        Eng::Reported(report) => report.present(engines),
    }
}

/// `gpuGetClassList(.., ENG_INVALID)` over `db` with the removals above, into `out`. Returns the number of
/// classes; `Err(count)` when they do not fit (INVALID_PARAM_STRUCT, `out` filled as far as it goes).
pub fn class_list(
    db: &[(u32, Eng)],
    engines: &impl Engines,
    out: &mut [u32],
) -> Result<usize, usize> {
    let max = out.len();
    class_list_into(db, engines, max, |i, class| out[i] = class)
}

/// [`class_list`] handing each class to `put(index, class)` (indices below `max`), for a caller that writes the
/// list straight into a parameter block.
pub fn class_list_into(
    db: &[(u32, Eng)],
    engines: &impl Engines,
    max: usize,
    mut put: impl FnMut(usize, u32),
) -> Result<usize, usize> {
    let mut count = 0usize;
    let mut last = 0u32;
    for &(class, eng) in db {
        // A previously emitted class is already represented, regardless of
        // the current instance's presence. If earlier instances were absent,
        // last is unchanged and this instance still gets its presence check.
        if class == GRID_DISPLAYLESS || class == last || !kept(eng, engines) {
            continue;
        }
        if count < max {
            put(count, class);
        }
        count += 1;
        last = class;
    }
    if count > max {
        Err(count)
    } else {
        Ok(count)
    }
}

/// Look up an exact chip ID in one explicit profile's class database.
/// Refuse malformed/ambiguous identities; never infer support from a family.
pub fn chip_db(
    databases: &[crate::profile::ChipClasses],
    architecture: u32,
    implementation: u32,
) -> Option<&'static [(u32, Eng)]> {
    if architecture == 0 || architecture & !0x3f0 != 0 || implementation > 0xf {
        return None;
    }
    let chip = architecture | implementation;
    let mut matches = databases.iter().filter(|row| row.chip_id == chip);
    let row = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(row.classes)
}

/// Exact chips whose existing local class-list route is retained. This
/// records dispatch policy, not a physical qualification certificate. New
/// entries require review of class/report semantics and normal validation.
pub const LOCAL_CLASS_CHIPS: &[u32] = &[0x192, 0x193, 0x194, 0x196, 0x197];

/// Metadata and dispatch permission are intentionally separate. The caller
/// supplies the reviewed allowlist; no chip is admitted by metadata alone.
pub fn admitted_class_db(
    databases: &[crate::profile::ChipClasses],
    admitted: &[u32],
    architecture: u32,
    implementation: u32,
) -> Option<&'static [(u32, Eng)]> {
    if architecture == 0 || architecture & !0x3f0 != 0 || implementation > 0xf {
        return None;
    }
    let chip = architecture | implementation;
    if !admitted.contains(&chip) {
        return None;
    }
    chip_db(databases, architecture, implementation)
}

/// Select the reviewed local route for the exact active profile and chip.
/// Unknown chips continue to use the kernel caller's existing fallback.
pub fn local_class_db(
    profile: &crate::profile::DriverProfile,
    architecture: u32,
    implementation: u32,
) -> Option<&'static [(u32, Eng)]> {
    admitted_class_db(
        profile.class_db,
        LOCAL_CLASS_CHIPS,
        architecture,
        implementation,
    )
}

/// The class database of an AD10x chip from the active driver profile.
/// Compatibility accessor for callers that already know the Ada identity.
pub fn ad10x_db(implementation: u32) -> Option<&'static [(u32, Eng)]> {
    local_class_db(crate::profile::current(), 0x190, implementation)
}

#[cfg(test)]
#[path = "class_list_gmc_tests.rs"]
mod tests;
