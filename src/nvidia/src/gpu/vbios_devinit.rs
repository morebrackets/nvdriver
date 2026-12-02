//! GV100 Cold-POST / VBIOS Devinit on PMU (`_nv031121rm`, `_nv037435rm`,
//! `_nv000287rm`, `_nv000288rm`, `_nv000286rm`).
//!
//! When a Tesla V100 is cold-reset (for example via PCIe FLR on VFIO attach),
//! bit 1 of `NV_PGC6_SCI_SW_INTR0_STATUS_CURR` (`0x2240c`) is clear and
//! HBM2/LTC/CE are un-posted (`0x100ce0 == 0`, `0x104028 == 0xbadf3000`).
//! Stock 580.178.04 parses the VBIOS BIT Falcon Data Table (`app_id = 4`,
//! `target_id = 1`, PMU), packs the signed Devinit HS IMEM + DMEM/tables/scripts
//! into two <64 KiB DMA buffers, and runs them on the PMU Falcon via
//! `_nv052043rm` (`acr_unload::launch_hs`, `image_type = 0xb`).
use super::registers::RegisterIo;
use nv_rs_abi::NvStatus;

/// Register polled by `_nv031121rm(gpu, 2)`: bit 1 (`0x2`) = `DEVINIT_COMPLETED`.
pub const REG_DEVINIT_COMPLETED: u32 = 0x2_240c;
pub const DEVINIT_COMPLETED_BIT: u32 = 1 << 1;
/// Image type passed to `_nv052043rm` by `_nv000286rm`.
pub const PMU_IMAGE_TYPE_DEVINIT: u32 = 0xb;
/// Maximum DMA buffer size checked by `_nv000288rm` (`< 0x10000`).
pub const MAX_DEVINIT_DMA_BYTES: usize = 0x10000;
/// Minimum PROM prefix covering image 0 + UEFI image 1 + image 2 Devinit ucode.
pub const GV100_DEVINIT_PROM_BYTES: usize = 0x4_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    NoBitHeader,
    NoFalconDataToken,
    NoPmuLookupTable,
    NoDevinitEntry,
    BadUcodeDesc,
    NoAppInterface,
    NoDevinitInterface,
    BufferTooSmall,
    OversizedImage,
}

/// Parsed GV100 VBIOS Devinit HS ucode + tables + scripts (`_nv000287rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevinitImage {
    /// Physical offset in the raw PROM image where `FALCON_UCODE_DESC_V1` payload begins.
    pub ucode_rom_offset: usize,
    pub imem_phys_base: u32,
    pub imem_load_size: u32,
    pub imem_virt_base: u32,
    pub imem_sec_base: u32,
    pub imem_sec_size: u32,
    pub dmem_offset: u32,
    pub dmem_phys_base: u32,
    pub dmem_load_size: u32,
    /// Optional DMEM offset of `DEVINIT_ENGINE_BOOT_STATUS` (`app_id == 3`).
    pub boot_status_dmem_off: Option<u32>,
    /// DMEM destination and physical ROM offset/size of Devinit tables.
    pub tables_dmem_off: u32,
    pub tables_rom_off: usize,
    pub tables_size: u32,
    /// DMEM destination and physical ROM offset/size of Devinit scripts.
    pub scripts_dmem_off: u32,
    pub scripts_rom_off: usize,
    pub scripts_size: u32,
}

/// Sizes and descriptor metadata produced by `_nv000288rm` for `_nv000286rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedDevinit {
    pub code_buf_size: u32,
    pub data_buf_size: u32,
    pub non_sec_code_off: u32,
    pub non_sec_code_size: u32,
    pub sec_code_off: u32,
    pub sec_code_size: u32,
}

/// `_nv031121rm(gpu, 2)`: returns `true` if Devinit POST has already completed.
pub fn is_gpu_posted<I: RegisterIo>(io: &mut I) -> Result<bool, NvStatus> {
    Ok(io.read32(REG_DEVINIT_COMPLETED)? & DEVINIT_COMPLETED_BIT != 0)
}

