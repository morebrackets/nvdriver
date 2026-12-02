//! Linux `nvidia-drm` (GEM/PRIME/KMS) & `nvidia-peermem` RDMA Compatibility State.
//!
//! Provides the core Rust state machines for:
//! - DRM GEM handle table & PRIME dma-buf export/import (`DRM_IOCTL_NVIDIA_GEM_*`),
//! - Atomic KMS framebuffer commit tracking (`drm_framebuffer` -> `NVDisplay` head),
//! - Legacy MOFED `nvidia-peermem` (`ib_register_peer_memory_client`) BAR1 page registration
//!   backed by our native `dmabuf_p2p` BAR1 physical bus addresses.

use nv_rs_abi::NvStatus;

/// One DRM GEM object backed by GPU VRAM or imported via PRIME dma-buf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrmGemObject {
    pub handle: u32,
    pub size_bytes: u64,
    pub bar1_offset: u64,
    pub prime_fd: Option<i32>,
    pub pitch_bytes: u32,
}

/// Core `nvidia-drm` GEM/PRIME/KMS manager (fixed 32-object table, zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrmKmsManager {
    pub modeset_enabled: bool,
    pub fbdev_enabled: bool,
    pub next_handle: u32,
    pub active_fb_handle: [u32; 4],
    pub objects: [Option<DrmGemObject>; 32],
}

impl Default for DrmKmsManager {
    fn default() -> Self {
        Self::new(true)
    }
}

impl DrmKmsManager {
    pub const fn new(modeset_enabled: bool) -> Self {
        Self {
            modeset_enabled,
            fbdev_enabled: false,
            next_handle: 1,
            active_fb_handle: [0; 4],
            objects: [None; 32],
        }
    }

    /// Allocates a GEM buffer object backed by `bar1_offset`..`+size_bytes`.
    pub fn gem_create(
        &mut self,
        bar1_offset: u64,
        size_bytes: u64,
        pitch_bytes: u32,
    ) -> Result<u32, NvStatus> {
        if size_bytes == 0 || (size_bytes & 0xfff) != 0 {
            return Err(NvStatus(0x1f));
        }
        for slot in self.objects.iter_mut() {
            if slot.is_none() {
                let h = self.next_handle;
                self.next_handle = self.next_handle.wrapping_add(1).max(1);
                *slot = Some(DrmGemObject {
                    handle: h,
                    size_bytes,
                    bar1_offset,
                    prime_fd: None,
                    pitch_bytes,
                });
                return Ok(h);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Attaches a PRIME dma-buf fd to GEM `handle`.
    pub fn prime_attach_fd(&mut self, handle: u32, fd: i32) -> NvStatus {
        if fd < 0 {
            return NvStatus(0x1f);
        }
        for slot in self.objects.iter_mut() {
            if let Some(obj) = slot.as_mut() {
                if obj.handle == handle {
                    obj.prime_fd = Some(fd);
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }

    /// Commits a GEM framebuffer handle to display `head` (`0..4`).
    pub fn atomic_commit_head(&mut self, head: u8, handle: u32) -> NvStatus {
        if !self.modeset_enabled || (head as usize) >= self.active_fb_handle.len() {
            return NvStatus(0x56);
        }
        let exists = self
            .objects
            .iter()
            .flatten()
            .any(|obj| obj.handle == handle);
        if !exists {
            return NvStatus(0x57);
        }
        self.active_fb_handle[head as usize] = handle;
        NvStatus::OK
    }
}

/// One `nvidia-peermem` InfiniBand RDMA peer-memory registration (`ib_peer_memory_client`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeermemRegistration {
    pub ticket: u64,
    pub bar1_phys: u64,
    pub size_bytes: u64,
    pub page_size: u32,
}

/// Legacy MOFED `nvidia-peermem` RDMA registration tracker (zero heap, 16 active MRs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeermemRegistry {
    pub client_registered: bool,
    pub next_ticket: u64,
    pub registrations: [Option<PeermemRegistration>; 16],
}

impl Default for PeermemRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PeermemRegistry {
    pub const fn new() -> Self {
        Self {
            client_registered: true,
            next_ticket: 1,
            registrations: [None; 16],
        }
    }

    /// Registers a 64 KiB-aligned GPU BAR1 region for RDMA HCA direct access.
    pub fn get_pages(&mut self, bar1_phys: u64, size_bytes: u64) -> Result<u64, NvStatus> {
        if !self.client_registered
            || size_bytes == 0
            || (bar1_phys & 0xffff) != 0
            || (size_bytes & 0xffff) != 0
        {
            return Err(NvStatus(0x1f));
        }
        for slot in self.registrations.iter_mut() {
            if slot.is_none() {
                let ticket = self.next_ticket;
                self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
                *slot = Some(PeermemRegistration {
                    ticket,
                    bar1_phys,
                    size_bytes,
                    page_size: 65536,
                });
                return Ok(ticket);
            }
        }
        Err(NvStatus(0x1a))
    }

    /// Releases a registered RDMA peer-memory region.
    pub fn put_pages(&mut self, ticket: u64) -> NvStatus {
        for slot in self.registrations.iter_mut() {
            if let Some(reg) = *slot {
                if reg.ticket == ticket {
                    *slot = None;
                    return NvStatus::OK;
                }
            }
        }
        NvStatus(0x57)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drm_gem_prime_kms_and_peermem_rdma_work() {
        let mut drm = DrmKmsManager::new(true);
        let h = drm.gem_create(0x10_0000, 8 * 1024 * 1024, 7680).unwrap();
        assert_eq!(drm.prime_attach_fd(h, 9), NvStatus::OK);
        assert_eq!(drm.atomic_commit_head(0, h), NvStatus::OK);
        assert_eq!(drm.active_fb_handle[0], h);

        let mut peer = PeermemRegistry::new();
        let t = peer.get_pages(0x3800_0000_0000, 1024 * 1024).unwrap();
        assert_eq!(peer.put_pages(t), NvStatus::OK);
        assert_eq!(peer.put_pages(t), NvStatus(0x57));
    }
}
