//! Exact 32-byte `NVC365_NOTIFY_BUF_ENTRY` hardware Access Counter Notification Buffer packet
//! decoder for Volta, Turing, Ampere, Ada, Hopper, and Blackwell (`clc365.h` in NVIDIA 580.178.04).
use super::fault_packet::FaultPacket;
use crate::gpu::chip_arch::ArchFamily;

/// Hardware access counter notification entry size (`NVC365_NOTIFY_BUF_SIZE` = 32 bytes = 8 dwords).
pub const ENTRY_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterType {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressType {
    Gva,
    Gpa,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aperture {
    Video,
    Peer,
    SystemCoherent,
    SystemNonCoherent,
}

/// Decoded 32-byte `NVC365_NOTIFY_BUF_ENTRY` hardware access counter notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessCounterPacket {
    pub counter_type: CounterType,
    pub address_type: AddressType,
    pub bank: u8,
    pub aperture: Aperture,
    pub inst_aperture: u8,
    pub inst_ptr: u64,
    pub address: u64,
    pub sub_granularity: u32,
    pub notify_tag: u32,
    pub counter_value: u16,
    pub peer_id: u8,
    pub mmu_engine_id: u16,
    pub valid: bool,
}

impl AccessCounterPacket {
    /// Returns true if the hardware VALID bit (dword 7, bit 31) is set.
    #[inline]
    pub const fn is_valid_raw(words: &[u32; 8]) -> bool {
        (words[7] >> 31) != 0
    }

    /// Clears the hardware VALID bit (dword 7, bit 31) after consuming the entry.
    #[inline]
    pub fn clear_valid_raw(words: &mut [u32; 8]) {
        words[7] &= !(1u32 << 31);
    }

    /// Decodes an 8-dword (32-byte) `NVC365_NOTIFY_BUF_ENTRY` packet.
    pub const fn decode(words: &[u32; 8]) -> Self {
        let w0 = words[0];
        let counter_type = if (w0 & 1) != 0 {
            CounterType::Gpu
        } else {
            CounterType::Cpu
        };
        let address_type = if ((w0 >> 1) & 1) != 0 {
            AddressType::Gpa
        } else {
            AddressType::Gva
        };
        let bank = ((w0 >> 2) & 0xf) as u8;
        let aperture = match (w0 >> 8) & 0x3 {
            0 => Aperture::Video,
            1 => Aperture::Peer,
            2 => Aperture::SystemCoherent,
            _ => Aperture::SystemNonCoherent,
        };
        let inst_aperture = ((w0 >> 10) & 0x3) as u8;
        let inst_ptr = ((words[1] as u64) << 32) | ((w0 & !0xfff) as u64);
        let address = ((words[3] as u64) << 32) | (words[2] as u64);
        let sub_granularity = words[4];
        let notify_tag = words[5] & 0x000f_ffff;
        let counter_value = (words[6] & 0xffff) as u16;
        let w7 = words[7];
        let peer_id = (w7 & 0x7) as u8;
        let mmu_engine_id = ((w7 >> 20) & 0x1ff) as u16;
        let valid = (w7 >> 31) != 0;

        Self {
            counter_type,
            address_type,
            bank,
            aperture,
            inst_aperture,
            inst_ptr,
            address,
            sub_granularity,
            notify_tag,
            counter_value,
            peer_id,
            mmu_engine_id,
            valid,
        }
    }

    /// Computes the graphics subcontext `ve_id` for `family` from `mmu_engine_id`, matching
    /// `uvm_hal_turing_access_counter_buffer_parse_entry` (`uvm_turing_access_counter_buffer.c:191-196`).
    #[inline]
    pub const fn graphics_ve_id(&self, family: ArchFamily) -> Option<u8> {
        FaultPacket::graphics_ve_id_from_engine(self.mmu_engine_id, family)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_clc365_access_counter_packet() {
        let mut words = [0u32; 8];
        // GPU counter (1), GPA (1<<1), bank=7 (7<<2), aperture=PEER (1<<8), inst_ap=VID (0<<10),
        // inst_ptr = 0x0000_0007_fdf0_2000
        words[0] = 1 | (1 << 1) | (7 << 2) | (1 << 8) | 0xfdf0_2000;
        words[1] = 0x0000_0007;
        words[2] = 0x0020_0000;
        words[3] = 0x0000_0001;
        words[4] = 0x0000_ffff;
        words[5] = 0x0005_4321;
        words[6] = 256;
        // peer_id=3, mmu_engine_id=43 (Hopper CE0), valid=1
        words[7] = 3 | (43 << 20) | (1 << 31);

        assert!(AccessCounterPacket::is_valid_raw(&words));
        let pkt = AccessCounterPacket::decode(&words);
        assert_eq!(pkt.counter_type, CounterType::Gpu);
        assert_eq!(pkt.address_type, AddressType::Gpa);
        assert_eq!(pkt.bank, 7);
        assert_eq!(pkt.aperture, Aperture::Peer);
        assert_eq!(pkt.inst_aperture, 0);
        assert_eq!(pkt.inst_ptr, 0x0000_0007_fdf0_2000);
        assert_eq!(pkt.address, 0x0000_0001_0020_0000);
        assert_eq!(pkt.sub_granularity, 0x0000_ffff);
        assert_eq!(pkt.notify_tag, 0x0005_4321);
        assert_eq!(pkt.counter_value, 256);
        assert_eq!(pkt.peer_id, 3);
        assert_eq!(pkt.mmu_engine_id, 43);
        assert_eq!(pkt.graphics_ve_id(ArchFamily::Volta), None);
        assert_eq!(pkt.graphics_ve_id(ArchFamily::Hopper), None);
        assert!(pkt.valid);

        // Turing/Ampere/Volta GR subcontext 3 (engine_id = 64 + 3 = 67)
        words[7] = (67 << 20) | (1 << 31);
        let gr_turing = AccessCounterPacket::decode(&words);
        assert_eq!(gr_turing.graphics_ve_id(ArchFamily::Turing), Some(3));
        assert_eq!(gr_turing.graphics_ve_id(ArchFamily::Ampere), Some(3));
        assert_eq!(gr_turing.graphics_ve_id(ArchFamily::Hopper), None);

        // Hopper/Blackwell GR subcontext 12 (engine_id = 384 + 12 = 396)
        words[7] = (396 << 20) | (1 << 31);
        let gr_hopper = AccessCounterPacket::decode(&words);
        assert_eq!(gr_hopper.graphics_ve_id(ArchFamily::Hopper), Some(12));
        assert_eq!(gr_hopper.graphics_ve_id(ArchFamily::Blackwell1), Some(12));
        assert_eq!(gr_hopper.graphics_ve_id(ArchFamily::Turing), None);

        AccessCounterPacket::clear_valid_raw(&mut words);
        assert!(!AccessCounterPacket::is_valid_raw(&words));
    }
}
