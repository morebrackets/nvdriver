//! Sizes of the global GR context buffers (580.178.04): the bundle CB, the global page
//! pool, the attribute CB and the priv access maps.
//!
//! Original chain: `NV2080_CTRL_CMD_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO`
//! (`_nv058191rm` -> `_nv057935rm`) asks `_nv032909rm` for each
//! `NV0080_CTRL_FIFO_GET_ENGINE_CONTEXT_PROPERTIES_ENGINE_ID`. Ids 0x11..0x18 go through
//! `_nv032931rm`, which skips a buffer unless `_nv041187rm(index, Graphics+160c)` admits it
//! (without 3D only indexes 6..9), then calls Graphics+d20:
//!
//! * GM107 and GM108 (chip HAL 0x18 and 0x19): `_nv031653rm`;
//! * GV100 (chip HAL 0x23): `_nv031654rm`, which answers indexes 4 (GFXP pool),
//!   5 (GFXP control block) and 6 (FECS event, 0x10000) itself and passes every other
//!   index to `_nv031653rm`.
//!
//! `_nv031653rm` by index:
//!
//! | index | buffer | bytes | alignment |
//! |---|---|---|---|
//! | 0 | bundle CB | GRinfo+34 << 8 | 0x100 |
//! | 1 | global page pool | GRinfo+40 << 8, or 0x1000 with GPU+52fc | 0x100 |
//! | 2 | attribute CB | Graphics+d88 | 0x1000 |
//! | 3..6 | RTV CB, GFXP pool, GFXP control block, FECS event | status 0x1f (none) | - |
//! | 7, 8 | priv access map, unrestricted priv access map | GPU+4110 | 0x1000 |
//!
//! GPU+4110 is GPU+878 `_nv030768rm` (0x80000 on all three chips) rounded up to four.
//!
//! Graphics+d88 is `_nv031651rm` on GM107/GM108 and `_nv031652rm` on GV100. Both cache
//! their result at GRinfo+8 on the first call. The TPC count they read is Graphics+c90
//! `_nv033010rm`: the measured count once InitLocked has set GRinfo+530, the product of
//! GPU+420 ids 0x14 and 0x17 before. The GV100 transcript value 0x982c00 is the result
//! with that product (42), not with the 40 TPCs InitLocked measures (0x952c00), so the
//! cached size is computed before InitLocked.
//!
//! Callers therefore size the attribute CB for the chip maximum (`tpcs_before_init`), not
//! for the active, floorswept topology. The measured count would give a smaller buffer than
//! the original allocates: 0x952c00 instead of 0x982c00 on GV100, and 0xefa00 instead of
//! 0x18f600 on a GM108 with 3 of 5 TPCs. The original then keeps using the cached size, so
//! the smaller value matches neither its allocation nor its reported buffer size.
//!
//! The per-chip words are what the original Graphics constructors leave with no
//! RMFermiCBSize, RMFermiAlphaCBSize or RMFermiPagepoolSize registry value. For GM107 the
//! attribute maxima also follow from the per-PPC offsets the stock driver programs.
//! Evidence:
//!
//! * chip HAL index and Graphics slot bindings: the binders of 580.178.04 run in
//!   emulation for architecture 0x11 implementations 7 and 8 (`tools/gpu_engine_hal_bindings.py`
//!   with those selectors);
//! * GRinfo words: Graphics construction and InitLocked run in emulation with chip HAL
//!   0x18 and 0x19 (`tools/check_gpu_graphics_load_binary.py` with that selector);
//! * GM107 stock VFIO trace of an EVGA GTX 750 Ti (`10de:1380`), cold CUDA:
//!   `0x408008 = 0x80000030` (bundle CB 0x3000), `0x405830 = 0x0aa01000` (beta and alpha
//!   defaults 0xaa0 and 0x1000), per-PPC `+0xc0`/`+0xf4`/`+0xf8` = 0x1fe0/0/0x4fb0 and
//!   0x1540/0x2fd0/0x97b0 (5 TPCs as 3 + 2: beta max 0xff0, alpha max 0x1800).
//!
//! All arithmetic is checked. The original wraps in 32 bits; no chip input reaches the
//! limit, and an out-of-range input here yields `None` rather than a wrapped size.

use crate::gpu::gr_fecs_start::{self as fecs, Buffers, Chip};