fn rd16(b: &[u8], off: usize) -> Result<u16, Error> {
    let s = b.get(off..off + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn rd32(b: &[u8], off: usize) -> Result<u32, Error> {
    let s = b.get(off..off + 4).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Computes `(image0_len, uefi_skip)` from PCI expansion ROM headers (`_nv059989rm`).
/// Logical offsets `< image0_len` live in image 0; logical offsets `>= image0_len`
/// live in the NVIDIA firmware image after any UEFI (`code_type == 3`) image.
fn expansion_rom_map(rom: &[u8]) -> (usize, usize) {
    let mut off = 0usize;
    let mut img0_len = 0usize;
    let mut uefi_skip = 0usize;
    let mut idx = 0usize;
    while off + 0x1a <= rom.len() && rom[off] == 0x55 && rom[off + 1] == 0xaa {
        let pcir_rel = match rd16(rom, off + 0x18) {
            Ok(v) => v as usize,
            Err(_) => break,
        };
        let pcir = off + pcir_rel;
        if pcir + 0x16 > rom.len() || &rom[pcir..pcir + 4] != b"PCIR" {
            break;
        }
        let img_len = match rd16(rom, pcir + 0x10) {
            Ok(v) => (v as usize) * 512,
            Err(_) => break,
        };
        let ctype = rom[pcir + 0x14];
        let ind = rom[pcir + 0x15];
        if idx == 0 {
            img0_len = img_len;
        } else if ctype == 3 {
            uefi_skip += img_len;
        }
        if img_len == 0 || (ind & 0x80) != 0 {
            break;
        }
        off = off.saturating_add(img_len);
        idx += 1;
    }
    (img0_len, uefi_skip)
}

fn logical_to_rom(logical: usize, img0_len: usize, uefi_skip: usize) -> usize {
    if img0_len != 0 && logical >= img0_len {
        logical.saturating_add(uefi_skip)
    } else {
        logical
    }
}

/// Parses the GV100 PMU Devinit HS ucode, tables, and scripts from raw PROM bytes
/// (`_nv037435rm` + `_nv000287rm`).
pub fn parse_devinit_from_rom(rom: &[u8]) -> Result<DevinitImage, Error> {
    let bit_pos = rom
        .windows(6)
        .position(|w| w == b"\xff\xb8BIT\x00")
        .ok_or(Error::NoBitHeader)?;
    let hdr_sz = *rom.get(bit_pos + 8).ok_or(Error::Truncated)? as usize;
    let tok_sz = *rom.get(bit_pos + 9).ok_or(Error::Truncated)? as usize;
    let tok_cnt = *rom.get(bit_pos + 10).ok_or(Error::Truncated)? as usize;
    if tok_sz < 6 {
        return Err(Error::NoBitHeader);
    }
    let mut ucode_tbl_logical = None;
    for i in 0..tok_cnt {
        let toff = bit_pos + hdr_sz + i * tok_sz;
        let tid = *rom.get(toff).ok_or(Error::Truncated)?;
        let dver = *rom.get(toff + 1).ok_or(Error::Truncated)?;
        let dsz = rd16(rom, toff + 2)?;
        let dptr = rd16(rom, toff + 4)? as usize;
        if tid == 0x70 && dver == 2 && dsz >= 4 {
            ucode_tbl_logical = Some(rd32(rom, dptr)? as usize);
            break;
        }
    }
    let ucode_tbl_logical = ucode_tbl_logical.ok_or(Error::NoFalconDataToken)?;
    let (img0_len, uefi_skip) = expansion_rom_map(rom);
    let tbl_off = logical_to_rom(ucode_tbl_logical, img0_len, uefi_skip);
    if tbl_off + 6 > rom.len() {
        return Err(Error::NoPmuLookupTable);
    }
    let tbl_ver = rom[tbl_off];
    let tbl_hs = rom[tbl_off + 1] as usize;
    let tbl_es = rom[tbl_off + 2] as usize;
    let tbl_ec = rom[tbl_off + 3] as usize;
    if tbl_ver != 1 || tbl_hs < 6 || tbl_es < 6 || tbl_ec == 0 {
        return Err(Error::NoPmuLookupTable);
    }
    let mut devinit_desc_off = None;
    for i in 0..tbl_ec {
        let eoff = tbl_off + tbl_hs + i * tbl_es;
        let app_id = *rom.get(eoff).ok_or(Error::Truncated)?;
        let tgt_id = *rom.get(eoff + 1).ok_or(Error::Truncated)?;
        let data_off = rd32(rom, eoff + 2)? as usize;
        if app_id == 4 && tgt_id == 1 {
            devinit_desc_off = Some(logical_to_rom(data_off, img0_len, uefi_skip));
            break;
        }
    }
    let desc_off = devinit_desc_off.ok_or(Error::NoDevinitEntry)?;
    let stored_sz = rd32(rom, desc_off)?;
    if stored_sz == 0 || (stored_sz & 1) != 0 {
        return Err(Error::BadUcodeDesc);
    }
    let interface_off = rd32(rom, desc_off + 0x0c)?;
    let imem_phys_base = rd32(rom, desc_off + 0x10)?;
    let imem_load_size = rd32(rom, desc_off + 0x14)?;
    let imem_virt_base = rd32(rom, desc_off + 0x18)?;
    let imem_sec_base = rd32(rom, desc_off + 0x1c)?;
    let imem_sec_size = rd32(rom, desc_off + 0x20)?;
    let dmem_offset = rd32(rom, desc_off + 0x24)?;
    let dmem_phys_base = rd32(rom, desc_off + 0x28)?;
    let dmem_load_size = rd32(rom, desc_off + 0x2c)?;
    let ucode_rom_offset = desc_off + 0x30;
    if ucode_rom_offset + (stored_sz as usize) > rom.len() {
        return Err(Error::Truncated);
    }
    let iface_delta = interface_off
        .checked_sub(dmem_phys_base)
        .ok_or(Error::NoAppInterface)?;
    let iface_rom = ucode_rom_offset + (dmem_offset as usize) + (iface_delta as usize);
    let iface_ver = *rom.get(iface_rom).ok_or(Error::NoAppInterface)?;
    let iface_hdr_sz = *rom.get(iface_rom + 1).ok_or(Error::NoAppInterface)? as usize;
    let iface_ent_sz = *rom.get(iface_rom + 2).ok_or(Error::NoAppInterface)? as usize;
    let iface_cnt = *rom.get(iface_rom + 3).ok_or(Error::NoAppInterface)? as usize;
    if iface_ver != 1 || iface_hdr_sz < 4 || iface_ent_sz < 8 || iface_cnt == 0 {
        return Err(Error::NoAppInterface);
    }

    let mut devinit_iface_rom = None;
    let mut boot_status_dmem_off = None;
    for i in 0..iface_cnt {
        let eoff = iface_rom + iface_hdr_sz + i * iface_ent_sz;
        let aid = rd32(rom, eoff)?;
        let aoff = rd32(rom, eoff + 4)?;
        if aid == 1 && devinit_iface_rom.is_none() {
            let delta = aoff
                .checked_sub(dmem_phys_base)
                .ok_or(Error::NoDevinitInterface)?;
            let abs = ucode_rom_offset + (dmem_offset as usize) + (delta as usize);
            if rd16(rom, abs)? == 1 {
                devinit_iface_rom = Some(abs);
            }
        } else if aid == 3 {
            boot_status_dmem_off = Some(aoff);
        }
    }
    let di_rom = devinit_iface_rom.ok_or(Error::NoDevinitInterface)?;
    let tables_dmem_off = rd32(rom, di_rom + 0x08)?;
    let tables_rom_logical = rd32(rom, di_rom + 0x0c)? as usize;
    let scripts_dmem_off = rd32(rom, di_rom + 0x10)?;
    let scripts_rom_logical = rd32(rom, di_rom + 0x14)? as usize;
    let scripts_size = u32::from(rd16(rom, di_rom + 0x1c)?);
    let tables_size = scripts_dmem_off
        .checked_sub(tables_dmem_off)
        .ok_or(Error::NoDevinitInterface)?;
    let tables_rom_off = logical_to_rom(tables_rom_logical, img0_len, uefi_skip);
    let scripts_rom_off = logical_to_rom(scripts_rom_logical, img0_len, uefi_skip);
    if tables_rom_off + (tables_size as usize) > rom.len()
        || scripts_rom_off + (scripts_size as usize) > rom.len()
    {
        return Err(Error::Truncated);
    }
    Ok(DevinitImage {
        ucode_rom_offset,
        imem_phys_base,
        imem_load_size,
        imem_virt_base,
        imem_sec_base,
        imem_sec_size,
        dmem_offset,
        dmem_phys_base,
        dmem_load_size,
        boot_status_dmem_off,
        tables_dmem_off,
        tables_rom_off,
        tables_size,
        scripts_dmem_off,
        scripts_rom_off,
        scripts_size,
    })
}

fn zero_bytes(dst: &mut [u8]) {
    for b in dst.iter_mut() {
        *b = core::hint::black_box(0);
    }
}

fn copy_bytes(dst: &mut [u8], src: &[u8]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = core::hint::black_box(s);
    }
}

/// Exact `_nv000288rm` DMA buffer packer for `buf_code` (`vbios+0x1670`) and
/// `buf_data` (`vbios+0x1678`).
pub fn pack_devinit_buffers(
    rom: &[u8],
    img: &DevinitImage,
    code_buf: &mut [u8],
    data_buf: &mut [u8],
) -> Result<PackedDevinit, Error> {
    let code_sz = ((img.imem_load_size as usize).wrapping_add(0xff)) & !0xff;
    let data_raw = (img.dmem_load_size as usize)
        .saturating_add(img.tables_size as usize)
        .saturating_add(img.scripts_size as usize);
    let data_sz = data_raw.wrapping_add(0xff) & !0xff;
    if code_sz >= MAX_DEVINIT_DMA_BYTES || data_sz >= MAX_DEVINIT_DMA_BYTES {
        return Err(Error::OversizedImage);
    }
    let code_dst_start = img.imem_phys_base as usize;
    let code_dst_end = code_dst_start + (img.imem_load_size as usize);
    if code_buf.len() < code_sz || code_dst_end > code_buf.len() {
        return Err(Error::BufferTooSmall);
    }
    let dmem_end = (img.dmem_phys_base as usize) + (img.dmem_load_size as usize);
    let tbl_end = (img.tables_dmem_off as usize) + (img.tables_size as usize);
    let scr_end = (img.scripts_dmem_off as usize) + (img.scripts_size as usize);
    if data_buf.len() < data_sz
        || dmem_end > data_buf.len()
        || tbl_end > data_buf.len()
        || scr_end > data_buf.len()
    {
        return Err(Error::BufferTooSmall);
    }

    zero_bytes(&mut code_buf[..code_sz]);
    copy_bytes(
        &mut code_buf[code_dst_start..code_dst_end],
        &rom[img.ucode_rom_offset..img.ucode_rom_offset + img.imem_load_size as usize],
    );

    zero_bytes(&mut data_buf[..data_sz]);
    let dmem_rom = img.ucode_rom_offset + (img.dmem_offset as usize);
    copy_bytes(
        &mut data_buf[img.dmem_phys_base as usize..dmem_end],
        &rom[dmem_rom..dmem_rom + img.dmem_load_size as usize],
    );
    if let Some(bs_off) = img.boot_status_dmem_off {
        let z = (bs_off as usize) + 8;
        if z + 4 <= data_buf.len() {
            copy_bytes(&mut data_buf[z..z + 4], &0u32.to_le_bytes());
        }
    }
    copy_bytes(
        &mut data_buf[img.tables_dmem_off as usize..tbl_end],
        &rom[img.tables_rom_off..img.tables_rom_off + img.tables_size as usize],
    );
    copy_bytes(
        &mut data_buf[img.scripts_dmem_off as usize..scr_end],
        &rom[img.scripts_rom_off..img.scripts_rom_off + img.scripts_size as usize],
    );

    Ok(PackedDevinit {
        code_buf_size: code_sz as u32,
        data_buf_size: data_sz as u32,
        non_sec_code_off: img.imem_phys_base,
        non_sec_code_size: img.imem_load_size.wrapping_sub(img.imem_sec_size),
        sec_code_off: img
            .imem_phys_base
            .wrapping_add(img.imem_sec_base)
            .wrapping_sub(img.imem_virt_base),
        sec_code_size: img.imem_sec_size.wrapping_add(0xff) & !0xff,
    })
}

/// Exact `_nv000286rm` 0x54-byte `RM_FLCN_BL_DMEM_DESC` for PMU HS Devinit.
pub fn build_pmu_bl_desc(packed: &PackedDevinit, code_dma: u64, data_dma: u64) -> [u8; 0x54] {
    let mut desc = [0u8; 0x54];
    desc[0x20..0x24].copy_from_slice(&4u32.to_le_bytes());
    desc[0x24..0x2c].copy_from_slice(&code_dma.to_le_bytes());
    desc[0x2c..0x30].copy_from_slice(&packed.non_sec_code_off.to_le_bytes());
    desc[0x30..0x34].copy_from_slice(&packed.non_sec_code_size.to_le_bytes());
    desc[0x34..0x38].copy_from_slice(&packed.sec_code_off.to_le_bytes());
    desc[0x38..0x3c].copy_from_slice(&packed.sec_code_size.to_le_bytes());
    desc[0x3c..0x40].copy_from_slice(&0u32.to_le_bytes());
    desc[0x40..0x48].copy_from_slice(&data_dma.to_le_bytes());
    desc[0x48..0x4c].copy_from_slice(&packed.data_buf_size.to_le_bytes());
    desc
}

// ---------------------------------------------------------------------------
// InfoROM Parser Suite (`_nv036917rm`, `_nv037381rm`, `_nv013828rm`,
// `_nv013819rm`, `_nv013760rm`, `_nv037086rm`, `_nv037346rm`, `_nv037098rm`,
// `_nv037182rm`, `_nv037183rm`, `_nv037249rm`)
// ---------------------------------------------------------------------------

/// InfoROM object header (`"3s2bwb"`, 8 bytes) parsed by `_nv037095rm` / `_nv013828rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomObjectHeader {
    pub object_type: [u8; 3],
    pub version: u8,
    pub subversion: u8,
    pub size: u16,
    pub checksum: u8,
}

/// InfoROM `ROM` / `RFR` / `ROX` directory entry (`_nv013760rm`: 5 bytes each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomDirEntry {
    pub object_type: [u8; 3],
    pub offset: u16,
}

