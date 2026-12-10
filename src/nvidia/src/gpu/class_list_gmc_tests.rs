use super::*;

/// The class list stock 615.71.09 (open-kernel flavor) answered on the RTX 4090 (AD102) in the captures of
/// 2026-12-02 ([O], `nvidia-smi -q`, NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2).
#[rustfmt::skip]
const STOCK_RTX4090: [u32; 110] = [
    0x100, 0x101, 0x2, 0x80, 0x5, 0x78, 0x7e, 0x79, 0x76, 0x81,
    0x3e, 0x71, 0x0, 0x41, 0x1, 0x2080, 0xc639, 0xc638, 0xc640, 0xc637,
    0xf, 0x906f, 0x90cc, 0x83de, 0x90, 0xb1cc, 0xb2cc, 0xc763, 0x900e, 0x20,
    0x92, 0x90ce, 0xb1, 0x82, 0x83, 0xc2, 0x3f, 0x4, 0x2081, 0x2082,
    0x208f, 0x30f1, 0xdb, 0x402c, 0x9010, 0xa0bc, 0xa0bd, 0x50, 0x90cd, 0xf1,
    0xe0, 0xf8, 0xfb, 0xf9, 0xfe, 0x90d0, 0xda, 0xb0ce, 0xb0cd, 0xc574,
    0xc365, 0xc997, 0xc9c0, 0xc56f, 0xc7b5, 0xc561, 0x9067, 0x902d, 0x90f1, 0x844c,
    0x9072, 0x90e7, 0x90e6, 0x9074, 0x9096, 0xc076, 0xa06c, 0xa080, 0xa140, 0x8f,
    0xc369, 0x60, 0x40, 0x70, 0x73, 0x7d, 0x5080, 0x50a0, 0x503b, 0x503c,
    0xa081, 0xa084, 0xc372, 0xc67a, 0xc67b, 0xc67e, 0xc770, 0xc771, 0xc773, 0xc77d,
    0xc77f, 0xc9b0, 0xc9b7, 0xc9fa, 0xcb33, 0xde, 0xc46f, 0xc461, 0xc36f, 0xc361,
];

/// The engines GSP-RM 615 reported on that card (trial 615-2: static-info engine caps 0x30083e02 / 0x80044 =
/// NV2080 types 1, 9..13, 19, 28, 29, 34, 38, 51; FIFO device info: GR0 and COPY0..4).
struct Rtx4090;
impl Engines for Rtx4090 {
    fn in_fifo(&self, t: u32) -> bool {
        matches!(t, 1 | 9..=13)
    }
    fn in_caps(&self, t: u32) -> bool {
        let caps = [0x3008_3e02u32, 0x80044, 0];
        caps.get((t / 32) as usize)
            .is_some_and(|w| w >> (t % 32) & 1 != 0)
    }
}

#[test]
fn rtx4090_class_list_equals_stock() {
    let mut out = [0u32; CLASSLIST_MAX];
    let n = class_list(ad10x_db(2).unwrap(), &Rtx4090, &mut out).unwrap();
    assert_eq!(&out[..n], &STOCK_RTX4090[..]);
}

#[test]
fn removals_follow_the_engines() {
    // NVJPG goes with its caps bit; NVENC stays while one instance (NVENC1/2) is there; HDACODEC and
    // GRID_DISPLAYLESS never on a GSP client of this kind
    let mut out = [0u32; CLASSLIST_MAX];
    let n = class_list(ad10x_db(2).unwrap(), &Rtx4090, &mut out).unwrap();
    let list = &out[..n];
    assert!(!list.contains(&0xc9d1));
    assert!(list.contains(&0xc9b7));
    assert!(!list.contains(&0x90ec));
    assert!(!list.contains(&GRID_DISPLAYLESS));
    // no CE at all: the copy class goes
    struct NoCe;
    impl Engines for NoCe {
        fn in_fifo(&self, t: u32) -> bool {
            t == 1
        }
        fn in_caps(&self, _: u32) -> bool {
            false
        }
    }
    let n = class_list(ad10x_db(2).unwrap(), &NoCe, &mut out).unwrap();
    assert!(!out[..n].contains(&0xc7b5));
    assert!(!out[..n].contains(&0xc9b0));
}

