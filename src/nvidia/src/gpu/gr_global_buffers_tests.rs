use super::*;

const fn size(bytes: u32, alignment: u32) -> Size {
    Size { bytes, alignment }
}

#[test]
fn gm10x_inputs_match_the_stock_gm107_trace() {
    let family = GM10X_FAMILY;
    // 0x408008 = 0x80000030 [T]: the bundle CB in 256-byte units.
    assert_eq!(bundle_cb(&family), Some(size(0x3000, 0x100)));
    // 0x405830 = 0x0aa01000 [T]: beta default << 16 | alpha default.
    assert_eq!(
        family.buffers.grinfo_14 << 16 | family.buffers.grinfo_1c,
        0x0aa0_1000
    );
    // Per-PPC offsets [T] for 5 TPCs split 3 + 2: PPC1 beta offset = 3 * beta max, PPC0
    // alpha offset = 5 * beta max, PPC1 alpha offset = PPC0's + 3 * alpha max.
    let (beta, alpha) = (family.buffers.grinfo_c, family.buffers.grinfo_18);
    assert_eq!(3 * beta, 0x2fd0);
    assert_eq!(5 * beta, 0x4fb0);
    assert_eq!(5 * beta + 3 * alpha, 0x97b0);
    // Per-PPC beta sizes 0x1fe0 and 0x1540 [T]: the default times the TPCs of the PPC.
    assert_eq!(
        (3 * family.buffers.grinfo_14, 2 * family.buffers.grinfo_14),
        (0x1fe0, 0x1540)
    );
}

#[test]
fn gm10x_sizes_from_the_original_chip_hal() {
    let family = GM10X_FAMILY;
    // GRinfo+40 = 0x80 [E] (Graphics construction with chip HAL 0x18 and 0x19).
    assert_eq!(pagepool(&family, false), Some(size(0x8000, 0x100)));
    assert_eq!(pagepool(&family, true), Some(size(0x1000, 0x100)));
    // Graphics+c90 before InitLocked is GPU+420 id 0x14 * id 0x17 = 1 * 5 [A].
    let tpcs = tpcs_before_init(&family.chip).unwrap();
    assert_eq!(tpcs, 5);
    // `_nv031651rm` on chip HAL 0x18 and 0x19 before InitLocked: 0x18f600 [E].
    assert_eq!(
        attribute_cb(&family, tpcs, 1),
        Some(size(0x18_f600, 0x1000))
    );
    // The rule for other TPC counts: 0x20 * (beta max + alpha max) per TPC.
    for tpcs in 1..=5 {
        assert_eq!(
            attribute_cb(&family, tpcs, 1).unwrap().bytes,
            tpcs * 0x4_fe00
        );
    }
}

#[test]
fn gv100_sizes_reproduce_the_allocation_constants() {
    let family = GV100_FAMILY;
    // Transcript: 0x408008 = 0x80000030, GRinfo+40 << 8 = 0x20000, 0x419e04 = 0x80013058
    // (size >> 7) [T].
    assert_eq!(bundle_cb(&family), Some(size(0x3000, 0x100)));
    assert_eq!(pagepool(&family, false), Some(size(0x2_0000, 0x100)));
    let before_init = tpcs_before_init(&family.chip).unwrap();
    assert_eq!(before_init, 42);
    let attribute = attribute_cb(&family, before_init, 6).unwrap();
    assert_eq!(attribute, size(0x98_2c00, 0x1000));
    assert_eq!(0x8000_0000 | attribute.bytes >> 7, 0x8001_3058);
    // `_nv031652rm` after InitLocked (40 measured TPCs) gives 0x952c00 [E]; the original
    // keeps the value it cached first.
    assert_eq!(attribute_cb(&family, 40, 6).unwrap().bytes, 0x95_2c00);
}

