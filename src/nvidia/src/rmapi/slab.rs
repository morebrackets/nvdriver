//! Safe `no_std` growable slot table (`Slab<T, CAP, A>`) and dynamic vector (`DynVec<T, A>`)
//! for RM API object tables.
//!
//! Zero `unsafe` code and zero dependency on `extern crate alloc` in kernel builds (avoiding
//! sysroot `RtLibUseGOT` GOT relocations): kernel builds plug in a `kvzalloc`/`kvfree`
//! backend (`RmAlloc`) from `rmapi_node.rs`, while host unit tests default to `HostAlloc`
//! backed by `std::vec::Vec`.
//!
//! When `CAP == 0` (production kernel node), tables grow without any static cap; when
//! `CAP > 0` (unit tests asserting table-full behavior), growth stops at `CAP` slots.
#[cfg(test)]
extern crate std;

use core::ops::{Deref, DerefMut, Index, IndexMut};
use core::slice;

/// Backing slot storage for `Slab<T, CAP, A>`.
pub trait SlotStorage<T>: Sized {
    const EMPTY: Self;
    fn as_slice(&self) -> &[Option<T>];
    fn as_mut_slice(&mut self) -> &mut [Option<T>];
    fn push_none(&mut self) -> Option<usize>;
}

/// Backing contiguous vector storage for `DynVec<T, A>`.
pub trait VecStorage<T>: Sized {
    const EMPTY: Self;
    fn as_slice(&self) -> &[T];
    fn as_mut_slice(&mut self) -> &mut [T];
    fn clear(&mut self);
    fn try_push(&mut self, value: T) -> bool;
}

/// Pluggable allocator family providing dynamic storage for all RM tables.
pub trait RmAlloc {
    type Slots<T>: SlotStorage<T>;
    type Vec<T>: VecStorage<T>;
}

/// Fallback zero-sized allocator used only when compiling `nv_rs_core` as a standalone
/// `no_std` library without a concrete kernel allocator.
#[cfg(not(test))]
pub struct NoAlloc;

#[cfg(not(test))]
pub struct EmptySlots<T>(core::marker::PhantomData<T>);
#[cfg(not(test))]
pub struct EmptyVec<T>(core::marker::PhantomData<T>);

