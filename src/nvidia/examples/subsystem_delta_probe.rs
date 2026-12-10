use nv_rs_core::{
    gpu::{
        chip_arch::ArchFamily, gsp_boot::GspFirmwareChipFamily as F, gsp_image::*,
        gsp_rpc::GspAbiVersion as A,
    },
    mmu::vram::read_vram_bytes_for_family,
    uvm::interface_abi::arch_uvm_classes_for_chip,
};
fn main() {
    for f in [
        F::Null,
        F::Tu10x,
        F::Tu11x,
        F::Ga100,
        F::Ga10x,
        F::Ad10x,
        F::Gh100,
        F::Gb10x,
        F::Gb20x,
        F::Gb10y,
        F::Gb20y,
    ] {
        for a in [A::R580, A::R620] {
            println!(
                "{f:?}/{a:?} {:?} {:?}",
                firmware_filename_for_abi(f, a),
                firmware_filename_cstr_for_abi(f, a)
            );
        }
        for r in [
            GspFwRelease::V580_178_04,
            GspFwRelease::V580_196_07,
            GspFwRelease::V620_70_06,
            GspFwRelease::V620_73_04,
            GspFwRelease::V620_85_02,
        ] {
            println!(
                "{f:?}/{r:?} {:?} {:?} {:?}",
                firmware_filename_for_release(f, r),
                firmware_filename_cstr_for_release(f, r),
                ucodes_filename_cstr_for_release(f, r)
            );
        }
    }
    for f in [
        ArchFamily::Maxwell1,
        ArchFamily::Maxwell2,
        ArchFamily::Pascal,
        ArchFamily::Volta,
        ArchFamily::Turing,
        ArchFamily::Ampere,
        ArchFamily::Ada,
        ArchFamily::Hopper,
        ArchFamily::Blackwell1,
        ArchFamily::Blackwell2,
        ArchFamily::Rubin,
    ] {
        for a in 0..64u32 {
            for i in 0..16u32 {
                println!(
                    "{f:?}/{a}/{i} {:?}",
                    arch_uvm_classes_for_chip(f, a << 4, i)
                );
            }
        }
        for raw in [
            None,
            Some(0),
            Some(u32::MAX),
            Some(0x1700_0000),
            Some(0x20581386),
            Some(4096),
            Some(0xbad0_0000),
            Some(0x209),
        ] {
            for fallback in [None, Some(0x209), Some(0x1700_0000)] {
                let mut reads = Vec::new();
                let result = read_vram_bytes_for_family(f, |r| {
                    reads.push(r);
                    if r == 0xa00 || r == 0x100ce0 {
                        fallback
                    } else {
                        raw
                    }
                });
                println!("{f:?}/{raw:?}/{fallback:?} {result:?} {reads:?}");
            }
        }
    }
}
