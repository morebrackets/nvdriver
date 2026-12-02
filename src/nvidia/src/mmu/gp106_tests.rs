extern crate std;
use super::*;
use std::{format, string::String, vec::Vec};

fn fixture(name: &str) -> String {
    let directory = std::env::var_os("NV_RS_GP106_MEMORY_ORACLE")
        .expect("run tools/gp106/memory_placement.py first");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(directory)
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn numbers(text: &str) -> Vec<u64> {
    text.split_whitespace()
        .map(|word| u64::from_str_radix(word, 16).unwrap())
        .collect()
}

fn layout_values(layout: &Layout) -> [u64; 19] {
    let store = layout.comptag;
    [
        layout.usable,
        layout.megabytes,
        u64::from(layout.ltc_count),
        layout.ranges.hidden_base,
        layout.ranges.hidden_limit,
        layout.levels.directory_bytes / 0x1000,
        layout.levels.table_count,
        layout.reserved.page_directory,
        layout.reserved.page_tables,
        layout.reserved.size,
        store.map_or(0, |s| u64::from(s.lines)),
        store.map_or(0, |s| s.request.size),
        store.map_or(0, |s| s.request.alignment),
        store.map_or(0, |s| u64::from(s.request.small_pages)),
        layout.reserved_base,
        layout.reserved_size,
        layout.usable_after,
        layout.internal_base,
        layout.internal_end,
    ]
}

fn region_rows(text: &str) -> Vec<p::Region> {
    text.split_whitespace()
        .map(|row| {
            let v = numbers(&row.replace(',', " "));
            p::Region {
                base: v[0],
                limit: v[1],
                reserved_bytes: v[2],
                reserved: v[3] != 0,
                performance: v[4] as u32,
                compressed: v[5] != 0,
                iso: v[6] != 0,
                protected: v[7] != 0,
                internal_heap: v[8] != 0,
                lost_on_suspend: v[9] != 0,
            }
        })
        .collect()
}

#[test]
#[ignore = "requires original GP106 multi-region instruction oracle"]
fn compare_original_gp106_multi_region_selection() {
    let mut count = 0;
    for line in fixture("regions.txt").lines() {
        let fields: Vec<_> = line.split(';').collect();
        let inputs = numbers(fields[0]);
        let before = region_rows(fields[1]);
        let mut table = p::RegionTable::<16>::from_regions(&before).unwrap();
        let result = p::assign_internal_regions(
            &mut table,
            0x180000000,
            p::HeapReservations {
                fast: inputs[0],
                slow: inputs[1],
                iso: inputs[2],
            },
            inputs[3] != 0,
        );
        let assertions = numbers(fields[2]);
        if let Some(line_number) = assertions.first() {
            assert_eq!(
                result,
                Err(p::Error::Asserted(*line_number as u32)),
                "{line}"
            );
        } else {
            result.unwrap();
            assert_eq!(table.regions(), region_rows(fields[3]), "{line}");
            p::split_internal_regions(&mut table).unwrap();
            assert_eq!(table.regions(), region_rows(fields[4]), "{line}");
        }
        count += 1;
    }
    assert_eq!(count, 384);
}

#[test]
#[ignore = "requires original GP106 console region instruction oracle"]
fn compare_original_gp106_console_regions() {
    let mut count = 0;
    for line in fixture("console.txt").lines() {
        let (inputs, expected) = line.split_once(';').unwrap();
        let input = numbers(inputs);
        let mut table = p::RegionTable::<16>::new();
        table
            .push(p::Region {
                limit: 0x17fffffff,
                performance: 6,
                compressed: true,
                iso: true,
                ..p::Region::default()
            })
            .unwrap();
        if input[0] != 0 && input[1] != 0 && input[2] != 0 {
            insert_console_region(
                &mut table,
                vram::Range {
                    start: 0,
                    end: input[0],
                },
            )
            .unwrap();
        }
        assert_eq!(table.regions(), region_rows(expected), "{line}");
        count += 1;
    }
    assert_eq!(count, 20);
}

#[test]
#[ignore = "requires original GP106 heap-size producer oracle"]
fn compare_original_gp106_heap_size_producers() {
    let mut count = 0;
    for line in fixture("heap-sizes.txt").lines() {
        let (input, expected) = line.split_once(';').unwrap();
        let v = numbers(input);
        let sizes = HeapSizes::from_state(v[0] as u32, v[1] != 0, v[2] != 0, v[3] as u32);
        assert_eq!(
            [
                u64::from(sizes.attribute),
                u64::from(sizes.runlists),
                u64::from(sizes.userd),
                sizes.context,
                u64::from(sizes.fault)
            ]
            .as_slice(),
            numbers(expected),
            "{line}"
        );
        count += 1;
    }
    assert_eq!(count, 36);
}

#[test]
#[ignore = "requires original GP106 framebuffer fault-size oracle"]
fn compare_original_gp106_fault_heap_producer() {
    let mut count = 0;
    for line in fixture("fault-heap.txt").lines() {
        let (input, expected) = line.split_once(';').unwrap();
        let v = numbers(input);
        let mut trace = String::new();
        let bytes = read_fault_heap_bytes::<()>(
            |register| {
                trace = format!("r:{register:x}:{:x}", v[3]);
                Ok(v[3] as u32)
            },
            v[0] != 0,
            if v[2] == 3 { 2 } else { 1 },
        )
        .unwrap();
        assert_eq!(u64::from(bytes), v[4], "{line}");
        assert_eq!(trace, expected, "{line}");
        count += 1;
    }
    assert_eq!(count, 128);
}

#[test]
#[ignore = "requires original GP106 GR attribute-size arithmetic oracle"]
fn compare_original_gp106_attribute_producer() {
    let mut count = 0;
    for line in fixture("attribute-heap.txt").lines() {
        let (input, expected) = line.split_once(';').unwrap();
        let v = numbers(input);
        let bytes = attribute_buffer_bytes(AttributeInputs {
            cached_bytes: v[0] as u32,
            reserve_max_tpcs: v[1] != 0,
            max_gpcs: v[2] as u32,
            max_tpcs_per_gpc: v[3] as u32,
            tpc_multiplier: v[4] as u32,
            tpcs: v[5] as u32,
            alternative_entries: v[6] != 0,
            entries: v[7] as u32,
            alternate_entries: v[8] as u32,
            alpha_entries: v[9] as u32,
            extra_page: v[10] != 0,
        });
        assert_eq!(u64::from(bytes), numbers(expected)[0], "{line}");
        count += 1;
    }
    assert_eq!(count, 1152);
}

#[test]
#[ignore = "requires original GP106 protected/console placement oracle"]
fn compare_original_gp106_protected_layout() {
    let mut count = 0;
    for line in fixture("protected-layout.txt").lines() {
        let fields: Vec<_> = line.split(';').collect();
        let v = numbers(fields[0]);
        let before = region_rows(fields[1]);
        let mut table = p::RegionTable::<16>::from_regions(&before).unwrap();
        let layout = prepare_regions(
            Inputs {
                framebuffer_range: 0x6a,
                ltc_count: 6,
                ltc_geometry: 0x401c0002,
                hidden_bytes: 0x20000,
                workaround: false,
                display: None,
                memory_extra: None,
                heap: HeapSizes::from_state(v[0] as u32, v[1] != 0, v[2] != 0, 0),
            },
            &mut table,
        )
        .unwrap();
        let mut actual = layout_values(&layout);
        // The shared native stage's third word is MemoryManager+874, i.e.
        // region[0].performance. Console insertion changes it to 1; it is
        // no longer the hardware LTC count used by the comptag producer.
        assert_eq!(layout.ltc_count, 6);
        actual[2] = u64::from(before[0].performance);
        assert_eq!(actual.as_slice(), numbers(fields[2]), "{line}");
        assert_eq!(table.regions(), region_rows(fields[3]), "{line}");
        for region in &before {
            if region.reserved || region.protected {
                assert!(layout.internal_end <= region.base || region.limit < layout.internal_base);
            }
        }
        count += 1;
    }
    assert_eq!(count, 24);
}

#[test]
#[ignore = "requires the original GP106 placement instruction oracle"]
fn compare_original_gp106_regions_and_heaps() {
    let mut count = 0;
    let mut allocation_cases = 0;
    for line in fixture("placement.txt").lines() {
        let fields: Vec<_> = line.split(';').collect();
        let input = numbers(fields[0]);
        let mut extra_disabled = false;
        let memory_extra = if input[13] != 0 {
            match read_memory_extra::<()>(
                |register| match register {
                    DRAM_CONFIG_0 => Ok(input[15] as u32),
                    DRAM_CONFIG_1 => Ok(input[16] as u32),
                    other => panic!("unexpected DRAM register {other:x}"),
                },
                input[14] as u32,
            )
            .unwrap()
            {
                Ok(extra) => Some(extra),
                Err(status) => {
                    assert_eq!(status, 0x40);
                    extra_disabled = true;
                    None
                }
            }
        } else {
            None
        };
        let hidden_bytes = hidden_aperture_bytes::<()>(
            |register| {
                assert_eq!(register, FAULT_BUFFER_ENTRIES);
                Ok(input[4] as u32)
            },
            HiddenConfig::PHYSICAL,
        )
        .unwrap();
        let mut table = p::RegionTable::<4>::new();
        let layout = prepare(
            Inputs {
                framebuffer_range: input[0] as u32,
                ltc_count: input[1] as u32,
                ltc_geometry: input[2] as u32,
                workaround: input[3] != 0,
                display: (input[10] != 0).then_some(DisplayReservation {
                    instance_bytes: input[11] as u32,
                    heads: input[12] as u32,
                }),
                memory_extra,
                hidden_bytes,
                heap: HeapSizes {
                    attribute: input[5] as u32,
                    runlists: input[6] as u32,
                    userd: input[7] as u32,
                    context: input[8],
                    fault: input[9] as u32,
                },
            },
            &mut table,
        )
        .unwrap();
        let actual = layout_values(&layout);
        assert_eq!(actual.as_slice(), numbers(fields[1]), "{line}");
        let expected: Vec<Vec<u64>> = fields[2]
            .split_whitespace()
            .map(|row| numbers(&row.replace(',', " ")))
            .collect();
        let actual: Vec<_> = table
            .regions()
            .iter()
            .map(|r| {
                [
                    r.base,
                    r.limit,
                    r.reserved_bytes,
                    u64::from(r.reserved),
                    u64::from(r.performance),
                    u64::from(r.compressed),
                    u64::from(r.iso),
                    u64::from(r.protected),
                    u64::from(r.internal_heap),
                    u64::from(r.lost_on_suspend),
                ]
                .to_vec()
            })
            .collect();
        assert_eq!(actual, expected, "{line}");
        let descriptor = [
            layout.display_instance.map_or(0, |r| r.start),
            layout.display_instance.map_or(0, |r| r.end - r.start),
            u64::from(extra_disabled),
        ];
        assert_eq!(descriptor.as_slice(), numbers(fields[3]), "{line}");
        if !fields[4].is_empty() {
            let mut heap = layout.internal_heap::<16>().unwrap();
            let mut held = Vec::new();
            for operation in fields[4].split_whitespace() {
                let words: Vec<_> = operation.split(':').collect();
                let hex = |word| u64::from_str_radix(word, 16).unwrap();
                match words[0] {
                    "s" => {
                        let address = heap
                            .allocate(layout.comptag.unwrap().request)
                            .unwrap()
                            .address;
                        assert_eq!(address, hex(words[1]), "{line}");
                    }
                    "a" => {
                        let actual = heap.allocate(p::Request {
                            size: hex(words[1]),
                            alignment: hex(words[2]),
                            small_pages: words[3] != "0",
                        });
                        let allocation = if let Some(failure) = words[4].strip_prefix('x') {
                            let (status, assertions) =
                                failure.split_once('@').unwrap_or((failure, ""));
                            let expected = match hex(status) {
                                0 if !assertions.is_empty() => {
                                    let first = assertions.split(',').next().unwrap();
                                    p::Error::Asserted(hex(first) as u32)
                                }
                                0 => panic!("oracle failure lacks a status or assertion: {line}"),
                                // NV_ERR_NO_MEMORY from the original framebuffer heap.
                                0x51 => p::Error::NoSpace,
                                status => p::Error::Status(status as u32),
                            };
                            assert_eq!(actual, Err(expected), "{line}");
                            None
                        } else {
                            let found = actual.unwrap();
                            assert_eq!(found.address, hex(words[4]), "{line}");
                            assert!(found.address >= layout.internal_base);
                            assert!(found.address + found.bytes <= layout.internal_end);
                            Some(found)
                        };
                        held.push(allocation);
                    }
                    "f" => heap
                        .release(held[hex(words[1]) as usize].take().unwrap())
                        .unwrap(),
                    other => panic!("unknown allocation operation {other}"),
                }
            }
            allocation_cases += 1;
        }
        count += 1;
    }
    assert_eq!(count, 1296);
    assert_eq!(allocation_cases, 18);
}

#[test]
#[ignore = "requires the original GP106 BAR2 instruction oracle"]
fn compare_original_gp106_hidden_range() {
    let mut count = 0;
    for line in fixture("hidden.txt").lines() {
        let (inputs, expected) = line.split_once(';').unwrap();
        let input = numbers(inputs);
        let mut trace = String::new();
        let result = hidden_aperture_bytes::<()>(
            |register| {
                trace = format!("r:{register:x}:{:x}", input[3]);
                Ok(input[3] as u32)
            },
            HiddenConfig {
                gpu_e00: input[0] != 0,
                gpu_e01: input[1] != 0,
                gpu_4de7: input[2] != 0,
            },
        )
        .unwrap();
        assert_eq!(u64::from(result), input[4], "{line}");
        assert_eq!(trace, expected, "{line}");
        count += 1;
    }
    assert_eq!(count, 64);
}

#[test]
#[ignore = "requires the original GP106 DRAM reservation instruction oracle"]
fn compare_original_gp106_dram_extra() {
    let mut count = 0;
    for line in fixture("dram-extra.txt").lines() {
        let (inputs, expected) = line.split_once(';').unwrap();
        let input = numbers(inputs);
        let mut trace = Vec::new();
        let result = read_memory_extra::<()>(
            |register| {
                let value = match register {
                    DRAM_CONFIG_0 => input[0],
                    DRAM_CONFIG_1 => input[1],
                    other => panic!("unexpected DRAM register {other:x}"),
                };
                trace.push(format!("r:{register:x}:{value:x}"));
                Ok(value as u32)
            },
            input[2] as u32,
        )
        .unwrap();
        let actual = match result {
            Ok(extra) => [
                0,
                u64::from(extra.bytes),
                u64::from(extra.alignment_value),
                0,
            ],
            Err(status) => [u64::from(status), 0xcccccccc, 0xcccccccc, 1],
        };
        assert_eq!(actual.as_slice(), &input[3..], "{line}");
        assert_eq!(trace.join(" "), expected, "{line}");
        count += 1;
    }
    assert_eq!(count, 384);
}

#[test]
fn six_gib_layout_separates_user_internal_and_reserved_allocations() {
    let mut table = p::RegionTable::<4>::new();
    let layout = prepare(
        Inputs {
            framebuffer_range: 0x6a,
            ltc_count: 6,
            ltc_geometry: 0x401c0002,
            hidden_bytes: 0x20000,
            workaround: false,
            display: None,
            memory_extra: None,
            heap: HeapSizes {
                attribute: 0,
                runlists: 0,
                userd: 0,
                context: 0,
                fault: 0,
            },
        },
        &mut table,
    )
    .unwrap();
    // Synthetic GP106 original-instruction case, not physical GPU evidence.
    assert_eq!(layout.usable, 6 << 30);
    assert_eq!(layout.reserved_base, 0x17ffe0000);
    assert_eq!(layout.comptag.unwrap().request.alignment, 0x30000);
    let [user, internal, reserved] = table.regions() else {
        panic!("region partition")
    };
    assert_eq!((user.base, user.limit + 1), (0, layout.internal_base));
    assert_eq!(
        (internal.base, internal.limit + 1),
        (layout.internal_base, layout.internal_end)
    );
    assert_eq!(internal.limit + 1, reserved.base);
    assert_eq!(reserved.limit + 1, layout.usable);
    assert!(!user.internal_heap && internal.internal_heap && reserved.reserved);
    let mut heap = layout.internal_heap::<4>().unwrap();
    let whole = heap
        .allocate(p::Request {
            size: layout.internal_end - layout.internal_base,
            alignment: 0x1000,
            small_pages: true,
        })
        .unwrap();
    assert_eq!(whole.address, internal.base);
    assert_eq!(
        heap.allocate(p::Request {
            size: 0x1000,
            alignment: 0x1000,
            small_pages: true,
        }),
        Err(p::Error::NoSpace)
    );
    heap.release(whole).unwrap();
    assert_eq!(heap.free_ranges(), &[(internal.base, internal.limit + 1)]);
}
