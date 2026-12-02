//! Minimal GP106 ACR/PMU framebuffer ownership, independent of GR software objects.
//!
//! No compression, user BOs, runlists, GR contexts or BAR page tables are created
//! here. Requests use 4 KiB pages and share one owned pool. The caller has handed
//! off Linux framebuffer ownership and completed memory POST; capacity discovery
//! alone does not prove either condition. Existing WPR remains excluded.
use super::{placement as p, vram};
use core::sync::atomic::{AtomicU64, Ordering};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
/// Maximum VGA framebuffer extent checked by `_nv044084rm` (256 KiB).
pub const VGA_BYTES: u64 = 0x40000;

pub struct Heap<const N: usize = 8> {
    owner: u64,
    bytes: u64,
    pool: p::InternalHeap<N>,
}
pub struct Allocation {
    owner: u64,
    allocation: p::Allocation,
}
impl Allocation {
    pub const fn address(&self) -> u64 {
        self.allocation.address
    }
    pub const fn bytes(&self) -> u64 {
        self.allocation.bytes
    }
}
impl<const N: usize> Heap<N> {
    pub const fn empty() -> Self {
        Self {
            owner: 0,
            bytes: 0,
            pool: p::InternalHeap::empty(),
        }
    }
    /// The runtime owner initializes its pool in place. It must retire all
    /// previous allocations before reinitializing; tokens carry a fresh owner.
    pub fn initialize(&mut self, facts: vram::Discovered) -> Result<(), p::Error> {
        self.initialize_ranges(facts.bytes(), facts.protected())
    }
    /// Build an unpublished pool from actual local-memory discovery. The VGA
    /// range stays unavailable without introducing a display init dependency.
    /// No guessed top-of-memory reservation or fixed 16/32 GiB bound is used.
    pub fn new(facts: vram::Discovered) -> Result<Self, p::Error> {
        Self::from_ranges(facts.bytes(), facts.protected())
    }
    fn from_ranges(bytes: u64, protected: [Option<vram::Range>; 2]) -> Result<Self, p::Error> {
        let mut heap = Self::empty();
        heap.initialize_ranges(bytes, protected)?;
        Ok(heap)
    }
    fn initialize_ranges(
        &mut self,
        bytes: u64,
        protected: [Option<vram::Range>; 2],
    ) -> Result<(), p::Error> {
        self.owner = 0;
        self.bytes = 0;
        self.pool.initialize(VGA_BYTES, bytes)?;
        for range in protected.into_iter().flatten() {
            self.pool.exclude(range.start, range.end)?;
        }
        let owner = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| p::Error::Capacity)?;
        self.owner = owner;
        self.bytes = bytes;
        Ok(())
    }
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn free_ranges(&self) -> &[(u64, u64)] {
        self.pool.free_ranges()
    }
    pub fn allocate(&mut self, bytes: u64, alignment: u64) -> Result<Allocation, p::Error> {
        if self.owner == 0 {
            return Err(p::Error::Foreign);
        }
        self.pool
            .allocate(p::Request {
                size: bytes,
                alignment,
                small_pages: true,
            })
            .map(|allocation| Allocation {
                owner: self.owner,
                allocation,
            })
    }
    pub fn release(&mut self, allocation: Allocation) -> Result<(), (p::Error, Allocation)> {
        if allocation.owner != self.owner {
            return Err((p::Error::Foreign, allocation));
        }
        self.pool
            .release(allocation.allocation)
            .map_err(|error| (error, allocation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_pool_uses_six_gib_and_excludes_existing_wpr() {
        let mut heap = Heap::<8>::from_ranges(
            6 << 30,
            [
                Some(vram::Range {
                    start: 0x40000000,
                    end: 0x42000000,
                }),
                Some(vram::Range {
                    start: 0x17ff00000,
                    end: 0x180000000,
                }),
            ],
        )
        .unwrap();
        assert_eq!(heap.bytes(), 6 << 30);
        let before = heap.pool;
        let wpr = heap.allocate(0xe0000, 0x20000).unwrap();
        assert!(wpr.address() + wpr.bytes() <= 0x17ff00000);
        let instance = heap.allocate(0x1000, 0x1000).unwrap();
        assert!(instance.address() >= VGA_BYTES);
        assert!(instance.address() + instance.bytes() <= wpr.address());
        heap.release(instance)
            .unwrap_or_else(|_| panic!("instance release"));
        heap.release(wpr).unwrap_or_else(|_| panic!("WPR release"));
        assert_eq!(heap.pool, before);
    }
    #[test]
    fn exhaustion_does_not_enter_protected_memory_or_another_owner() {
        let mut first = Heap::<4>::from_ranges(
            0x100000,
            [
                Some(vram::Range {
                    start: 0x80000,
                    end: 0x100000,
                }),
                None,
            ],
        )
        .unwrap();
        let mut second = Heap::<4>::from_ranges(0x100000, [None, None]).unwrap();
        let allocation = first.allocate(0x40000, 0x1000).unwrap();
        assert_eq!(
            (allocation.address(), allocation.bytes()),
            (0x40000, 0x40000)
        );
        assert!(matches!(first.allocate(1, 0x1000), Err(p::Error::NoSpace)));
        let (error, allocation) = second.release(allocation).err().unwrap();
        assert_eq!(error, p::Error::Foreign);
        first
            .release(allocation)
            .unwrap_or_else(|_| panic!("owner release"));
    }
}