/// Decoded InfoROM `ROM` root filesystem directory (`_nv013760rm`: max 19 entries).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomDirectory {
    pub header: InfoRomObjectHeader,
    pub count: u8,
    pub entries: [InfoRomDirEntry; 19],
}

/// Decoded InfoROM `IMG` object (`"3s2bwb16b4w32b"`, 64 bytes, `_nv037086rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomImg {
    pub header: InfoRomObjectHeader,
    pub version_str: [u8; 16],
    pub flags: [u16; 4],
}

/// Decoded InfoROM `OBD` board info object (`"3s2bwbd116b"` 128B / `"3s2bwbd111b3d89b"` 224B, `_nv037346rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomObd {
    pub header: InfoRomObjectHeader,
    pub build_date: u32,
    pub marketing_name: [u8; 24],
    pub serial_number: [u8; 16],
    pub part_number: [u8; 20],
}

/// Decoded InfoROM `OEM` object (`"3s2bwb504b"`, 512 bytes, `_nv037346rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomOem {
    pub header: InfoRomObjectHeader,
    /// First 64 bytes of OEM info payload (full 504B stays in caller buffer to keep stack small).
    pub oem_info_prefix: [u8; 64],
    pub payload_len: u16,
}

/// Decoded InfoROM `ECC` object (v3 / v5 / v6 aggregate SBE/DBE counts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomEcc {
    pub header: InfoRomObjectHeader,
    pub sbe_total: u64,
    pub dbe_total: u64,
}