/// Bytes and alignment of one global context buffer, as `_nv031653rm` reports them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub bytes: u32,
    pub alignment: u32,
}

/// The chip HAL inputs of the global buffer sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Family {
    /// GPU+420 ids.
    pub chip: Chip,
    /// GRinfo words before the Graphics+d80 clamp.
    pub buffers: Buffers,
    /// GRinfo+34: the bundle CB size in 256-byte units.
    pub grinfo_34: u32,
    /// Graphics+15c0: size the beta part for the PES maximum.
    pub gr_15c0: bool,
    /// Graphics+15c1: GV100 takes the beta size from GRinfo+20 instead of GRinfo+c.
    pub gr_15c1: bool,
    /// KernelGraphics+1a8: GV100 adds 0x10000 to the attribute CB.
    pub kgr_1a8: bool,
    /// Which Graphics+d80 clamp and Graphics+d88 attribute rule the chip binds.
    pub attribute: Attribute,
}

/// The Graphics+d80 / Graphics+d88 pair a chip binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribute {
    /// `_nv033723rm` / `_nv031651rm` (GM107, GM108).
    Maxwell1,
    /// `_nv033724rm` / `_nv031652rm` (GV100).
    Volta,
}

/// GPU+420 `_nv030619rm` on GM107 and GM108: the table at `.rodata` 0x05d7d600.
pub const GM10X: Chip = Chip {
    id_14: 1,
    id_17: 5,
    id_1c: 2,
    id_1e: 3,
    id_25: 2,
    // Id 0x2f is outside the table (0x14..=0x2a); `_nv030619rm` returns zero.
    id_2f: 0,
};

/// GM107 and GM108 (chip HAL 0x18 and 0x19).
pub const GM10X_FAMILY: Family = Family {
    chip: GM10X,
    buffers: Buffers {
        grinfo_c: 0xff0,
        grinfo_14: 0xaa0,
        grinfo_18: 0x1800,
        grinfo_1c: 0x1000,
        grinfo_20: 0,
        grinfo_28: 0,
        grinfo_2c: 0,
        grinfo_40: 0x80,
    },
    grinfo_34: 0x30,
    gr_15c0: false,
    gr_15c1: false,
    kgr_1a8: false,
    attribute: Attribute::Maxwell1,
};

/// GV100 (chip HAL 0x23).
pub const GV100_FAMILY: Family = Family {
    chip: fecs::GV100,
    buffers: fecs::GV100_BUFFERS,
    grinfo_34: 0x30,
    gr_15c0: fecs::GV100_GR_15C0,
    gr_15c1: true,
    kgr_1a8: true,
    attribute: Attribute::Volta,
};

/// GPU+878 `_nv030768rm`.
const PRIV_ACCESS_MAP_BYTES: u32 = 0x8_0000;

/// Index 0, bundle CB.
pub const fn bundle_cb(family: &Family) -> Option<Size> {
    match family.grinfo_34.checked_mul(0x100) {
        Some(bytes) => Some(Size {
            bytes,
            alignment: 0x100,
        }),
        None => None,
    }
}

/// Index 1, global page pool. `gpu_52fc` is GPU+52fc.
pub const fn pagepool(family: &Family, gpu_52fc: bool) -> Option<Size> {
    let bytes = if gpu_52fc {
        0x1000
    } else {
        match family.buffers.grinfo_40.checked_mul(0x100) {
            Some(bytes) => bytes,
            None => return None,
        }
    };
    Some(Size {
        bytes,
        alignment: 0x100,
    })
}

/// Indexes 7 and 8, the priv access map and the unrestricted priv access map.
pub const fn priv_access_map() -> Size {
    Size {
        bytes: (PRIV_ACCESS_MAP_BYTES + 3) & !3,
        alignment: 0x1000,
    }
}

/// Index 2, attribute CB: Graphics+d80 then Graphics+d88.
///
/// `tpcs` is Graphics+c90 at the first call (see the module comment) and `gpcs`
/// Graphics+c78.
pub const fn attribute_cb(family: &Family, tpcs: u32, gpcs: u32) -> Option<Size> {
    let bytes = match family.attribute {
        Attribute::Maxwell1 => maxwell1_attribute(family, tpcs, gpcs),
        Attribute::Volta => volta_attribute(family, tpcs, gpcs),
    };
    match bytes {
        Some(bytes) => Some(Size {
            bytes,
            alignment: 0x1000,
        }),
        None => None,
    }
}

