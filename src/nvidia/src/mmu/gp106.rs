//! GP106's 580.178.04 framebuffer region and internal-heap placement.
//!
//! The original binders select `_nv039315rm` for BAR2's hidden bytes and
//! `_nv045238rm` for comptag geometry. The other region/reservation producers
//! are shared with GV100. This models a physical GPU with framebuffer-backed
//! display instance blocks and caller-supplied console/firmware descriptors.
//! VGA discovery, registry aperture overrides, confidential memory and retired
//! pages are outside this path. Display ownership and later firmware allocations
//! are separate stages.
use super::{bar2_setup, placement as p, vram};

/// `_nv039315rm`, not GV100's access-counter/fault-method-buffer register set.
pub const FAULT_BUFFER_ENTRIES: u32 = 0x2a78;
/// GP106 broadcast addresses from MemorySystem+6d0 `_nv045584rm`.
pub const DRAM_CONFIG_0: u32 = 0x9a0200;
pub const DRAM_CONFIG_1: u32 = 0x9a0204;

/// `_nv044984rm`'s successful outputs for RAM type 7. The second value is
/// kept as returned; `_nv044065rm` adds one before its 32-bit mask operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryExtra {
    pub bytes: u32,
    pub alignment_value: u32,
}

/// The RAM-type-7 path of `_nv044984rm` -> `_nv044846rm` -> `_nv014103rm`.
/// The caller has checked RAM type 7, MemorySystem+8aa8 != 1 and GPU+916 == 0.
/// A decoder failure (status 0x40) makes the original caller set +8aa8 to 1;
/// that state transition belongs to the caller. Both reads precede decoding.
pub fn read_memory_extra<E>(
    mut read: impl FnMut(u32) -> Result<u32, E>,
    units: u32,
) -> Result<Result<MemoryExtra, u32>, E> {
    let _config0 = read(DRAM_CONFIG_0)?;
    let config1 = read(DRAM_CONFIG_1)?;
    let rows = config1 >> 12 & 0xf;
    if config1 >> 24 & 3 == 3 || rows < 8 {
        return Ok(Err(0x40));
    }
    Ok(Ok(MemoryExtra {
        bytes: units.wrapping_shl(rows + 2),
        alignment_value: 0x10000,
    }))
}

/// Values provided by the display children to `_nv044065rm`/`_nv043815rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayReservation {
    pub instance_bytes: u32,
    pub heads: u32,
}

/// Region descriptor inserted by `_nv043993rm` after `_nv045875rm` has
/// constructed the OS console memory descriptor. Its protected flag is set;
/// it is not an ordinary user or internal-heap region. The reservation quarter
/// is subsequently processed by `_nv044072rm`.
pub fn insert_console_region<const N: usize>(
    table: &mut p::RegionTable<N>,
    range: vram::Range,
) -> Result<usize, p::Error> {
    table.insert(p::Region {
        base: range.start,
        limit: range.end.wrapping_sub(1),
        reserved_bytes: range.end.wrapping_sub(range.start) >> 2,
        performance: 1,
        compressed: true,
        iso: true,
        protected: true,
        ..p::Region::default()
    })
}

/// Exact GPU predicate bytes tested by `_nv039315rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiddenConfig {
    pub gpu_e00: bool,
    pub gpu_e01: bool,
    pub gpu_4de7: bool,
}
impl HiddenConfig {
    pub const PHYSICAL: Self = Self {
        gpu_e00: false,
        gpu_e01: false,
        gpu_4de7: false,
    };
}

/// Read/skip ordering and 32-bit wrapping arithmetic of `_nv039315rm`.
pub fn hidden_aperture_bytes<E>(
    read: impl FnOnce(u32) -> Result<u32, E>,
    config: HiddenConfig,
) -> Result<u32, E> {
    if (config.gpu_e00 && !config.gpu_4de7) || config.gpu_e01 {
        return Ok(0);
    }
    Ok(read(FAULT_BUFFER_ENTRIES)?
        .wrapping_mul(0x20)
        .wrapping_add(0xfff)
        & 0xffff_f000)
}

/// Sizes returned by the other objects to `_nv043815rm`. Callers supply all
/// terms; zero is a measured/input value rather than an implicit fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapSizes {
    pub attribute: u32,
    pub runlists: u32,
    pub userd: u32,
    pub context: u64,
    pub fault: u32,
}
impl HeapSizes {
    /// GP106's `_nv043958rm`, `_nv043978rm`, `_nv043943rm` -> `_nv043942rm`.
    /// `pma_supported`/`pma_regions` are MemoryManager+41b/+41a after region
    /// initialization. Attribute and framebuffer fault bytes have their own
    /// producers; neither is silently replaced with zero here.
    pub const fn from_state(
        attribute: u32,
        pma_supported: bool,
        pma_regions: bool,
        fault: u32,
    ) -> Self {
        Self {
            attribute,
            runlists: 0x70000,
            userd: 0x200000,
            context: if pma_supported && pma_regions {
                0x2700000
            } else {
                0x700000
            },
            fault,
        }
    }
}

