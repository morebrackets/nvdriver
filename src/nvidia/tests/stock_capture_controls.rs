//! Offline cross-check of the RM controls the stock 620.73.04 driver actually served
//! (captures/golden/controls.tsv, recorded by tools/ioctl_capture) against our tables.
//!
//! For every control that succeeded on the stock driver: the command must be a known
//! export and the parameter size the stock userspace sent must equal our table size.
//! Deviations are listed in captures/golden/known-gaps.tsv, so the test fails both on
//! a new deviation and on a listed one that no longer exists (shrink the list).
use nv_rs_core::rmapi::server::{control_info, control_size_matches};
use std::collections::BTreeSet;
use std::fs;

fn rows(name: &str) -> Vec<Vec<String>> {
    let path = format!(
        "{}/../../captures/golden/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()
}

#[test]
fn stock_controls_are_known_with_matching_sizes() {
    let known: BTreeSet<String> = rows("known-gaps.tsv")
        .into_iter()
        .map(|r| r[0].clone())
        .collect();
    let mut found = BTreeSet::new();
    for r in rows("controls.tsv") {
        if hex(&r[2]) != 0 {
            continue;
        }
        let (cmd, size): (u32, u32) = (hex(&r[0]), r[1].parse().unwrap());
        let problem = if control_size_matches(cmd, size) {
            None
        } else {
            match control_info(cmd) {
                None => Some(format!("unknown control {cmd:#x}")),
                Some(m) => Some(format!(
                    "control {cmd:#x} stock size {size}, table size {}",
                    m.param_size
                )),
            }
        };
        if let Some(problem) = problem {
            found.insert(format!("{cmd:#x}"));
            eprintln!("{problem}");
        }
    }
    let new: Vec<_> = found.difference(&known).collect();
    let stale: Vec<_> = known.difference(&found).collect();
    assert!(
        new.is_empty(),
        "new deviations from the stock transcript: {new:?}"
    );
    assert!(
        stale.is_empty(),
        "known-gaps.tsv lists fixed entries, remove them: {stale:?}"
    );
}

#[test]
fn ga107m_rtx3050_580_additional_controls_match_sizes() {
    // Observed status=0 controls from stock 580.178.04 on GA107M (RTX 3050 Mobile, 10de:25a2)
    // across nvidia-smi -L, nvidia-smi, and cuda_basic.py that are not in the AD107 620.73.04 set.
    for (cmd, size) in [
        (0x0000_0101u32, 40u32),
        (0x2080_0102, 564),
        (0x2080_0110, 132),
        (0x2080_018e, 14408),
        (0x2080_121b, 9240),
        (0x2080_1802, 16),
        (0x2080_3002, 13344),
        (0x2080_852e, 528),
        (0x2080_a612, 11680),
        (0x2080_a618, 8620),
        (0x2081_0108, 992),
    ] {
        assert!(
            control_size_matches(cmd, size),
            "GA107M 580.178.04 control {cmd:#010x} (size {size}) missing or mismatched: {:?}",
            control_info(cmd)
        );
    }
}
