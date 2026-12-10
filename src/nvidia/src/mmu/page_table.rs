//! Common contract of the two unpublished 49-bit page-table trees.
//!
//! [`TableStore`] owns DMA-backed table pages and returns [`TablePins`] as its freeze proof;
//! [`Tree`] borrows a caller-provided pool and freezes in place. The trait keeps that
//! difference in associated types instead of erasing it: a single `freeze() -> Result<(), _>`
//! would drop the proof that keeps the DMA mappings alive while the GPU walks the tree.
//!
//! No method installs a GPU root, issues a TLB invalidate, or waits for work completion.
//! Freeze/thaw only guard CPU edits; the platform proves GPU quiescence outside this trait.
//!
//! [`TableStore`]: table_store::TableStore
//! [`TablePins`]: table_store::TablePins
//! [`Tree`]: arena_tables::Tree

use super::{arena_tables, table_store, Pte};

/// The shared state machine of an unpublished tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTableState {
    Uninitialized,
    Editable,
    Frozen,
    RecoveryRequired,
    Closing,
}

/// An unpublished, CPU-editable 49-bit page-table tree.
pub trait PageTable {
    type Error;
    /// Proof that the backing stays alive while frozen.
    type FreezeProof;
    /// Freeze failure retains the proof for explicit recovery.
    type FreezeError;
    /// Thaw failure returns the proof for retry.
    type ThawError;

    fn initialize(&mut self) -> Result<(), Self::Error>;
    /// The numerical DMA identity of the root; it has not been installed into any GPU.
    fn unpublished_root_address(&self) -> Result<u64, Self::Error>;
    fn table_count(&self) -> usize;
    fn state(&self) -> PageTableState;

    fn map_4k(&mut self, va: u64, pte: Pte) -> Result<(), Self::Error>;
    fn unmap_4k(&mut self, va: u64) -> Result<(), Self::Error>;
    fn sparsify_4k(&mut self, va: u64) -> Result<(), Self::Error>;
    fn inspect_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error>;
    fn inspect_addresses_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error>;

    fn recover(&mut self) -> Result<(), Self::Error>;
    fn freeze(&mut self) -> Result<Self::FreezeProof, Self::FreezeError>;
    fn thaw(&mut self, proof: Self::FreezeProof) -> Result<(), Self::ThawError>;
    fn drain(&mut self) -> Result<(), Self::Error>;
}

impl<B, const N: usize> PageTable for table_store::TableStore<B, N>
where
    B: crate::dma::CpuAccessBackend,
{
    type Error = table_store::Error;
    type FreezeProof = table_store::TablePins<N>;
    type FreezeError = table_store::PinFailure<N>;
    type ThawError = table_store::PinFailure<N>;

    fn initialize(&mut self) -> Result<(), Self::Error> {
        table_store::TableStore::initialize(self)
    }

    fn unpublished_root_address(&self) -> Result<u64, Self::Error> {
        table_store::TableStore::unpublished_root_address(self)
    }

    fn table_count(&self) -> usize {
        table_store::TableStore::table_count(self)
    }

    fn state(&self) -> PageTableState {
        match table_store::TableStore::state(self) {
            table_store::State::Uninitialized => PageTableState::Uninitialized,
            table_store::State::Editable => PageTableState::Editable,
            table_store::State::Frozen => PageTableState::Frozen,
            table_store::State::RecoveryRequired => PageTableState::RecoveryRequired,
            table_store::State::Closing => PageTableState::Closing,
        }
    }

    fn map_4k(&mut self, va: u64, pte: Pte) -> Result<(), Self::Error> {
        table_store::TableStore::map_4k(self, va, pte)
    }

    fn unmap_4k(&mut self, va: u64) -> Result<(), Self::Error> {
        table_store::TableStore::unmap_4k(self, va)
    }

    fn sparsify_4k(&mut self, va: u64) -> Result<(), Self::Error> {
        table_store::TableStore::sparsify_4k(self, va)
    }

    fn inspect_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error> {
        table_store::TableStore::inspect_4k(self, va)
    }

    fn inspect_addresses_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error> {
        table_store::TableStore::inspect_addresses_4k(self, va)
    }

    fn recover(&mut self) -> Result<(), Self::Error> {
        table_store::TableStore::recover(self)
    }

    fn freeze(&mut self) -> Result<Self::FreezeProof, Self::FreezeError> {
        table_store::TableStore::freeze(self)
    }

    fn thaw(&mut self, proof: Self::FreezeProof) -> Result<(), Self::ThawError> {
        table_store::TableStore::thaw(self, proof)
    }

    fn drain(&mut self) -> Result<(), Self::Error> {
        table_store::TableStore::drain(self)
    }
}