#[test]
fn too_small_a_list_is_reported_with_the_count() {
    let mut out = [0u32; 10];
    assert_eq!(
        class_list(ad10x_db(2).unwrap(), &Rtx4090, &mut out),
        Err(110)
    );
}

#[test]
fn every_ad10x_chip_has_a_database() {
    for implementation in [2, 3, 4, 6, 7] {
        assert!(ad10x_db(implementation).is_some_and(|db| !db.is_empty()));
    }
    assert!(ad10x_db(5).is_none());
}

#[test]
fn exact_profile_lookup_preserves_all_current_databases() {
    for profile in crate::profile::PROFILES {
        for row in profile.class_db {
            assert_eq!(
                chip_db(profile.class_db, row.chip_id & 0x3f0, row.chip_id & 0xf),
                Some(row.classes)
            );
        }
        for (architecture, implementation) in [(0x1d0, 2), (0x190, 0x192), (0x192, 0), (0x400, 2)] {
            assert!(chip_db(profile.class_db, architecture, implementation).is_none());
        }
    }
}

#[test]
fn synthetic_future_chip_reuses_report_source_and_class_list_pipeline() {
    // Synthetic metadata only: no real chip ID, protocol or class support claimed.
    use crate::profile::ChipClasses;
    static CLASSES: [(u32, Eng); 3] = [
        (0xf001, Eng::Gpu),
        (0xf002, Eng::Reported(ReportedEngine::Caps(80))),
        (0xf003, Eng::Reported(ReportedEngine::Fifo(81))),
    ];
    let rows = [ChipClasses {
        name: "synthetic",
        chip_id: 0x3f1,
        classes: &CLASSES,
    }];
    let db = chip_db(&rows, 0x3f0, 1).unwrap();
    struct Evidence {
        caps: bool,
        fifo: bool,
    }
    impl Engines for Evidence {
        fn in_fifo(&self, t: u32) -> bool {
            t == 81 && self.fifo
        }
        fn in_caps(&self, t: u32) -> bool {
            t == 80 && self.caps
        }
    }
    for (caps, fifo, expected) in [
        (false, false, &[0xf001][..]),
        (true, false, &[0xf001, 0xf002][..]),
        (false, true, &[0xf001, 0xf003][..]),
        (true, true, &[0xf001, 0xf002, 0xf003][..]),
    ] {
        let mut out = [0; 3];
        let count = class_list(db, &Evidence { caps, fifo }, &mut out).unwrap();
        assert_eq!(&out[..count], expected);
    }
    assert!(chip_db(&rows, 0x3f0, 2).is_none());
    let duplicate = [
        ChipClasses {
            name: "a",
            chip_id: 0x3f1,
            classes: &CLASSES,
        },
        ChipClasses {
            name: "b",
            chip_id: 0x3f1,
            classes: &[],
        },
    ];
    assert!(chip_db(&duplicate, 0x3f0, 1).is_none());
}