/// Decoded InfoROM `RRL` row-remapper log summary (`_nv037182rm` / `_nv037183rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomRrl {
    pub header: InfoRomObjectHeader,
    pub flags: u32,
    /// Clamped to `0x200` when `(raw_max - 1) > 0x1ff` per `_nv037182rm` / `_nv037183rm`.
    pub max_entry_count: u32,
    pub valid_entries: u32,
}

/// Decoded InfoROM `PBL` page-blacklist summary (v2.00 / v2.01 / v3.00).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomPbl {
    pub header: InfoRomObjectHeader,
    pub page_size_log2: u8,
    pub retired_count: u8,
    pub max_entries: u16,
    /// Up to 8 first retired page addresses for quick inspection.
    pub sample_pages: [u64; 8],
}

/// Decoded InfoROM `PWR` power/TGP limits object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomPwr {
    pub header: InfoRomObjectHeader,
    pub rated_tgp_mw: u32,
    pub max_tgp_mw: u32,
    pub min_tgp_mw: u32,
}

/// Decoded InfoROM `SEN` / `EEN` / `DEN` thermal/enablement sensor object (`"3s2bwb26d"`, 112B, `_nv037353rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomSen {
    pub header: InfoRomObjectHeader,
    /// Odd-parity bit computed by `_nv037098rm` over the 26-dword array.
    pub parity_enabled: bool,
    pub first_nonzero_word: u32,
}

/// Decoded InfoROM `GXI` GSP/InfoROM metadata object (`_nv037249rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomGxi {
    pub header: InfoRomObjectHeader,
    pub activation_state: u8,
    pub metadata_len: u16,
}

/// Exact `inforomCalculateChecksum` (`_nv037353rm` / `_nv013819rm`): two's-complement 8-bit byte sum.
pub fn inforom_calculate_checksum(bytes: &[u8]) -> u8 {
    let sum = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    0u8.wrapping_sub(sum)
}

/// Verifies an InfoROM object's byte-sum checksum (8-bit sum of all bytes == 0).
pub fn inforom_verify_checksum(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

/// Exact `_nv013819rm` (`0x68de8b0`): validates a 128-byte InfoROM RFR/ROX filesystem block
/// (16-byte block header + 112-byte payload). If bit 3 of `header[0]` is set, checksum is skipped.
/// Otherwise sums all 127 bytes excluding `header[8]` and checks `header[8] == 0u8.wrapping_sub(sum)`.
pub fn inforom_validate_rfr_block(header: &[u8; 16], payload: &[u8; 0x70]) -> NvStatus {
    if ((header[0] >> 3) & 1) != 0 {
        return NvStatus::OK;
    }
    let mut sum = 0u8;
    for (i, &b) in header.iter().enumerate() {
        if i != 8 {
            sum = sum.wrapping_add(b);
        }
    }
    for &b in payload.iter() {
        sum = sum.wrapping_add(b);
    }
    if header[8] == 0u8.wrapping_sub(sum) {
        NvStatus::OK
    } else {
        NvStatus(0x25) // NV_ERR_INVALID_DATA
    }
}

/// Exact `_nv013828rm` (`0x68e20c0`): validates expected 3-byte object type and packed size
/// against the raw 8-byte InfoROM object header.
pub fn inforom_validate_object_header(
    expected_type: &[u8; 3],
    expected_size: u16,
    packed: &[u8],
) -> NvStatus {
    if packed.len() < 8 {
        return NvStatus(0x25);
    }
    let actual_size = u16::from_le_bytes([packed[5], packed[6]]);
    if actual_size != expected_size {
        return NvStatus(0x25);
    }
    if packed[0] != expected_type[0]
        || packed[1] != expected_type[1]
        || packed[2] != expected_type[2]
    {
        return NvStatus(0x25);
    }
    NvStatus::OK
}

/// Exact `_nv036917rm` (`0x68e1890`): `inforomCalcPackedObjectSize(fmt)`.
/// Returns `0` on invalid format character or odd `'n'` nibble count.
pub fn inforom_packed_object_size(fmt: &[u8]) -> u32 {
    let mut i = 0usize;
    let mut total = 0u32;
    while i < fmt.len() && fmt[i] != 0 {
        let has_digits = fmt[i].is_ascii_digit();
        let mut count = 0u32;
        if has_digits {
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                count = count
                    .wrapping_mul(10)
                    .wrapping_add(u32::from(fmt[i] - b'0'));
                i += 1;
            }
            if (count as u16) == 0 {
                count = 1;
            }
        } else {
            count = 1;
        }
        if i >= fmt.len() || fmt[i] == 0 {
            return 0;
        }
        let ch = fmt[i];
        i += 1;
        match ch {
            b's' | b'b' | b'x' => total = total.wrapping_add(count),
            b'w' => total = total.wrapping_add(count.wrapping_mul(2)),
            b't' => total = total.wrapping_add(count.wrapping_mul(3)),
            b'd' => total = total.wrapping_add(count.wrapping_mul(4)),
            b'q' => total = total.wrapping_add(count.wrapping_mul(8)),
            b'n' => {
                if !has_digits || (count & 1) != 0 {
                    return 0;
                }
                total = total.wrapping_add(u32::from((count as u16) >> 1));
            }
            _ => return 0,
        }
    }
    total
}