/// PES capacity: Graphics+c78 GPCs times GPU+420 ids 0x1e and 0x1c.
const fn pes_capacity(chip: &Chip, gpcs: u32) -> Option<u32> {
    match gpcs.checked_mul(chip.id_1e) {
        Some(per_gpc) => per_gpc.checked_mul(chip.id_1c),
        None => None,
    }
}

/// `(beta_units * beta + tpcs * alpha) * 0x20`, checked.
const fn attribute_words(beta_units: u32, beta: u32, tpcs: u32, alpha: u32) -> Option<u32> {
    let beta_words = match beta_units.checked_mul(beta) {
        Some(words) => words,
        None => return None,
    };
    let alpha_words = match tpcs.checked_mul(alpha) {
        Some(words) => words,
        None => return None,
    };
    match beta_words.checked_add(alpha_words) {
        Some(words) => words.checked_mul(0x20),
        None => None,
    }
}

/// Graphics+d80 `_nv033723rm`. Its limit differs from GV100's `_nv033724rm`
/// (`gr_fecs_start::clamp_buffers`): 0xffff, not 0x3fffff, per GPU+420 id 0x1e for the
/// beta maximum, and GRinfo+20/+28 are left alone. `None` where the original asserts.
const fn maxwell1_clamp(chip: &Chip, buffers: &Buffers) -> Option<Buffers> {
    if chip.id_1e == 0 {
        return None;
    }
    let limit = 0xffff / chip.id_1e;
    let mut out = *buffers;
    if out.grinfo_c > limit {
        out.grinfo_c = limit;
    }
    if out.grinfo_14 > out.grinfo_c {
        out.grinfo_14 = out.grinfo_c;
    }
    if out.grinfo_18 > limit {
        out.grinfo_18 = limit & !3;
    }
    if out.grinfo_1c > out.grinfo_18 {
        out.grinfo_1c = out.grinfo_18;
    }
    Some(out)
}

/// Graphics+d88 `_nv031651rm` (GM107, GM108).
const fn maxwell1_attribute(family: &Family, tpcs: u32, gpcs: u32) -> Option<u32> {
    let buffers = match maxwell1_clamp(&family.chip, &family.buffers) {
        Some(buffers) => buffers,
        None => return None,
    };
    let mut beta_units = tpcs;
    if family.gr_15c0 {
        let capacity = match pes_capacity(&family.chip, gpcs) {
            Some(capacity) => capacity,
            None => return None,
        };
        if tpcs < capacity {
            beta_units = capacity;
        }
    }
    attribute_words(beta_units, buffers.grinfo_c, tpcs, buffers.grinfo_18)
}

/// Graphics+d88 `_nv031652rm` (GV100).
const fn volta_attribute(family: &Family, tpcs: u32, gpcs: u32) -> Option<u32> {
    let mut buffers = family.buffers;
    if !fecs::clamp_buffers(&family.chip, &mut buffers) {
        return None;
    }
    let mut beta_units = tpcs;
    if family.gr_15c0 {
        beta_units = match pes_capacity(&family.chip, gpcs) {
            Some(capacity) => capacity,
            None => return None,
        };
        if beta_units < tpcs {
            beta_units = tpcs;
        }
    }
    let beta = if family.gr_15c1 {
        buffers.grinfo_20
    } else {
        buffers.grinfo_c
    };
    let mut bytes = match attribute_words(beta_units, beta, tpcs, buffers.grinfo_18) {
        Some(bytes) => bytes,
        None => return None,
    };
    if family.kgr_1a8 {
        bytes = match bytes.checked_add(0x1_0000) {
            Some(bytes) => bytes,
            None => return None,
        };
    }
    match bytes.checked_add(0x7f) {
        Some(bytes) => Some(bytes & !0x7f),
        None => None,
    }
}

/// Graphics+c90 before InitLocked: GPU+420 id 0x14 times id 0x17.
pub const fn tpcs_before_init(chip: &Chip) -> Option<u32> {
    chip.id_14.checked_mul(chip.id_17)
}

#[cfg(test)]
#[path = "gr_global_buffers_tests.rs"]
mod tests;