#[cfg(not(test))]
impl<T> SlotStorage<T> for EmptySlots<T> {
    const EMPTY: Self = Self(core::marker::PhantomData);
    #[inline]
    fn as_slice(&self) -> &[Option<T>] {
        &[]
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [Option<T>] {
        &mut []
    }
    #[inline]
    fn push_none(&mut self) -> Option<usize> {
        None
    }
}

#[cfg(not(test))]
impl<T> VecStorage<T> for EmptyVec<T> {
    const EMPTY: Self = Self(core::marker::PhantomData);
    #[inline]
    fn as_slice(&self) -> &[T] {
        &[]
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [T] {
        &mut []
    }
    #[inline]
    fn clear(&mut self) {}
    #[inline]
    fn try_push(&mut self, _value: T) -> bool {
        false
    }
}

#[cfg(not(test))]
impl RmAlloc for NoAlloc {
    type Slots<T> = EmptySlots<T>;
    type Vec<T> = EmptyVec<T>;
}

#[cfg(test)]
pub struct HostAlloc;

#[cfg(test)]
impl<T> SlotStorage<T> for std::vec::Vec<Option<T>> {
    const EMPTY: Self = Self::new();
    #[inline]
    fn as_slice(&self) -> &[Option<T>] {
        self.as_slice()
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [Option<T>] {
        self.as_mut_slice()
    }
    #[inline]
    fn push_none(&mut self) -> Option<usize> {
        self.try_reserve(1).ok()?;
        let idx = self.len();
        self.push(None);
        Some(idx)
    }
}

#[cfg(test)]
impl<T> VecStorage<T> for std::vec::Vec<T> {
    const EMPTY: Self = Self::new();
    #[inline]
    fn as_slice(&self) -> &[T] {
        self.as_slice()
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
    #[inline]
    fn clear(&mut self) {
        std::vec::Vec::clear(self);
    }
    #[inline]
    fn try_push(&mut self, value: T) -> bool {
        if self.try_reserve(1).is_err() {
            return false;
        }
        self.push(value);
        true
    }
}

#[cfg(test)]
impl RmAlloc for HostAlloc {
    type Slots<T> = std::vec::Vec<Option<T>>;
    type Vec<T> = std::vec::Vec<T>;
}

#[cfg(test)]
pub type DefaultAlloc = HostAlloc;
#[cfg(not(test))]
pub type DefaultAlloc = NoAlloc;

/// Growable slot table with optional compile-time cap (`CAP == 0` means unbounded).
pub struct Slab<T, const CAP: usize = 0, A: RmAlloc = DefaultAlloc> {
    slots: A::Slots<T>,
}

impl<T, const CAP: usize, A: RmAlloc> Default for Slab<T, CAP, A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const CAP: usize, A: RmAlloc> Slab<T, CAP, A> {
    pub const fn new() -> Self {
        Self {
            slots: A::Slots::<T>::EMPTY,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.slots.as_slice().len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slots.as_slice().is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[Option<T>] {
        self.slots.as_slice()
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [Option<T>] {
        self.slots.as_mut_slice()
    }

    #[inline]
    pub fn iter(&self) -> slice::Iter<'_, Option<T>> {
        self.slots.as_slice().iter()
    }

    #[inline]
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, Option<T>> {
        self.slots.as_mut_slice().iter_mut()
    }

    #[inline]
    pub fn count(&self) -> usize {
        self.slots.as_slice().iter().flatten().count()
    }

    /// Whether at least one more element can be inserted (respecting `CAP` when non-zero).
    #[inline]
    pub fn has_room(&self) -> bool {
        CAP == 0
            || self.slots.as_slice().len() < CAP
            || self.slots.as_slice().iter().any(Option::is_none)
    }

    /// Number of additional slots available up to `max_report` (useful when `CAP == 0`).
    #[inline]
    pub fn free_slots_capped(&self, max_report: usize) -> usize {
        if CAP == 0 {
            return max_report;
        }
        let s = self.slots.as_slice();
        let free = CAP.saturating_sub(s.len()) + s.iter().filter(|slot| slot.is_none()).count();
        free.min(max_report)
    }

    /// Returns the index of a free (`None`) slot, growing the backing slab if needed.
    /// Returns `None` if `CAP != 0` is reached or memory allocation fails.
    pub fn alloc_slot(&mut self) -> Option<usize> {
        self.alloc_slot_from(0)
    }

    /// Like `alloc_slot`, but begins searching for a free (`None`) slot at `start_hint`
    /// so multi-segment allocations avoid quadratic rescans over already-filled slots.
    pub fn alloc_slot_from(&mut self, start_hint: usize) -> Option<usize> {
        let slice = self.slots.as_slice();
        let start = start_hint.min(slice.len());
        if let Some(rel) = slice[start..].iter().position(Option::is_none) {
            return Some(start + rel);
        }
        if CAP != 0 && slice.len() >= CAP {
            return None;
        }
        self.slots.push_none()
    }

    /// Inserts `value` into a free slot (growing if needed) and returns its index.
    pub fn insert(&mut self, value: T) -> Option<usize> {
        let idx = self.alloc_slot()?;
        self.slots.as_mut_slice()[idx] = Some(value);
        Some(idx)
    }

    /// Reserves space and returns a mutable reference to a free (`None`) slot.
    pub fn ensure_slot(&mut self) -> Option<&mut Option<T>> {
        let idx = self.alloc_slot()?;
        Some(&mut self.slots.as_mut_slice()[idx])
    }
}

impl<T, const CAP: usize, A: RmAlloc> Deref for Slab<T, CAP, A> {
    type Target = [Option<T>];
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.slots.as_slice()
    }
}

impl<T, const CAP: usize, A: RmAlloc> DerefMut for Slab<T, CAP, A> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.slots.as_mut_slice()
    }
}

impl<T, const CAP: usize, A: RmAlloc> Index<usize> for Slab<T, CAP, A> {
    type Output = Option<T>;
    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.slots.as_slice()[index]
    }
}

impl<T, const CAP: usize, A: RmAlloc> IndexMut<usize> for Slab<T, CAP, A> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.slots.as_mut_slice()[index]
    }
}

/// Safe growable vector wrapper with fallible `try_push` (no OOM panic).
pub struct DynVec<T, A: RmAlloc = DefaultAlloc> {
    items: A::Vec<T>,
}

impl<T, A: RmAlloc> Default for DynVec<T, A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, A: RmAlloc> DynVec<T, A> {
    pub const fn new() -> Self {
        Self {
            items: A::Vec::<T>::EMPTY,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.items.as_slice().len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.as_slice().is_empty()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.items.clear();
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        self.items.as_slice()
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.items.as_mut_slice()
    }

    #[inline]
    pub fn iter(&self) -> slice::Iter<'_, T> {
        self.items.as_slice().iter()
    }

    #[inline]
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, T> {
        self.items.as_mut_slice().iter_mut()
    }

    pub fn try_push(&mut self, value: T) -> bool {
        self.items.try_push(value)
    }
}

impl<T, A: RmAlloc> Deref for DynVec<T, A> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.items.as_slice()
    }
}

impl<T, A: RmAlloc> DerefMut for DynVec<T, A> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.items.as_mut_slice()
    }
}

impl<T, A: RmAlloc> Index<usize> for DynVec<T, A> {
    type Output = T;
    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.items.as_slice()[index]
    }
}

impl<T, A: RmAlloc> IndexMut<usize> for DynVec<T, A> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.items.as_mut_slice()[index]
    }
}