/// Exact `_nv037381rm` (`0x68e1af0`): `inforomUnpackObject(fmt, packed, unpacked)`.
/// Returns `Ok(bytes_written)` on success or `Err(NvStatus(0x44))` on format/bounds error.
pub fn inforom_unpack_object(fmt: &[u8], packed: &[u8], out: &mut [u8]) -> Result<usize, NvStatus> {
    let mut fi = 0usize;
    let mut pi = 0usize;
    let mut oi = 0usize;
    while fi < fmt.len() && fmt[fi] != 0 {
        let mut count = 1u16;
        if fmt[fi].is_ascii_digit() {
            let mut acc = 0u16;
            while fi < fmt.len() && fmt[fi].is_ascii_digit() {
                acc = acc.wrapping_mul(10).wrapping_add(u16::from(fmt[fi] - b'0'));
                fi += 1;
            }
            count = if acc == 0 { 1 } else { acc };
        }
        if fi >= fmt.len() || fmt[fi] == 0 {
            return Err(NvStatus(0x44));
        }
        let ch = fmt[fi];
        fi += 1;
        match ch {
            b'x' => {
                let n = count as usize;
                let src = packed.get(pi..pi + n).ok_or(NvStatus(0x44))?;
                let adv = (n + 3) & !3;
                if oi + adv > out.len() {
                    return Err(NvStatus(0x44));
                }
                copy_bytes(&mut out[oi..oi + n], src);
                pi += n;
                oi += adv;
            }
            b'n' => {
                if (count & 1) != 0 {
                    return Err(NvStatus(0x44));
                }
                let mut rem = count;
                while rem > 0 {
                    let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                    pi += 1;
                    if oi + 8 > out.len() {
                        return Err(NvStatus(0x44));
                    }
                    out[oi..oi + 4].copy_from_slice(&u32::from(b & 0xf).to_le_bytes());
                    out[oi + 4..oi + 8].copy_from_slice(&u32::from(b >> 4).to_le_bytes());
                    oi += 8;
                    rem -= 2;
                }
            }
            b's' | b'b' | b'w' | b't' | b'd' | b'q' => {
                for _ in 0..count {
                    match ch {
                        b's' => {
                            let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                            pi += 1;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v = (b as i8) as i32 as u32;
                            out[oi..oi + 4].copy_from_slice(&v.to_le_bytes());
                            oi += 4;
                        }
                        b'b' => {
                            let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                            pi += 1;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            out[oi..oi + 4].copy_from_slice(&u32::from(b).to_le_bytes());
                            oi += 4;
                        }
                        b'w' => {
                            let s = packed.get(pi..pi + 2).ok_or(NvStatus(0x44))?;
                            pi += 2;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v = u32::from(u16::from_le_bytes([s[0], s[1]]));
                            out[oi..oi + 4].copy_from_slice(&v.to_le_bytes());
                            oi += 4;
                        }
                        b't' => {
                            let s = packed.get(pi..pi + 3).ok_or(NvStatus(0x44))?;
                            pi += 3;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v =
                                u32::from(s[0]) | (u32::from(s[1]) << 8) | (u32::from(s[2]) << 16);
                            out[oi..oi + 4].copy_from_slice(&v.to_le_bytes());
                            oi += 4;
                        }
                        b'd' => {
                            let s = packed.get(pi..pi + 4).ok_or(NvStatus(0x44))?;
                            pi += 4;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            out[oi..oi + 4].copy_from_slice(s);
                            oi += 4;
                        }
                        b'q' => {
                            let s = packed.get(pi..pi + 8).ok_or(NvStatus(0x44))?;
                            pi += 8;
                            if oi + 8 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            out[oi..oi + 8].copy_from_slice(s);
                            oi += 8;
                        }
                        _ => unreachable!(),
                    }
                }
            }
            _ => return Err(NvStatus(0x44)),
        }
    }
    Ok(oi)
}

/// Exact `_nv037098rm` (`0x68e10f0`): scans `words` for the first non-zero 32-bit word and
/// returns `popcount(word) & 1 != 0` (used for `SEN`/`EEN`/`DEN` InfoROM objects).
pub fn inforom_first_nonzero_parity(words: &[u32]) -> bool {
    for &w in words {
        if w != 0 {
            return (w.count_ones() & 1) != 0;
        }
    }
    false
}

/// Parses and checksum-validates an 8-byte InfoROM object header.
pub fn parse_inforom_header(raw: &[u8]) -> Result<InfoRomObjectHeader, NvStatus> {
    if raw.len() < 8 {
        return Err(NvStatus(0x25));
    }
    let size = u16::from_le_bytes([raw[5], raw[6]]);
    if (size as usize) < 8 || (size as usize) > raw.len() {
        return Err(NvStatus(0x25));
    }
    if !inforom_verify_checksum(&raw[..size as usize]) {
        return Err(NvStatus(0x25));
    }
    Ok(InfoRomObjectHeader {
        object_type: [raw[0], raw[1], raw[2]],
        version: raw[3],
        subversion: raw[4],
        size,
        checksum: raw[7],
    })
}

/// Parses an InfoROM `ROM` / `RFR` / `ROX` root directory object (`_nv013760rm`).
pub fn parse_inforom_directory(raw: &[u8]) -> Result<InfoRomDirectory, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"ROM"
        && &header.object_type != b"RFR"
        && &header.object_type != b"ROX"
    {
        return Err(NvStatus(0x25));
    }
    let max_slots = match header.size {
        0x40 => 10usize,
        0x70 => 19usize,
        _ => return Err(NvStatus(0x25)),
    };
    let mut entries = [InfoRomDirEntry {
        object_type: [0; 3],
        offset: 0,
    }; 19];
    let mut count = 0usize;
    for slot in 0..max_slots {
        let off = 0xe + slot * 5;
        let b0 = raw[off];
        let b1 = raw[off + 1];
        let b2 = raw[off + 2];
        let is_zero = b0 == 0 && b1 == 0 && b2 == 0;
        let is_erased = (b0 & b1 & b2) == 0xff;
        if !is_zero && !is_erased {
            entries[count] = InfoRomDirEntry {
                object_type: [b0, b1, b2],
                offset: u16::from_le_bytes([raw[off + 3], raw[off + 4]]),
            };
            count += 1;
        }
    }
    Ok(InfoRomDirectory {
        header,
        count: count as u8,
        entries,
    })
}