impl<'a, B> PageTable for arena_tables::Tree<'a, B>
where
    B: arena_tables::Pool,
{
    type Error = arena_tables::Error;
    type FreezeProof = ();
    type FreezeError = arena_tables::Error;
    type ThawError = arena_tables::Error;

    fn initialize(&mut self) -> Result<(), Self::Error> {
        arena_tables::Tree::initialize(self)
    }

    fn unpublished_root_address(&self) -> Result<u64, Self::Error> {
        arena_tables::Tree::root_address(self)
    }

    fn table_count(&self) -> usize {
        arena_tables::Tree::table_count(self)
    }

    fn state(&self) -> PageTableState {
        match arena_tables::Tree::state(self) {
            arena_tables::State::Uninitialized => PageTableState::Uninitialized,
            arena_tables::State::Editable => PageTableState::Editable,
            arena_tables::State::Frozen => PageTableState::Frozen,
            arena_tables::State::RecoveryRequired => PageTableState::RecoveryRequired,
            arena_tables::State::Closing => PageTableState::Closing,
        }
    }

    fn map_4k(&mut self, va: u64, pte: Pte) -> Result<(), Self::Error> {
        arena_tables::Tree::map_4k(self, va, pte)
    }

    fn unmap_4k(&mut self, va: u64) -> Result<(), Self::Error> {
        arena_tables::Tree::unmap_4k(self, va)
    }

    fn sparsify_4k(&mut self, va: u64) -> Result<(), Self::Error> {
        arena_tables::Tree::sparsify_4k(self, va)
    }

    fn inspect_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error> {
        arena_tables::Tree::inspect_4k(self, va)
    }

    fn inspect_addresses_4k(&mut self, va: u64) -> Result<[u64; 5], Self::Error> {
        arena_tables::Tree::inspect_addresses_4k(self, va)
    }

    fn recover(&mut self) -> Result<(), Self::Error> {
        arena_tables::Tree::recover(self)
    }

    fn freeze(&mut self) -> Result<Self::FreezeProof, Self::FreezeError> {
        arena_tables::Tree::freeze(self)
    }

    fn thaw(&mut self, _proof: Self::FreezeProof) -> Result<(), Self::ThawError> {
        arena_tables::Tree::thaw(self)
    }

    fn drain(&mut self) -> Result<(), Self::Error> {
        arena_tables::Tree::drain(self)
    }
}

/// Runs the state transitions through any [`PageTable`]: operations before
/// initialize fail, frozen refuses edits and a second freeze, thaw restores
/// edits, and drain returns to uninitialized. The caller starts after a drained
/// [`exercise`].
#[cfg(test)]
pub(crate) fn exercise_transitions<T: PageTable>(table: &mut T, va: u64, pte: Pte) {
    assert_eq!(table.state(), PageTableState::Uninitialized);
    assert!(table.map_4k(va, pte).is_err());
    assert!(table.inspect_4k(va).is_err());
    assert!(table.unpublished_root_address().is_err());
    if table.initialize().is_err() {
        panic!("initialize");
    }
    assert_eq!(table.state(), PageTableState::Editable);
    if table.map_4k(va, pte).is_err() {
        panic!("map");
    }
    let proof = match table.freeze() {
        Ok(proof) => proof,
        Err(_) => panic!("freeze"),
    };
    assert_eq!(table.state(), PageTableState::Frozen);
    assert!(table.map_4k(va, pte).is_err());
    assert!(table.unmap_4k(va).is_err());
    assert!(table.inspect_4k(va).is_err());
    assert!(table.freeze().is_err());
    if table.thaw(proof).is_err() {
        panic!("thaw");
    }
    assert_eq!(table.state(), PageTableState::Editable);
    if table.unmap_4k(va).is_err() {
        panic!("unmap after thaw");
    }
    if table.drain().is_err() {
        panic!("drain");
    }
    assert_eq!(table.state(), PageTableState::Uninitialized);
    assert!(table.map_4k(va, pte).is_err());
    assert!(table.freeze().is_err());
}

/// Runs the editing/freeze contract through any [`PageTable`]. Used by the two
/// implementations' tests; errors are mapped to `()` because the concrete error types
/// intentionally differ.
#[cfg(test)]
pub(crate) fn exercise<T: PageTable>(table: &mut T, va: u64, pte: Pte) -> Result<(), ()> {
    if table.initialize().is_err() {
        panic!("initialize");
    }
    if table.map_4k(va, pte).is_err() {
        panic!("map_4k");
    }
    if table.inspect_4k(va).is_err() {
        panic!("inspect_4k");
    }
    if table.inspect_addresses_4k(va).is_err() {
        panic!("inspect_addresses_4k");
    }
    if table.unmap_4k(va).is_err() {
        panic!("unmap_4k");
    }
    if table.sparsify_4k(va).is_err() {
        panic!("sparsify_4k");
    }
    if table.recover().is_err() {
        panic!("recover");
    }
    let proof = match table.freeze() {
        Ok(proof) => proof,
        Err(_) => panic!("freeze"),
    };
    if table.thaw(proof).is_err() {
        panic!("thaw");
    }
    if table.drain().is_err() {
        panic!("drain");
    }
    Ok(())
}
