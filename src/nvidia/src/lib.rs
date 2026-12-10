#![no_std]
#![forbid(unsafe_code)]
// Driver-wide lint policies, stated once here rather than sprinkled on 49
// items (the audit's [C] section). They are not "suppressions to revisit": each
// is a property of the code this driver is.
// - too_many_arguments: the HAL entry points mirror the original driver's
//   register-sequence signatures one-for-one; grouping the arguments would hide
//   that mapping, which is the point of the file.
// - large_enum_variant / result_large_err: the register-transcript and
//   ServiceError types are large by specification (a full MMIO trace).
// - type_complexity: the trait bounds name the real HAL generics.
// - manual_memcpy: the copy loops exist so the kernel build links no memcpy.
#![allow(clippy::too_many_arguments)]
#![allow(clippy::large_enum_variant)]
#![allow(clippy::result_large_err)]
#![allow(clippy::type_complexity)]
#![allow(clippy::manual_memcpy)]

mod discard;
pub mod le;
mod note;

pub mod backend_generation;
pub mod channels;
pub mod compute;
pub mod controls;
pub mod events;
pub mod fifo;
pub mod gpu_nice;
pub mod hardware;
pub mod hypervisor;
pub mod memory;
pub mod resources;

pub mod transport;

pub mod mmu;
pub mod rm;
pub mod rmapi;

pub mod gpu;

pub mod dma;
pub mod drm;
pub mod nvkms;

pub mod inventory;

pub mod device_resources;

pub mod device_share;

pub mod system_memory;

pub mod uvm;
pub mod vgpu_mediator;

pub mod profile;