/// Parses an InfoROM `IMG` object (`"3s2bwb16b4w32b"`, 64 bytes, `_nv037086rm`).
pub fn parse_inforom_img(raw: &[u8]) -> Result<InfoRomImg, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if inforom_validate_object_header(b"IMG", 64, raw) != NvStatus::OK {
        return Err(NvStatus(0x25));
    }
    let mut version_str = [0u8; 16];
    copy_bytes(&mut version_str, &raw[8..24]);
    let flags = [
        u16::from_le_bytes([raw[24], raw[25]]),
        u16::from_le_bytes([raw[26], raw[27]]),
        u16::from_le_bytes([raw[28], raw[29]]),
        u16::from_le_bytes([raw[30], raw[31]]),
    ];
    Ok(InfoRomImg {
        header,
        version_str,
        flags,
    })
}

/// Parses an InfoROM `OBD` board info object (`"3s2bwbd116b"` 128B or `"3s2bwbd111b3d89b"` 224B).
pub fn parse_inforom_obd(raw: &[u8]) -> Result<InfoRomObd, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"OBD" || header.size < 128 {
        return Err(NvStatus(0x25));
    }
    let build_date = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let mut marketing_name = [0u8; 24];
    let mut serial_number = [0u8; 16];
    let mut part_number = [0u8; 20];
    copy_bytes(&mut marketing_name, &raw[12..36]);
    copy_bytes(&mut serial_number, &raw[36..52]);
    copy_bytes(&mut part_number, &raw[52..72]);
    Ok(InfoRomObd {
        header,
        build_date,
        marketing_name,
        serial_number,
        part_number,
    })
}

/// Parses an InfoROM `OEM` object (`"3s2bwb504b"`, 512 bytes, `_nv037346rm`).
pub fn parse_inforom_oem(raw: &[u8]) -> Result<InfoRomOem, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if inforom_validate_object_header(b"OEM", 512, raw) != NvStatus::OK {
        return Err(NvStatus(0x25));
    }
    let mut oem_info_prefix = [0u8; 64];
    copy_bytes(&mut oem_info_prefix, &raw[8..72]);
    Ok(InfoRomOem {
        header,
        oem_info_prefix,
        payload_len: 504,
    })
}

/// Parses an InfoROM `ECC` object (v3 / v5 / v6 aggregate SBE/DBE counts).
pub fn parse_inforom_ecc(raw: &[u8]) -> Result<InfoRomEcc, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"ECC" || header.size < 24 {
        return Err(NvStatus(0x25));
    }
    let (sbe_total, dbe_total) = match header.version {
        3 => {
            let sbe = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as u64;
            let dbe = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as u64;
            (sbe, dbe)
        }
        5 | 6 => {
            let sbe = u64::from_le_bytes([
                raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
            ]);
            let dbe = u64::from_le_bytes([
                raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
            ]);
            (sbe, dbe)
        }
        _ => return Err(NvStatus(0x56)), // NV_ERR_NOT_SUPPORTED
    };
    Ok(InfoRomEcc {
        header,
        sbe_total,
        dbe_total,
    })
}

/// Parses an InfoROM `RRL` row-remapper log object (`_nv037182rm` / `_nv037183rm`).
pub fn parse_inforom_rrl(raw: &[u8]) -> Result<InfoRomRrl, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"RRL" || header.size < 20 {
        return Err(NvStatus(0x25));
    }
    let flags = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let raw_max = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let max_entry_count = if raw_max.wrapping_sub(1) > 0x1ff {
        0x200
    } else {
        raw_max
    };
    let valid_entries = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
    Ok(InfoRomRrl {
        header,
        flags,
        max_entry_count,
        valid_entries,
    })
}

/// Parses an InfoROM `PBL` page-blacklist object (v2.00 `"3s2bwb3b128q5b"`,
/// v2.01 `"3s2bwb3b40q5b"`, v3.00 `"3s2bwb3b128q64d1b"`).
pub fn parse_inforom_pbl(raw: &[u8]) -> Result<InfoRomPbl, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"PBL" || header.size < 16 {
        return Err(NvStatus(0x25));
    }
    let max_entries = match (header.version, header.subversion) {
        (2, 0) => 128u16,
        (2, 1) => 40u16,
        (3, 0) => 128u16,
        _ => return Err(NvStatus(0x56)),
    };
    let page_size_log2 = raw[8];
    let retired_count = raw[9];
    let mut sample_pages = [0u64; 8];
    let avail = ((header.size as usize).saturating_sub(11)) / 8;
    let take = (retired_count as usize).min(avail).min(8);
    for (idx, dst) in sample_pages.iter_mut().enumerate().take(take) {
        let off = 11 + idx * 8;
        *dst = u64::from_le_bytes([
            raw[off],
            raw[off + 1],
            raw[off + 2],
            raw[off + 3],
            raw[off + 4],
            raw[off + 5],
            raw[off + 6],
            raw[off + 7],
        ]);
    }
    Ok(InfoRomPbl {
        header,
        page_size_log2,
        retired_count,
        max_entries,
        sample_pages,
    })
}

/// Parses an InfoROM `PWR` power/TGP limits object.
pub fn parse_inforom_pwr(raw: &[u8]) -> Result<InfoRomPwr, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"PWR" || header.size < 20 {
        return Err(NvStatus(0x25));
    }
    Ok(InfoRomPwr {
        header,
        rated_tgp_mw: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
        max_tgp_mw: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
        min_tgp_mw: u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]),
    })
}

/// Parses an InfoROM `SEN` / `EEN` / `DEN` object (`"3s2bwb26d"`, 112 bytes, `_nv037353rm`).
pub fn parse_inforom_sen(raw: &[u8]) -> Result<InfoRomSen, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if (&header.object_type != b"SEN"
        && &header.object_type != b"EEN"
        && &header.object_type != b"DEN")
        || header.size != 112
    {
        return Err(NvStatus(0x25));
    }
    let mut words = [0u32; 26];
    let mut first_nonzero_word = 0u32;
    for (idx, dst) in words.iter_mut().enumerate() {
        let off = 8 + idx * 4;
        let w = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        *dst = w;
        if first_nonzero_word == 0 && w != 0 {
            first_nonzero_word = w;
        }
    }
    Ok(InfoRomSen {
        header,
        parity_enabled: inforom_first_nonzero_parity(&words),
        first_nonzero_word,
    })
}

/// Parses an InfoROM `GXI` GSP/InfoROM metadata object (`_nv037249rm`).
pub fn parse_inforom_gxi(raw: &[u8]) -> Result<InfoRomGxi, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if &header.object_type != b"GXI" || header.size < 16 {
        return Err(NvStatus(0x25));
    }
    let activation_state = raw[8];
    Ok(InfoRomGxi {
        header,
        activation_state,
        metadata_len: header.size.saturating_sub(8),
    })
}

