//! GSP-RM boot ucode: the RISC-V bootloader image and its `RM_RISCV_UCODE_DESC`.
//!
//! 580.178.04 does not take this from `gsp_tu10x.bin`. `kgspPrepareBootBinaryImage`
//! copies a separate bindata resource (`kgspGetBinArchiveGspRmBoot_*`,
//! `g_gsprm_tu1xx_riscv_image.bin`) into its own sysmem buffer and hands
//! `pGspRmBootUcodeMemdesc` to `sysmemAddrOfBootloader`, with the code, data and
//! manifest offsets taken from `RM_RISCV_UCODE_DESC`.
//!
//! The Turing image below was extracted from that resource at tag 580.178.04
//! (MIT, `Copyright (c) 2016-2022 NVIDIA CORPORATION & AFFILIATES`): the generated
//! `g_bindata_kgspGetBinArchiveGspRmBoot_TU102.c` stores 4096 bytes of ucode
//! deflate-compressed, and the matching descriptor reports version 4 with
//! `monitorCodeOffset`, `monitorDataOffset` and `manifestOffset` all zero. The
//! copyright and permission notice that must accompany this image is kept with it in
//! `licenses/gsp-rm-boot-tu10x-mit.txt`.
//!
//! Per-family images differ (GA102 is 24576 bytes, GH100 and GB10x are larger still),
//! so only the families whose image is present here are accepted.

use crate::gpu::gsp_boot::GspFirmwareChipFamily;
use crate::gpu::gsp_image::GspFwRelease;

/// One bootloader ucode image plus the descriptor fields the WPR metadata needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspBootUcode {
    pub image: &'static [u8],
    /// `RM_RISCV_UCODE_DESC.monitorCodeOffset` -> `GspFwWprMeta.bootloader_code_offset`.
    pub code_offset: u32,
    /// `RM_RISCV_UCODE_DESC.monitorDataOffset` -> `GspFwWprMeta.bootloader_data_offset`.
    pub data_offset: u32,
    /// `RM_RISCV_UCODE_DESC.manifestOffset` -> `GspFwWprMeta.bootloader_manifest_offset`.
    pub manifest_offset: u32,
    /// `RM_RISCV_UCODE_DESC.version`.
    pub version: u32,
}

const TU10X: GspBootUcode = GspBootUcode {
    image: include_bytes!("ucode/gsp_rm_boot_tu10x.bin"),
    code_offset: 0,
    data_offset: 0,
    manifest_offset: 0,
    version: 4,
};

/// GA102..GA107: `g_bindata_kgspGetBinArchiveGspRmBoot_GA102.c` at tag 580.178.04 (MIT, the notice in
/// `licenses/gsp-rm-boot-ga102-mit.txt`), 24576 bytes; `RM_RISCV_UCODE_DESC` version 5 with the monitor code at
/// 0x1800, its data at 0x800 and the manifest at 0. Booted through Booter Load on SEC2 (`kernel/ga10x_gsp.rs`).
const GA10X: GspBootUcode = GspBootUcode {
    image: include_bytes!("ucode/gsp_rm_boot_ga102.bin"),
    code_offset: 0x1800,
    data_offset: 0x800,
    manifest_offset: 0,
    version: 5,
};

/// GA102 Booter Load / Unload (SEC2 heavy-secure ucode), as `nvfw_bin_hdr` + `nvfw_hs_header_v2` +
/// `nvfw_hs_load_header_v2` with the production signatures: `g_bindata_kgspGetBinArchiveBooter{Load,Unload}Ucode_GA102.c`
/// at tag 580.178.04 (MIT, `licenses/gsp-rm-boot-ga102-mit.txt`), in the layout nouveau and linux-firmware use.
/// Parsed by `ga10x_gsp::parse_booter`.
pub const BOOTER_LOAD_GA102: &[u8] = include_bytes!("ucode/booter_load_ga102.bin");
pub const BOOTER_UNLOAD_GA102: &[u8] = include_bytes!("ucode/booter_unload_ga102.bin");

/// Turing Booter Load / Unload in the same layout, rebuilt by `tools/extract_gsp_bindata.py` from
/// `g_bindata_kgspGetBinArchiveBooter{Load,Unload}Ucode_{TU102,TU116}.c` at tag 580.178.04 (MIT, the notice in
/// `licenses/gsp-booter-tu10x-mit.txt`). `kgspGetBinArchiveBooterLoadUcode_HAL` picks TU102 for TU102/TU104/TU106 and
/// TU116 for TU116/TU117 (`g_kernel_gsp_nvoc.c`).
pub const BOOTER_LOAD_TU102: &[u8] = include_bytes!("ucode/booter_load_tu102.bin");
pub const BOOTER_UNLOAD_TU102: &[u8] = include_bytes!("ucode/booter_unload_tu102.bin");
pub const BOOTER_LOAD_TU116: &[u8] = include_bytes!("ucode/booter_load_tu116.bin");
pub const BOOTER_UNLOAD_TU116: &[u8] = include_bytes!("ucode/booter_unload_tu116.bin");