#[test]
fn repeated_emitted_class_skips_redundant_engine_queries() {
    extern crate std;
    use core::cell::Cell;
    struct Counted<'a> {
        mask: u32,
        queries: &'a Cell<usize>,
    }
    impl Engines for Counted<'_> {
        fn in_fifo(&self, t: u32) -> bool {
            self.queries.set(self.queries.get() + 1);
            (self.mask.rotate_right(t % 32) & 1) != 0
        }
        fn in_caps(&self, t: u32) -> bool {
            self.in_fifo(t)
        }
    }
    // Exact old order, with the same production predicate.
    fn reference(
        db: &[(u32, Eng)],
        engines: &impl Engines,
        out: &mut [u32],
    ) -> Result<usize, usize> {
        let mut count = 0;
        let mut last = 0;
        for &(class, eng) in db {
            if class == GRID_DISPLAYLESS || !kept(eng, engines) || class == last {
                continue;
            }
            if count < out.len() {
                out[count] = class;
            }
            count += 1;
            last = class;
        }
        if count > out.len() {
            Err(count)
        } else {
            Ok(count)
        }
    }
    let old = Cell::new(0);
    let new = Cell::new(0);
    let mut cases = 0;
    for profile in crate::profile::PROFILES {
        for row in profile.class_db {
            for mask in [0, u32::MAX, 0x5555_5555, 0xaaaa_aaaa]
                .into_iter()
                .chain((0..32).map(|n| 1u32 << n))
            {
                for capacity in [0, 1, 10, CLASSLIST_MAX] {
                    let mut a = [u32::MAX; CLASSLIST_MAX];
                    let mut b = a;
                    assert_eq!(
                        reference(
                            row.classes,
                            &Counted {
                                mask,
                                queries: &old
                            },
                            &mut a[..capacity]
                        ),
                        class_list(
                            row.classes,
                            &Counted {
                                mask,
                                queries: &new
                            },
                            &mut b[..capacity]
                        )
                    );
                    assert_eq!(a, b);
                    cases += 1;
                }
            }
        }
    }
    assert!(new.get() < old.get());
    std::println!(
        "class-list cases={cases} old_queries={} new_queries={}",
        old.get(),
        new.get()
    );
    // The first absent instance must not suppress a later present instance.
    let db = [
        (0xf001, Eng::Reported(ReportedEngine::Fifo(3))),
        (0xf001, Eng::Reported(ReportedEngine::Fifo(4))),
        (0xf001, Eng::Reported(ReportedEngine::Fifo(5))),
    ];
    let queries = Cell::new(0);
    let mut out = [0; 1];
    assert_eq!(
        class_list(
            &db,
            &Counted {
                mask: 1 << 4,
                queries: &queries
            },
            &mut out
        ),
        Ok(1)
    );
    assert_eq!(out, [0xf001]);
    assert_eq!(queries.get(), 2);
}

#[test]
fn local_class_route_matches_previous_gate_for_all_boot42_tuples() {
    for profile in crate::profile::PROFILES {
        for arch in 0..64u32 {
            for implementation in 0..16u32 {
                let old = if arch == 0x19 {
                    profile
                        .class_db
                        .iter()
                        .find(|r| r.chip_id == 0x190 | implementation)
                        .map(|r| r.classes)
                } else {
                    None
                };
                assert_eq!(local_class_db(profile, arch << 4, implementation), old);
            }
        }
    }
}

#[test]
fn metadata_does_not_grant_new_local_route_permission() {
    use crate::profile::ChipClasses;
    static OLD: [(u32, Eng); 1] = [(1, Eng::Gpu)];
    static FUTURE: [(u32, Eng); 2] = [(1, Eng::Gpu), (2, Eng::Reported(ReportedEngine::Caps(80)))];
    let databases = [
        ChipClasses {
            name: "existing",
            chip_id: 0x192,
            classes: &OLD,
        },
        ChipClasses {
            name: "same-family-unreviewed",
            chip_id: 0x195,
            classes: &FUTURE,
        },
        ChipClasses {
            name: "synthetic",
            chip_id: 0x3f1,
            classes: &FUTURE,
        },
    ];
    assert_eq!(
        admitted_class_db(&databases, LOCAL_CLASS_CHIPS, 0x190, 2),
        Some(&OLD[..])
    );
    assert_eq!(
        admitted_class_db(&databases, LOCAL_CLASS_CHIPS, 0x190, 5),
        None
    );
    assert_eq!(
        admitted_class_db(&databases, LOCAL_CLASS_CHIPS, 0x3f0, 1),
        None
    );
    // An explicitly reviewed synthetic route can reuse the same selector
    // and class-list implementation, without changing the old route.
    let routes = [0x192, 0x3f1];
    assert_eq!(
        admitted_class_db(&databases, &routes, 0x190, 2),
        Some(&OLD[..])
    );
    assert_eq!(
        admitted_class_db(&databases, &routes, 0x3f0, 1),
        Some(&FUTURE[..])
    );
    assert_eq!(admitted_class_db(&databases, &routes, 0x3f1, 0), None);
}