#[test]
fn volta_rule_terms() {
    let mut family = GV100_FAMILY;
    // Graphics+15c0: the beta part uses max(GPCs * id 0x1e * id 0x1c, TPCs).
    family.kgr_1a8 = false;
    let words = |beta_units: u32, beta: u32| (beta_units * beta + 42 * 0xc00) * 0x20;
    assert_eq!(
        attribute_cb(&family, 42, 6).unwrap().bytes,
        words(54, 0xd10)
    );
    assert_eq!(
        attribute_cb(&family, 42, 4).unwrap().bytes,
        words(42, 0xd10)
    );
    family.gr_15c0 = false;
    assert_eq!(
        attribute_cb(&family, 42, 6).unwrap().bytes,
        words(42, 0xd10)
    );
    // Graphics+15c1 clear: GRinfo+c instead of GRinfo+20.
    family.gr_15c1 = false;
    assert_eq!(
        attribute_cb(&family, 42, 6).unwrap().bytes,
        words(42, 0x6c0)
    );
    // The sum is rounded up to 0x80.
    family.buffers.grinfo_18 = 0xc01;
    assert_eq!(attribute_cb(&family, 1, 6).unwrap().bytes % 0x80, 0);
}

#[test]
fn maxwell_rule_terms() {
    let mut family = GM10X_FAMILY;
    // Graphics+15c0 raises the beta part to the PES capacity, 1 * 3 * 2 = 6.
    family.gr_15c0 = true;
    assert_eq!(
        attribute_cb(&family, 5, 1).unwrap().bytes,
        (6 * 0xff0 + 5 * 0x1800) * 0x20
    );
    // No rounding on Maxwell.
    family.gr_15c0 = false;
    family.buffers.grinfo_18 = 0x1801;
    assert_eq!(
        attribute_cb(&family, 1, 1).unwrap().bytes,
        (0xff0 + 0x1801) * 0x20
    );
}

#[test]
fn clamps_follow_each_chip() {
    // `_nv033723rm`: limit 0xffff / id 0x1e (0x5555), alpha rounded down to four.
    let mut family = GM10X_FAMILY;
    family.buffers.grinfo_c = 0x6000;
    family.buffers.grinfo_18 = 0x6000;
    assert_eq!(
        attribute_cb(&family, 1, 1).unwrap().bytes,
        (0x5555 + (0x5555 & !3)) * 0x20
    );
    // `_nv033724rm` (`gr_fecs_start::clamp_buffers`): the beta limit is 0x3fffff / id 0x1e.
    let mut buffers = GV100_FAMILY.buffers;
    buffers.grinfo_20 = 0x20_0000;
    assert!(fecs::clamp_buffers(&GV100_FAMILY.chip, &mut buffers));
    assert_eq!(buffers.grinfo_20, 0x3f_ffff / 3);
    // Where the original asserts (id 0x1e zero) there is no size.
    family.chip.id_1e = 0;
    assert_eq!(attribute_cb(&family, 1, 1), None);
    let mut volta = GV100_FAMILY;
    volta.chip.id_1e = 0;
    assert_eq!(attribute_cb(&volta, 1, 1), None);
}

#[test]
fn global_buffers_without_size_rules() {
    // Indexes 7 and 8: GPU+878 `_nv030768rm` = 0x80000, rounded up to four.
    assert_eq!(priv_access_map(), size(0x8_0000, 0x1000));
}

#[test]
fn overflow_gives_no_size() {
    let mut family = GM10X_FAMILY;
    family.grinfo_34 = 0x0100_0000;
    assert_eq!(bundle_cb(&family), None);
    family.buffers.grinfo_40 = u32::MAX;
    assert_eq!(pagepool(&family, false), None);
    assert!(pagepool(&family, true).is_some());
    assert_eq!(attribute_cb(&GM10X_FAMILY, u32::MAX, 1), None);
    let mut volta = GV100_FAMILY;
    assert_eq!(attribute_cb(&volta, 1, u32::MAX), None);
    volta.chip.id_14 = u32::MAX;
    assert_eq!(tpcs_before_init(&volta.chip), None);
}