/// Post-discovery Graphics state consumed by the uncached `_nv031652rm`
/// attribute-buffer calculation. Entry counts come from its context descriptor,
/// not from a guessed GP106 board configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttributeInputs {
    pub cached_bytes: u32,
    pub reserve_max_tpcs: bool,
    pub max_gpcs: u32,
    pub max_tpcs_per_gpc: u32,
    pub tpc_multiplier: u32,
    pub tpcs: u32,
    pub alternative_entries: bool,
    pub entries: u32,
    pub alternate_entries: u32,
    pub alpha_entries: u32,
    pub extra_page: bool,
}

/// `_nv031652rm` after its discovery callback: preserve cached sizes and the
/// original 32-bit multiplication/addition and 128-byte rounding.
pub const fn attribute_buffer_bytes(input: AttributeInputs) -> u32 {
    if input.cached_bytes != u32::MAX {
        return input.cached_bytes;
    }
    let reserved = input
        .max_gpcs
        .wrapping_mul(input.max_tpcs_per_gpc)
        .wrapping_mul(input.tpc_multiplier);
    let tpcs = if input.reserve_max_tpcs && reserved > input.tpcs {
        reserved
    } else {
        input.tpcs
    };
    let entries = if input.alternative_entries {
        input.alternate_entries
    } else {
        input.entries
    };
    let mut bytes = tpcs.wrapping_mul(entries).wrapping_mul(32).wrapping_add(
        input
            .tpcs
            .wrapping_mul(input.alpha_entries)
            .wrapping_mul(32),
    );
    if input.extra_page {
        bytes = bytes.wrapping_add(0x10000);
    }
    bytes.wrapping_add(0x7f) & !0x7f
}

/// GP106 `_nv040795rm` with already-resolved `_nv040722rm` apertures. Its
/// non-replayable HAL returns zero; only a replayable FBMEM buffer reads 0x2a78.
pub fn read_fault_heap_bytes<E>(
    read: impl FnOnce(u32) -> Result<u32, E>,
    disabled: bool,
    replayable_aperture: u32,
) -> Result<u32, E> {
    if disabled || replayable_aperture != 2 {
        return Ok(0);
    }
    Ok(read(FAULT_BUFFER_ENTRIES)?
        .wrapping_shl(5)
        .wrapping_add(0xfff)
        & !0xfff)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub framebuffer_range: u32,
    pub ltc_count: u32,
    pub ltc_geometry: u32,
    pub hidden_bytes: u32,
    pub workaround: bool,
    pub display: Option<DisplayReservation>,
    pub memory_extra: Option<MemoryExtra>,
    pub heap: HeapSizes,
}

/// Boundaries before internal allocations. All ranges use exclusive ends,
/// except the original region descriptors in the caller-owned table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub usable: u64,
    pub megabytes: u64,
    pub ltc_count: u32,
    pub ranges: p::Bar2Ranges,
    pub levels: bar2_setup::LevelSizes,
    pub reserved: p::ReservedLayout,
    pub comptag: Option<p::Store>,
    pub reserved_base: u64,
    pub reserved_size: u64,
    pub usable_after: u64,
    pub internal_base: u64,
    pub internal_end: u64,
    /// Framebuffer addresses passed to the display instance descriptor.
    pub display_instance: Option<vram::Range>,
}
impl Layout {
    pub fn internal_heap<const N: usize>(&self) -> Result<p::InternalHeap<N>, p::Error> {
        p::InternalHeap::new(self.internal_base, self.internal_end)
    }
}

/// Execute the GP106 region/reservation producers up to heap-region setup.
/// `table` is initially empty; it retains the user, internal and reserved
/// descriptors. This does not initialize DRAM or grant hardware ownership.
pub fn prepare<const N: usize>(
    inputs: Inputs,
    table: &mut p::RegionTable<N>,
) -> Result<Layout, p::Error> {
    prepare_table(inputs, table, true)
}

