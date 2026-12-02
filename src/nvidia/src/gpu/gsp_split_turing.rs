//! Turing (TU10x / TU11x) values of the kernel side of a GPU run by GSP-RM where they differ from the RTX 3090 the
//! split-RM path (`kernel/ga10x*.rs`) was written against. Mirrors NVIDIA's open 580.178.04 RM:
//!
//!  - the engines the kernel side exposes (`kceUpdateClassDB_KERNEL`, `kernel_ce.c:618-657`: the copy engines GSP-RM
//!    reports stubbed leave the class DB; `gpuUpdateEngineTable_IMPL`, `gpu.c:4891`: an engine without a class is
//!    not listed). A TU116 has five copy engines (COPY0..COPY4, `gpuGetEngClassDescriptorList_TU116`:
//!    `TURING_DMA_COPY_A` on CE0..CE4) and no SEC2 class.

/// `NV2080_ENGINE_TYPE_SEC2`.
const ENGINE_SEC2: u32 = 0x26;
/// `NV2080_ENGINE_TYPE_COPY0` and the copy engines of `NV2080_ENGINE_TYPE_COPY_SIZE`.
const ENGINE_COPY0: u32 = 9;
const ENGINE_COPIES: u32 = 10;

/// Whether the kernel side exposes engine `t` (`NV2080_ENGINE_TYPE`) of a TU1xx: in `GspStaticConfigInfo.engineCaps`,
/// not SEC2 (no class on a TU1xx), and not a copy engine in `NV2080_CTRL_CE_UPDATE_CLASS_DB_PARAMS.stubbedCeMask`.
pub const fn engine_exposed(caps: &[u32; 3], stubbed_ce_mask: u32, t: u32) -> bool {
    if t >= 96 || t == ENGINE_SEC2 {
        return false;
    }
    if t >= ENGINE_COPY0
        && t < ENGINE_COPY0 + ENGINE_COPIES
        && stubbed_ce_mask >> (t - ENGINE_COPY0) & 1 != 0
    {
        return false;
    }
    caps[(t / 32) as usize] >> (t % 32) & 1 != 0
}

/// `stubbedCeMask` with the copy engines of `engineCaps` that GSP-RM's device info table gave no runlist added
/// (`runlist_valid`: bit t for `RM_ENGINE_TYPE` t, COPY0..9 = 9..18 as `NV2080_ENGINE_TYPE`): a channel on such an
/// engine has no work-submit token (`kfifoGenerateWorkSubmitToken_TU102`, `kernel_fifo_tu102.c:108-113`: a channel
/// without a runlist is NV_ERR_INVALID_STATE), so the engine is not offered to clients.
pub const fn stubbed_without_runlist(
    stubbed_ce_mask: u32,
    caps: &[u32; 3],
    runlist_valid: u64,
) -> u32 {
    let mut mask = stubbed_ce_mask;
    let mut i = 0;
    while i < ENGINE_COPIES {
        let t = ENGINE_COPY0 + i;
        if caps[0] >> t & 1 != 0 && runlist_valid >> t & 1 == 0 {
            mask |= 1 << i;
        }
        i += 1;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposed_engines_of_the_gtx_1660_super() {
        // engineCaps[0] of the card as GSP-RM 580.178.04 reported it: GR0, COPY0..4, NVDEC0, NVENC0
        let caps = [0x0808_3e02u32, 0, 0];
        for t in [1u32, 9, 10, 11, 12, 13, 0x13, 0x1b] {
            assert!(engine_exposed(&caps, 0, t), "{t:#x}");
        }
        for t in [0u32, 2, 14, 0x26, 0x33, 95, 96, 200] {
            assert!(!engine_exposed(&caps, 0, t), "{t:#x}");
        }
        // COPY0, COPY1 and COPY4 stubbed: only COPY2 and COPY3 stay
        let stubbed = 0b1_0011;
        assert!(!engine_exposed(&caps, stubbed, 9));
        assert!(!engine_exposed(&caps, stubbed, 10));
        assert!(engine_exposed(&caps, stubbed, 11));
        assert!(engine_exposed(&caps, stubbed, 12));
        assert!(!engine_exposed(&caps, stubbed, 13));
        assert!(engine_exposed(&caps, stubbed, 1));
        // SEC2 in the caps is still not exposed
        assert!(!engine_exposed(&[0, 1 << 6, 0], 0, 0x26));
    }

    #[test]
    fn copy_engines_without_a_runlist_are_not_exposed() {
        let caps = [0x0808_3e02u32, 0, 0];
        // every copy engine of the caps has a runlist: nothing added
        assert_eq!(stubbed_without_runlist(0, &caps, 0x3e02), 0);
        assert_eq!(stubbed_without_runlist(0b1_0000, &caps, 0x3e02), 0b1_0000);
        // only GR0, COPY2 and COPY3 with a runlist: COPY0, COPY1 and COPY4 go
        let m = stubbed_without_runlist(0, &caps, 1 << 1 | 1 << 11 | 1 << 12);
        assert_eq!(m, 0b1_0011);
        assert!(!engine_exposed(&caps, m, 9));
        assert!(engine_exposed(&caps, m, 11));
        assert!(engine_exposed(&caps, m, 1));
        // an engine that is not in the caps is not marked
        assert_eq!(
            stubbed_without_runlist(0, &[0x0000_0e02, 0, 0], 1 << 1),
            0b111
        );
    }
}