/// The generic falcon bootloader (`ksec2GetBinArchiveBlUcode_TU102`, `g_sec2_bl_gp10x.h`) that loads a FWSEC with a
/// `FALCON_UCODE_DESC_V2` on the GSP falcon (`s_prepareHsFalconWithLoader`, `kernel_gsp_falcon_tu102.c`). Its
/// `RM_FLCN_BL_DESC`: `blStartTag` 0xfd, `blDmemDescLoadOff` 0, code at 0 of size 0x200.
pub const FALCON_BL_TU102: &[u8] = include_bytes!("ucode/falcon_bl_tu102.bin");
pub const FALCON_BL_START_TAG: u32 = 0xfd;
pub const FALCON_BL_CODE_SIZE: u32 = 0x200;

/// The Booters of tag 580.196.07 (`tools/extract_gsp_bindata.py --release 580.196.07`; the notices in
/// `licenses/gsp-rm-boot-ga102-mit.txt` and `licenses/gsp-booter-tu10x-mit.txt`): new ucode for every family, same
/// layout. The bootloaders of 580.196.07 are byte-identical to 580.178.04's.
const BOOTERS_580_196: [(&[u8], &[u8]); 3] = [
    (
        include_bytes!("ucode/580.196.07/booter_load_tu102.bin"),
        include_bytes!("ucode/580.196.07/booter_unload_tu102.bin"),
    ),
    (
        include_bytes!("ucode/580.196.07/booter_load_tu116.bin"),
        include_bytes!("ucode/580.196.07/booter_unload_tu116.bin"),
    ),
    (
        include_bytes!("ucode/580.196.07/booter_load_ga102.bin"),
        include_bytes!("ucode/580.196.07/booter_unload_ga102.bin"),
    ),
];

/// Booter Load and Unload for a firmware family and GSP-RM release, or `None` when none is bundled.
pub const fn booters_for(
    family: GspFirmwareChipFamily,
    release: GspFwRelease,
) -> Option<(&'static [u8], &'static [u8])> {
    let i = match family {
        GspFirmwareChipFamily::Tu10x => 0,
        GspFirmwareChipFamily::Tu11x => 1,
        GspFirmwareChipFamily::Ga10x => 2,
        _ => return None,
    };
    match release {
        GspFwRelease::V580_178_04 => Some(
            [
                (BOOTER_LOAD_TU102, BOOTER_UNLOAD_TU102),
                (BOOTER_LOAD_TU116, BOOTER_UNLOAD_TU116),
                (BOOTER_LOAD_GA102, BOOTER_UNLOAD_GA102),
            ][i],
        ),
        GspFwRelease::V580_196_07 => Some(BOOTERS_580_196[i]),
        _ => None,
    }
}

/// Returns the bootloader ucode for a firmware family, or `None` when this tree does
/// not carry an embedded image for that family (use [`bootloader_firmware_name`] to load
/// via `request_firmware` from `/lib/firmware/nvidia/`).
pub const fn bootloader_for(family: GspFirmwareChipFamily) -> Option<GspBootUcode> {
    match family {
        GspFirmwareChipFamily::Tu10x | GspFirmwareChipFamily::Tu11x => Some(TU10X),
        GspFirmwareChipFamily::Ga10x => Some(GA10X),
        _ => None,
    }
}

/// Firmware filename for external `request_firmware` loading of `gsp_rm_boot` across all
/// GSP-RM generations (`TU10x`/`TU11x`, `GA100`, `GA10x`, `AD10x`, `GH100`, `GB10x`/`GB20x`).
pub const fn bootloader_firmware_name(family: GspFirmwareChipFamily) -> &'static str {
    match family {
        GspFirmwareChipFamily::Tu10x | GspFirmwareChipFamily::Tu11x => {
            "nvidia/tu102/gsp/bootloader-580.bin"
        }
        GspFirmwareChipFamily::Ga100 => "nvidia/ga100/gsp/bootloader-580.bin",
        GspFirmwareChipFamily::Ga10x => "nvidia/ga102/gsp/bootloader-580.bin",
        GspFirmwareChipFamily::Ad10x => "nvidia/ad102/gsp/bootloader-580.bin",
        GspFirmwareChipFamily::Gh100 => "nvidia/gh100/gsp/bootloader-580.bin",
        GspFirmwareChipFamily::Gb10x | GspFirmwareChipFamily::Gb10y => {
            "nvidia/gb100/gsp/bootloader-580.bin"
        }
        GspFirmwareChipFamily::Gb20x | GspFirmwareChipFamily::Gb20y => {
            "nvidia/gb202/gsp/bootloader-580.bin"
        }
        GspFirmwareChipFamily::Null => "",
    }
}