/// Continue placement with the original region table after console/firmware
/// descriptors have been inserted. Normal GP106 user regions retain uniform
/// LTC performance and ISO support. Multiple distinct unprotected internal
/// heaps require an allocator policy beyond this single-heap layout result.
pub fn prepare_regions<const N: usize>(
    inputs: Inputs,
    table: &mut p::RegionTable<N>,
) -> Result<Layout, p::Error> {
    prepare_table(inputs, table, false)
}

fn prepare_table<const N: usize>(
    inputs: Inputs,
    table: &mut p::RegionTable<N>,
    seed: bool,
) -> Result<Layout, p::Error> {
    if seed != table.regions().is_empty() {
        return Err(p::Error::Regions);
    }
    let ltc_count = inputs.ltc_count & 0x1f;
    if ltc_count == 0 {
        return Err(p::Error::Asserted(0x3f1));
    }
    let usable = vram::usable_bytes(inputs.framebuffer_range);
    if usable == 0 {
        return Err(p::Error::Regions);
    }
    let megabytes = usable.div_ceil(0x10_0000);
    if seed {
        table.push(p::Region {
            limit: usable - 1,
            performance: ltc_count,
            compressed: true,
            iso: true,
            ..p::Region::default()
        })?;
    }
    let geometry = p::comptag_geometry(inputs.ltc_geometry)?;
    let ranges = p::hidden_range(
        p::Bar2Ranges {
            visible_limit: p::DEFAULT_VISIBLE_LIMIT,
            hidden_base: 0,
            hidden_limit: 0,
        },
        || Ok(inputs.hidden_bytes),
    )?;
    let levels = bar2_setup::level_sizes(
        ranges.visible_limit,
        ranges.hidden_base,
        ranges.hidden_limit,
    )
    .map_err(p::Error::Levels)?;
    // `_nv044065rm`: display first, then the MemorySystem extra reservation.
    let mut prefix = if inputs.workaround { 0x10000u64 } else { 0 };
    let display_offset = match inputs.display {
        Some(display) if display.instance_bytes != 0 => {
            let base = prefix.wrapping_add(0xffff) & !0xffff;
            prefix = base + u64::from(display.instance_bytes);
            Some((base, u64::from(display.instance_bytes)))
        }
        _ => None,
    };
    if let Some(extra) = inputs.memory_extra.filter(|extra| extra.bytes != 0) {
        // Original assembly uses EDX/ECX here, not a 64-bit ALIGN macro.
        let mask = extra.alignment_value.wrapping_add(1);
        let aligned = (prefix as u32).wrapping_add(mask) & !mask;
        prefix = u64::from(extra.bytes) + u64::from(aligned);
    }
    let reserved = p::pre_init_reserved_from_offset(prefix, &levels);
    let comptag = p::comptag_store_aligned(geometry, ltc_count, usable, 0x800, 0x1_0000)?;
    let mut usable_after = usable;
    let base = p::init_reserved(
        table,
        &mut usable_after,
        p::BaseInputs {
            megabytes,
            reserved_bytes: reserved.size,
            extra_bytes: 0,
            at_bottom: false,
            confidential: false,
        },
    )?;
    let heap_bytes = p::internal_heap_bytes(
        usable_after,
        comptag.map_or(0, |store| store.request.size),
        inputs.heap.attribute,
        u64::from(inputs.heap.runlists)
            + u64::from(inputs.heap.userd)
            + inputs.heap.context
            + u64::from(inputs.heap.fault),
    );
    let iso_bytes = if let Some(display) = inputs.display {
        let iso = display.heads.wrapping_mul(0x80000).wrapping_add(0x40000);
        u64::from(iso).wrapping_add(0xffff) & !0xffff
    } else {
        0
    };
    p::assign_internal_regions(
        table,
        usable_after,
        p::HeapReservations {
            fast: heap_bytes,
            slow: 0,
            iso: iso_bytes,
        },
        false,
    )?;
    p::split_internal_regions(table)?;
    let mut internal = table
        .regions()
        .iter()
        .filter(|r| !r.reserved && !r.protected && r.internal_heap);
    let region = internal.next().ok_or(p::Error::Regions)?;
    if internal.next().is_some() {
        return Err(p::Error::Regions);
    }
    let (internal_base, internal_end) = (region.base, region.limit + 1);
    Ok(Layout {
        usable,
        megabytes,
        ltc_count,
        ranges,
        levels,
        reserved,
        comptag,
        reserved_base: base.base,
        reserved_size: base.size,
        usable_after,
        internal_base,
        internal_end,
        display_instance: display_offset.map(|(offset, bytes)| vram::Range {
            start: base.base + offset,
            end: base.base + offset + bytes,
        }),
    })
}

#[cfg(test)]
#[path = "gp106_tests.rs"]
mod tests;