// ---------------------------------------------------------------------------
// Board-SKU Quirk Flags Across Maxwell–Blackwell
// ---------------------------------------------------------------------------

/// Board-SKU and architecture quirk flags across Maxwell–Blackwell (`0x11..=0x1b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardSkuQuirks {
    pub requires_pmu_devinit: bool,
    pub gsp_rm_default: bool,
    pub row_remapper_supported: bool,
    pub confidential_compute_capable: bool,
    pub headless_compute_sku: bool,
    pub power_capping_supported: bool,
    pub ecc_inforom_expected: bool,
}

impl BoardSkuQuirks {
    /// Derives board-SKU quirk flags from `(boot42_arch, boot42_impl, pci_device_id)`.
    pub const fn for_sku(boot42_arch: u32, boot42_impl: u32, pci_device_id: u16) -> Self {
        let is_pre_gsp = boot42_arch <= 0x14;
        let is_hopper_or_newer = boot42_arch >= 0x18 && boot42_arch != 0x19;
        let is_ampere_or_newer = boot42_arch >= 0x17;
        let is_gb20b = boot42_arch == 0x1b && boot42_impl == 0xb;
        let headless_compute_sku = matches!(
            pci_device_id,
            0x15f7
                | 0x15f8
                | 0x15f9
                | 0x1db1
                | 0x1db4
                | 0x1db5
                | 0x1db6
                | 0x1db8
                | 0x1e09
                | 0x1eb8
                | 0x1f0b
                | 0x1f0c
                | 0x20b0
                | 0x20b2
                | 0x20b5
                | 0x20b9
                | 0x220a
                | 0x220d
                | 0x2330
                | 0x2331
                | 0x2900
                | 0x2901
        );
        Self {
            requires_pmu_devinit: is_pre_gsp,
            gsp_rm_default: boot42_arch > 0x15 && !is_gb20b,
            row_remapper_supported: is_ampere_or_newer,
            confidential_compute_capable: is_hopper_or_newer,
            headless_compute_sku,
            power_capping_supported: boot42_arch >= 0x11,
            ecc_inforom_expected: headless_compute_sku,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::path::Path;
    use std::vec;

    #[test]
    fn parses_real_gv100_prom_and_packs_devinit_buffers() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/physical/prom-b3.bin");
        if !path.exists() {
            return;
        }
        let rom = std::fs::read(&path).unwrap();
        let img = parse_devinit_from_rom(&rom).expect("real GV100 PROM must parse");
        assert_eq!(img.ucode_rom_offset, 0x2ad98);
        assert_eq!(img.imem_load_size, 0x54a0);
        assert_eq!(img.imem_sec_base, 0x200);
        assert_eq!(img.imem_sec_size, 0x52a0);
        assert_eq!(img.dmem_load_size, 0x5f0);
        assert_eq!(img.tables_dmem_off, 0x5f0);
        assert_eq!(img.tables_size, 0x810);
        assert_eq!(img.scripts_dmem_off, 0xe00);
        assert_eq!(img.scripts_size, 0x46b4);
        assert_eq!(img.boot_status_dmem_off, Some(0x3a8));

        let mut code = vec![0u8; 0x8000];
        let mut data = vec![0u8; 0x8000];
        let packed = pack_devinit_buffers(&rom, &img, &mut code, &mut data).unwrap();
        assert_eq!(packed.code_buf_size, 0x5500);
        assert_eq!(packed.data_buf_size, 0x5500);
        assert_eq!(packed.non_sec_code_off, 0);
        assert_eq!(packed.non_sec_code_size, 0x200);
        assert_eq!(packed.sec_code_off, 0x200);
        assert_eq!(packed.sec_code_size, 0x5300);

        let desc = build_pmu_bl_desc(&packed, 0x1_2345_6000, 0x2_3456_7000);
        assert_eq!(u32::from_le_bytes(desc[0x20..0x24].try_into().unwrap()), 4);
        assert_eq!(
            u64::from_le_bytes(desc[0x24..0x2c].try_into().unwrap()),
            0x1_2345_6000
        );
        assert_eq!(u32::from_le_bytes(desc[0x2c..0x30].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(desc[0x30..0x34].try_into().unwrap()),
            0x200
        );
        assert_eq!(
            u32::from_le_bytes(desc[0x34..0x38].try_into().unwrap()),
            0x200
        );
        assert_eq!(
            u32::from_le_bytes(desc[0x38..0x3c].try_into().unwrap()),
            0x5300
        );
        assert_eq!(
            u64::from_le_bytes(desc[0x40..0x48].try_into().unwrap()),
            0x2_3456_7000
        );
        assert_eq!(
            u32::from_le_bytes(desc[0x48..0x4c].try_into().unwrap()),
            0x5500
        );
    }

    fn finalize_inforom(buf: &mut [u8], tag: &[u8; 3], ver: u8, subver: u8) {
        let sz = buf.len() as u16;
        buf[0..3].copy_from_slice(tag);
        buf[3] = ver;
        buf[4] = subver;
        buf[5..7].copy_from_slice(&sz.to_le_bytes());
        buf[7] = 0;
        buf[7] = inforom_calculate_checksum(buf);
    }

    #[test]
    fn inforom_format_size_unpack_checksum_and_all_objects_parse() {
        // Exact _nv036917rm sizes
        assert_eq!(inforom_packed_object_size(b"3s2bwb"), 8);
        assert_eq!(inforom_packed_object_size(b"3s2bwb16b4w32b"), 64);
        assert_eq!(inforom_packed_object_size(b"3s2bwbd116b"), 128);
        assert_eq!(inforom_packed_object_size(b"3s2bwbd111b3d89b"), 224);
        assert_eq!(inforom_packed_object_size(b"3s2bwb504b"), 512);
        assert_eq!(inforom_packed_object_size(b"3s2bwb26d"), 112);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b128q5b"), 1040);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b40q5b"), 336);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b128q64d1b"), 1292);
        assert_eq!(inforom_packed_object_size(b"3n"), 0); // odd nibbles rejected

        // RFR 128B block validation (_nv013819rm)
        let mut rfr_hdr = [0u8; 16];
        let mut rfr_pay = [0x11u8; 0x70];
        rfr_hdr[0] = 0x01; // bit 3 clear -> checksum enforced
        rfr_hdr[1..4].copy_from_slice(b"OBD");
        let mut sum = 0u8;
        for (i, &b) in rfr_hdr.iter().enumerate() {
            if i != 8 {
                sum = sum.wrapping_add(b);
            }
        }
        for &b in &rfr_pay {
            sum = sum.wrapping_add(b);
        }
        rfr_hdr[8] = 0u8.wrapping_sub(sum);
        assert_eq!(inforom_validate_rfr_block(&rfr_hdr, &rfr_pay), NvStatus::OK);
        rfr_pay[0] ^= 1;
        assert_eq!(
            inforom_validate_rfr_block(&rfr_hdr, &rfr_pay),
            NvStatus(0x25)
        );
        rfr_hdr[0] |= 1 << 3; // skip bit
        assert_eq!(inforom_validate_rfr_block(&rfr_hdr, &rfr_pay), NvStatus::OK);

        // ROM directory (_nv013760rm)
        let mut rom_dir = [0u8; 0x40];
        rom_dir[0x0e..0x13].copy_from_slice(&[b'O', b'B', b'D', 0x00, 0x01]);
        rom_dir[0x13..0x18].copy_from_slice(&[0xff, 0xff, 0xff, 0x00, 0x00]);
        rom_dir[0x18..0x1d].copy_from_slice(&[b'I', b'M', b'G', 0x40, 0x02]);
        finalize_inforom(&mut rom_dir, b"ROM", 1, 0);
        let dir = parse_inforom_directory(&rom_dir).unwrap();
        assert_eq!(dir.count, 2);
        assert_eq!(&dir.entries[0].object_type, b"OBD");
        assert_eq!(dir.entries[0].offset, 0x0100);
        assert_eq!(&dir.entries[1].object_type, b"IMG");
        assert_eq!(dir.entries[1].offset, 0x0240);

        // IMG
        let mut img = [0u8; 64];
        img[8..24].copy_from_slice(b"G500.0200.00.02\0");
        finalize_inforom(&mut img, b"IMG", 1, 0);
        let parsed_img = parse_inforom_img(&img).unwrap();
        assert_eq!(&parsed_img.version_str[..15], b"G500.0200.00.02");

        // OBD
        let mut obd = [0u8; 128];
        obd[8..12].copy_from_slice(&0x5a00_1234u32.to_le_bytes());
        obd[12..22].copy_from_slice(b"Tesla V100");
        obd[36..44].copy_from_slice(b"03245180");
        obd[52..62].copy_from_slice(b"692-2G500-");
        finalize_inforom(&mut obd, b"OBD", 1, 0);
        let parsed_obd = parse_inforom_obd(&obd).unwrap();
        assert_eq!(parsed_obd.build_date, 0x5a00_1234);
        assert_eq!(&parsed_obd.marketing_name[..10], b"Tesla V100");

        // OEM
        let mut oem = [0u8; 512];
        oem[8..14].copy_from_slice(b"NVIDIA");
        finalize_inforom(&mut oem, b"OEM", 1, 0);
        assert_eq!(
            &parse_inforom_oem(&oem).unwrap().oem_info_prefix[..6],
            b"NVIDIA"
        );

        // ECC v5
        let mut ecc = [0u8; 32];
        ecc[8..16].copy_from_slice(&42u64.to_le_bytes());
        ecc[16..24].copy_from_slice(&3u64.to_le_bytes());
        finalize_inforom(&mut ecc, b"ECC", 5, 0);
        let parsed_ecc = parse_inforom_ecc(&ecc).unwrap();
        assert_eq!((parsed_ecc.sbe_total, parsed_ecc.dbe_total), (42, 3));

        // RRL clamping (_nv037182rm)
        let mut rrl = [0u8; 32];
        rrl[12..16].copy_from_slice(&0u32.to_le_bytes()); // 0 -> clamped to 0x200
        rrl[16..20].copy_from_slice(&7u32.to_le_bytes());
        finalize_inforom(&mut rrl, b"RRL", 1, 0);
        let parsed_rrl = parse_inforom_rrl(&rrl).unwrap();
        assert_eq!(parsed_rrl.max_entry_count, 0x200);
        assert_eq!(parsed_rrl.valid_entries, 7);

        // PBL v2.01
        let mut pbl = [0u8; 40];
        pbl[8] = 12;
        pbl[9] = 1;
        pbl[11..19].copy_from_slice(&0x1234_5000u64.to_le_bytes());
        finalize_inforom(&mut pbl, b"PBL", 2, 1);
        let parsed_pbl = parse_inforom_pbl(&pbl).unwrap();
        assert_eq!(parsed_pbl.max_entries, 40);
        assert_eq!(parsed_pbl.sample_pages[0], 0x1234_5000);

        // PWR
        let mut pwr = [0u8; 24];
        pwr[8..12].copy_from_slice(&300_000u32.to_le_bytes());
        pwr[12..16].copy_from_slice(&350_000u32.to_le_bytes());
        pwr[16..20].copy_from_slice(&150_000u32.to_le_bytes());
        finalize_inforom(&mut pwr, b"PWR", 1, 0);
        let parsed_pwr = parse_inforom_pwr(&pwr).unwrap();
        assert_eq!(parsed_pwr.rated_tgp_mw, 300_000);

        // SEN (_nv037098rm popcount parity)
        let mut sen = [0u8; 112];
        sen[12..16].copy_from_slice(&0b1011u32.to_le_bytes()); // popcount=3 -> odd -> true
        finalize_inforom(&mut sen, b"SEN", 1, 0);
        let parsed_sen = parse_inforom_sen(&sen).unwrap();
        assert!(parsed_sen.parity_enabled);
        assert_eq!(parsed_sen.first_nonzero_word, 0b1011);

        // GXI
        let mut gxi = [0u8; 24];
        gxi[8] = 1;
        finalize_inforom(&mut gxi, b"GXI", 1, 0);
        assert_eq!(parse_inforom_gxi(&gxi).unwrap().activation_state, 1);

        // Board SKU quirks
        let v100 = BoardSkuQuirks::for_sku(0x14, 0x0, 0x1db5);
        assert!(v100.requires_pmu_devinit && !v100.gsp_rm_default && v100.headless_compute_sku);
        let h100 = BoardSkuQuirks::for_sku(0x18, 0x0, 0x2330);
        assert!(
            h100.gsp_rm_default && h100.confidential_compute_capable && h100.row_remapper_supported
        );
    }
}