/// Firmware filename pair `(booter_load, booter_unload)` for SEC2 HS Booter Load/Unload
/// across all GSP-RM generations.
pub const fn booter_firmware_names(
    family: GspFirmwareChipFamily,
) -> Option<(&'static str, &'static str)> {
    match family {
        GspFirmwareChipFamily::Tu10x => Some((
            "nvidia/tu102/gsp/booter_load-580.bin",
            "nvidia/tu102/gsp/booter_unload-580.bin",
        )),
        GspFirmwareChipFamily::Tu11x => Some((
            "nvidia/tu116/gsp/booter_load-580.bin",
            "nvidia/tu116/gsp/booter_unload-580.bin",
        )),
        GspFirmwareChipFamily::Ga100 => Some((
            "nvidia/ga100/gsp/booter_load-580.bin",
            "nvidia/ga100/gsp/booter_unload-580.bin",
        )),
        GspFirmwareChipFamily::Ga10x => Some((
            "nvidia/ga102/gsp/booter_load-580.bin",
            "nvidia/ga102/gsp/booter_unload-580.bin",
        )),
        GspFirmwareChipFamily::Ad10x => Some((
            "nvidia/ad102/gsp/booter_load-580.bin",
            "nvidia/ad102/gsp/booter_unload-580.bin",
        )),
        // GH100 / GB10x / GB20x boot GSP directly via FMC (no SEC2 Booter Load).
        GspFirmwareChipFamily::Gh100
        | GspFirmwareChipFamily::Gb10x
        | GspFirmwareChipFamily::Gb10y
        | GspFirmwareChipFamily::Gb20x
        | GspFirmwareChipFamily::Gb20y
        | GspFirmwareChipFamily::Null => None,
    }
}

/// Firmware filename for cold-boot AD10x SEC2 Scrubber ucode (`SecurescrubUcode_AD10X`),
/// matching standard `linux-firmware` placement under `nvidia/ad102/gsp/`.
pub const fn scrubber_firmware_name(family: GspFirmwareChipFamily) -> Option<&'static str> {
    match family {
        GspFirmwareChipFamily::Ad10x => Some("nvidia/ad102/gsp/scrubber-580.bin"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turing_bootloader_matches_580_bindata() {
        let u = bootloader_for(GspFirmwareChipFamily::Tu10x).unwrap();
        assert_eq!(u.image.len(), 4096);
        assert_eq!(u.version, 4);
        assert_eq!((u.code_offset, u.data_offset, u.manifest_offset), (0, 0, 0));
        // First bytes of the decoded `g_gsprm_tu10x_riscv_image.bin`.
        assert_eq!(
            &u.image[..8],
            &[0x1b, 0x01, 0x10, 0x00, 0x13, 0x11, 0x01, 0x02]
        );
        assert_eq!(u, bootloader_for(GspFirmwareChipFamily::Tu11x).unwrap());
    }

    #[test]
    fn ga102_bootloader_matches_580_bindata() {
        let u = bootloader_for(GspFirmwareChipFamily::Ga10x).unwrap();
        assert_eq!(u.image.len(), 24576);
        assert_eq!(
            (u.version, u.code_offset, u.data_offset, u.manifest_offset),
            (5, 0x1800, 0x800, 0)
        );
    }

    #[test]
    fn turing_booters_follow_the_chip_hal() {
        use GspFirmwareChipFamily::*;
        let v = GspFwRelease::V580_178_04;
        let (l, u) = booters_for(Tu10x, v).unwrap();
        assert_eq!((l.len(), u.len()), (59272, 39304));
        let (l, u) = booters_for(Tu11x, v).unwrap();
        assert_eq!((l.len(), u.len()), (59016, 39048));
        assert_eq!(FALCON_BL_TU102.len(), 768);
        assert!(booters_for(Ga100, v).is_none());
    }

    #[test]
    fn booters_follow_the_gsp_release() {
        use GspFirmwareChipFamily::*;
        let n = GspFwRelease::V580_196_07;
        for (f, load, unload) in [
            (Tu10x, 59784, 40328),
            (Tu11x, 59784, 40328),
            (Ga10x, 61816, 42616),
        ] {
            let (l, u) = booters_for(f, n).unwrap();
            assert_eq!((l.len(), u.len()), (load, unload), "{f:?}");
            let (ol, _) = booters_for(f, GspFwRelease::V580_178_04).unwrap();
            assert_ne!(l, ol, "{f:?}");
        }
        assert!(booters_for(Tu10x, GspFwRelease::V620_73_04).is_none());
    }

    #[test]
    fn families_without_a_bundled_image_are_reported_unsupported() {
        for f in [
            GspFirmwareChipFamily::Ga100,
            GspFirmwareChipFamily::Ad10x,
            GspFirmwareChipFamily::Gh100,
            GspFirmwareChipFamily::Gb10x,
            GspFirmwareChipFamily::Gb20x,
            GspFirmwareChipFamily::Null,
        ] {
            assert!(bootloader_for(f).is_none());
        }
    }
}
