//! Owned CPU-only PF-monolithic GPU constructor, original005722/005825 metadata
//! and030237->030235 software bodies. This constructs the GPU base object, not
//! its later engine graph or StatePreInit/Init/Load and never proves GPU-ready.
use super::RuntimeVariant;
use core::num::NonZeroU64;
use nv_rs_abi::NvStatus;
pub const GPU_BYTES: usize = 0x6e70;
/// Highest byte any fixed-offset PF image reader touches: the timer link at
/// `0x1f60..0x1f68`, the simulation/emulation flags at `0x4de2`, the
/// adapter-start reader at `0x6d29`, and the PMU policy field at `0x6d59`.
pub const REQUIRED_IMAGE_BYTES: usize = 0x6d5a;
#[derive(Clone, Copy)]
enum Value {
    Gpu(u64),
    Constant(u64),
}
#[derive(Clone, Copy)]
struct Store {
    offset: u16,
    width: u8,
    value: Value,
}
include!("pf_constructor_metadata.rs");
include!("gp106_pf_metadata.rs");
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub architecture: u32,
    pub implementation: u32,
    pub hidrev: u32,
    pub tegra_type: u32,
    pub runtime: RuntimeVariant,
    pub display_ip_version: u32,
}
/// Inputs available only from the normal Linux PCI attachment route. SOC/IGPU
/// attach paths must use their own actual hal-factor derivation.
pub struct PciSelection {
    pub boot42: u32,
    pub boot4: u32,
    /// Required exactly when BOOT4 virtualization type equals1.
    pub virtualization_8f020: Option<u32>,
    pub linux_is_virtfn: bool,
}
impl Profile {
    /// Original031364 normal-PCI legacy selection +031399 factor decoding.
    /// Conservative Linux VF rejection is additional; it never selects another
    /// mode. BOOT42 arch14 is below16, so original firmware-request policy still
    /// selects legacy3 for a physical device. Display IP is literal0 at ctor.
    pub fn from_normal_pci(input: &PciSelection) -> Result<Self, NvStatus> {
        if input.linux_is_virtfn
            || !matches!(
                ((input.boot42 >> 24) & 63, (input.boot42 >> 20) & 15),
                (0x14, 0) | (0x13, 6)
            )
        {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let virtual_device = match (input.boot4 >> 16) & 3 {
            2 => true,
            1 => {
                let value = (input.virtualization_8f020.ok_or(NvStatus(0x40))? >> 12) & 3;
                value.wrapping_sub(1) > 2
            }
            _ => false,
        };
        if virtual_device {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(Self {
            architecture: (input.boot42 >> 24) & 63,
            implementation: (input.boot42 >> 20) & 15,
            hidrev: 0,
            tegra_type: 0,
            runtime: RuntimeVariant::PfMonolithic,
            display_ip_version: 0,
        })
    }
}
/// Constructor identity fields from actual adapter/registry ownership. Naming
/// preserves raw offsets until full caller semantic provenance is recovered.
pub struct Identity {
    pub word_c9c: u32,
    pub word_ca8: u32,
    pub owner_9d0: u64,
    pub uuid: Option<[u8; 16]>,
}
pub trait Io {
    /// Clear the actual owned6e70-byte CPU GPU allocation, not hardware state.
    fn zero_gpu(&mut self) -> Result<(), NvStatus>;
    fn store_gpu(&mut self, offset: u16, width: u8, value: u64) -> Result<(), NvStatus>;
    /// Allocate and retain CPU storage even when a later call fails. None is an
    /// actual allocation failure; unavailable ownership is outer Err.
    fn allocate(&mut self, bytes: u32) -> Result<Option<NonZeroU64>, NvStatus>;
    fn zero_allocation(&mut self, address: NonZeroU64, bytes: u32) -> Result<(), NvStatus>;
    fn scratch_failure_diagnostic(&mut self) -> Result<(), NvStatus>;
}
#[derive(Debug)]
pub struct Constructed {
    base: NonZeroU64,
    profile: Profile,
}
impl Constructed {
    pub fn base(&self) -> NonZeroU64 {
        self.base
    }
    pub fn profile(&self) -> Profile {
        self.profile
    }
}
#[derive(Debug)]
pub enum Outcome {
    Constructed(Constructed),
    AllocationFailure,
}
fn list<B: Io>(io: &mut B, base: u16) -> Result<(), NvStatus> {
    for offset in (0..0x18).step_by(8) {
        io.store_gpu(base + offset, 64, 0)?;
    }
    io.store_gpu(base + 0x18, 64, 0x0600bfd0)?;
    io.store_gpu(base + 0x20, 32, 0x10)?;
    io.store_gpu(base + 0x14, 32, 0xfffffff0)
}
fn container<B: Io>(io: &mut B, base: u16, size: u32) -> Result<(), NvStatus> {
    io.store_gpu(base, 64, 0)?;
    io.store_gpu(base + 8, 64, 0)?;
    io.store_gpu(base + 0x10, 64, 0x0600bfd0)?;
    io.store_gpu(base + 0x18, 32, 0x10)?;
    io.store_gpu(base + 8, 32, 0xffffffd8)?;
    io.store_gpu(base + 0x20, 32, u64::from(size))?;
    io.store_gpu(base + 0x28, 32, u64::from(size))?;
    io.store_gpu(base + 0x24, 32, 0)
}
/// Caller supplies a retained logical CPU image base, never a dereferenceable
/// native RM object. Only the recovered GV100 and GP106 legacy PF profiles are supported;
/// other actual runtime/chip modes explicitly require their own construction.
pub fn construct<B: Io>(
    io: &mut B,
    base: NonZeroU64,
    profile: Profile,
    identity: &Identity,
) -> Result<Outcome, NvStatus> {
    let metadata = match profile {
        Profile {
            architecture: 0x14,
            implementation: 0,
            hidrev: 0,
            tegra_type: 0,
            runtime: RuntimeVariant::PfMonolithic,
            display_ip_version: 0,
        } => GV100_PF_METADATA,
        Profile {
            architecture: 0x13,
            implementation: 6,
            hidrev: 0,
            tegra_type: 0,
            runtime: RuntimeVariant::PfMonolithic,
            display_ip_version: 0,
        } => GP106_PF_METADATA,
        _ => return Err(NvStatus::NOT_SUPPORTED),
    };
    base.get()
        .checked_add(GPU_BYTES as u64)
        .ok_or(NvStatus(0x40))?;
    io.zero_gpu()?;
    // Original006647 zeroedroot/flags0 form. Rust retains the parent owner;
    // no native intrusive parent link or original C++ object is required.
    for entry in metadata {
        let value = match entry.value {
            Value::Constant(value) => value,
            Value::Gpu(offset) => base.get().checked_add(offset).ok_or(NvStatus(0x40))?,
        };
        io.store_gpu(entry.offset, entry.width, value)?;
    }
    // All four original003368 base constructors execute return0. The retained
    // metadata contains their actual selected class links and HAL fields.
    io.store_gpu(0x9d0, 64, identity.owner_9d0)?;
    io.store_gpu(0xc9c, 32, u64::from(identity.word_c9c))?;
    io.store_gpu(0xca8, 32, u64::from(identity.word_ca8))?;
    io.store_gpu(0xca4, 32, u64::from(identity.word_ca8))?;
    io.store_gpu(0xcd9, 8, 0)?;
    if let Some(uuid) = identity.uuid {
        for (index, value) in uuid.iter().enumerate() {
            io.store_gpu(0xcbd + index as u16, 8, u64::from(*value))?;
        }
        io.store_gpu(0xcbc, 8, 1)?;
    }
    // Original049713 is return-only, not an unresolved OS identity operation.
    list(io, 0x53c0)?;
    list(io, 0x5390)?;
    container(io, 0x5320, 0x28)?;
    container(io, 0x5358, 0x30)?;
    io.store_gpu(0xce8, 32, 0x10)?;
    for offset in [0x5448, 0x5458] {
        io.store_gpu(offset, 64, 0)?;
        io.store_gpu(offset + 8, 32, 0xffffffff)?;
    }
    let scratch = io.allocate(0xa0)?;
    io.store_gpu(0x53e8, 64, scratch.map_or(0, NonZeroU64::get))?;
    if scratch.is_none() {
        io.scratch_failure_diagnostic()?;
        return Ok(Outcome::AllocationFailure);
    }
    // Selected GPU+a0=_nv030235 repeats these list initializations.
    list(io, 0x53c0)?;
    list(io, 0x5390)?;
    let private = io.allocate(0x2c)?;
    io.store_gpu(0x6b48, 64, private.map_or(0, NonZeroU64::get))?;
    let Some(private) = private else {
        return Ok(Outcome::AllocationFailure);
    };
    io.zero_allocation(private, 0x2c)?;
    Ok(Outcome::Constructed(Constructed { base, profile }))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};
    const BASE: u64 = 0x24000000;
    include!("pf_constructor_original_vectors.rs");
    struct Backend {
        gpu: Vec<u8>,
        arena: Vec<u8>,
        next: u64,
        allocations: u32,
        fail: u32,
        diagnostic: bool,
    }
    impl Io for Backend {
        fn zero_gpu(&mut self) -> Result<(), NvStatus> {
            self.gpu.fill(0);
            Ok(())
        }
        fn store_gpu(&mut self, offset: u16, width: u8, value: u64) -> Result<(), NvStatus> {
            let offset = usize::from(offset);
            let bytes = usize::from(width / 8);
            self.gpu[offset..offset + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
            Ok(())
        }
        fn allocate(&mut self, bytes: u32) -> Result<Option<NonZeroU64>, NvStatus> {
            let i = self.allocations;
            self.allocations += 1;
            if i == self.fail {
                return Ok(None);
            }
            let pointer = self.next;
            self.next += u64::from(bytes).next_multiple_of(16);
            Ok(NonZeroU64::new(pointer))
        }
        fn zero_allocation(&mut self, address: NonZeroU64, bytes: u32) -> Result<(), NvStatus> {
            let offset = (address.get() - BASE - 0x10000) as usize;
            self.arena[offset..offset + bytes as usize].fill(0);
            Ok(())
        }
        fn scratch_failure_diagnostic(&mut self) -> Result<(), NvStatus> {
            self.diagnostic = true;
            Ok(())
        }
    }
    include!("gp106_pf_tests.rs");
    #[test]
    fn actual_full_original_constructor_metadata_identity_lists_allocations_match() {
        let profile = Profile::from_normal_pci(&PciSelection {
            boot42: 0x14000000,
            boot4: 0,
            virtualization_8f020: None,
            linux_is_virtfn: false,
        })
        .unwrap();
        for &(case, hash, status, allocations) in ORIGINAL_CONSTRUCTOR_VECTORS {
            let mut b = Backend {
                gpu: vec![0xa7; GPU_BYTES],
                arena: vec![if case & 1 != 0 { 0xa5 } else { 0 }; 0xcc],
                next: BASE + 0x10000,
                allocations: 0,
                fail: [0, 1, 99, 99][case as usize % 4],
                diagnostic: false,
            };
            let identity = Identity {
                word_c9c: case,
                word_ca8: case * 17,
                owner_9d0: BASE + 0x30000,
                uuid: if case & 2 != 0 {
                    Some(core::array::from_fn(|i| (case + i as u32) as u8))
                } else {
                    None
                },
            };
            let result =
                construct(&mut b, NonZeroU64::new(BASE).unwrap(), profile, &identity).unwrap();
            assert_eq!(
                if matches!(result, Outcome::Constructed(_)) {
                    0
                } else {
                    0x51
                },
                status,
                "case{case}"
            );
            assert_eq!(b.allocations, allocations, "case{case}");
            assert_eq!(b.diagnostic, b.fail == 0);
            let h = b
                .gpu
                .iter()
                .chain(b.arena.iter())
                .fold(14695981039346656037u64, |h, v| {
                    (h ^ u64::from(*v)).wrapping_mul(1099511628211)
                });
            assert_eq!(h, hash, "case{case}");
        }
    }
    #[test]
    fn original_pci_virtual_predicate_and_explicit_profile_boundaries() {
        for kind in 0..4 {
            for secondary in 0..4 {
                let input = PciSelection {
                    boot42: 0x14000000,
                    boot4: kind << 16,
                    virtualization_8f020: Some(secondary << 12),
                    linux_is_virtfn: false,
                };
                assert_eq!(
                    Profile::from_normal_pci(&input).is_ok(),
                    kind != 2 && (kind != 1 || secondary != 0)
                );
                assert!(Profile::from_normal_pci(&PciSelection {
                    linux_is_virtfn: true,
                    ..input
                })
                .is_err());
            }
        }
        assert_eq!(
            Profile::from_normal_pci(&PciSelection {
                boot42: 0x14000000,
                boot4: 1 << 16,
                virtualization_8f020: None,
                linux_is_virtfn: false
            }),
            Err(NvStatus(0x40))
        );
        assert!(Profile::from_normal_pci(&PciSelection {
            boot42: 0x16000000,
            boot4: 0,
            virtualization_8f020: None,
            linux_is_virtfn: false
        })
        .is_err());
    }
    #[test]
    fn required_image_covers_every_fixed_offset() {
        let required = REQUIRED_IMAGE_BYTES;
        let image = GPU_BYTES;
        assert!(required > 0x1f60 + 8);
        assert!(required > 0x4de2);
        assert!(required > 0x6d29);
        assert!(required > 0x6d59);
        assert!(required <= image);
    }
}
