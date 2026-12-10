//! Scalable unpublished format2 tables with externally retained metadata.
//! No table/node arrays cross a return ABI or occupy the kernel stack. The
//! platform owns stable metadata allocations and real coherent page tokens.
use super::{
    encode_pte, encode_volta_dual, encode_volta_pde, leaf_entry_offset, level_entry_offset,
    Aperture, Architecture, Pte, K4, LEVEL_SHIFTS,
};
use crate::dma::BackendError;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    State,
    Capacity,
    Conflict,
    NotMapped,
    Mmu(super::Error),
    Backend(BackendError),
}
impl From<super::Error> for Error {
    fn from(e: super::Error) -> Self {
        Self::Mmu(e)
    }
}
impl From<BackendError> for Error {
    fn from(e: BackendError) -> Self {
        Self::Backend(e)
    }
}
pub struct AllocationFailure<P> {
    pub error: BackendError,
    pub retained: Option<P>,
}
/// CPU access exists only during unpublished construction/recovery. This proof
/// cannot be created by outside callers or issued while the tree is frozen.
pub struct CpuPage<'a, P> {
    page: &'a P,
}
impl<P> CpuPage<'_, P> {
    pub fn page(&self) -> &P {
        self.page
    }
}
pub trait Pool {
    type Page;
    /// Failure retains any partially allocated/mapped page in the error.
    fn allocate(&mut self) -> Result<Self::Page, AllocationFailure<Self::Page>>;
    /// Failure must retain the page and its remaining backing/mapping tokens.
    fn release(&mut self, page: &mut Self::Page) -> Result<(), BackendError>;
    fn address(&self, page: &Self::Page) -> Result<u64, BackendError>;
    fn read(
        &mut self,
        page: CpuPage<'_, Self::Page>,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), BackendError>;
    fn write(
        &mut self,
        page: CpuPage<'_, Self::Page>,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), BackendError>;
    fn flush(&mut self, page: CpuPage<'_, Self::Page>) -> Result<(), BackendError>;
}
struct Node<P> {
    page: P,
    level: u8,
    prefix: u64,
}
pub struct NodeSlot<P> {
    node: Option<Node<P>>,
}
impl<P> NodeSlot<P> {
    pub const fn empty() -> Self {
        Self { node: None }
    }
}
#[derive(Clone, Copy)]
struct Edit {
    node: usize,
    offset: u64,
    old: u64,
    new: u64,
}
pub struct EditSlot {
    edit: Option<Edit>,
}
impl EditSlot {
    pub const fn empty() -> Self {
        Self { edit: None }
    }
}
pub struct NewSlot {
    node: Option<usize>,
}
impl NewSlot {
    pub const fn empty() -> Self {
        Self { node: None }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Uninitialized,
    Editable,
    RecoveryRequired,
    Frozen,
    Closing,
}
pub struct NewFailure<B> {
    pub error: Error,
    pub pool: B,
}
pub struct Tree<'a, B: Pool> {
    pool: B,
    nodes: &'a mut [NodeSlot<B::Page>],
    edits: &'a mut [EditSlot; 5],
    new_nodes: &'a mut [NewSlot; 5],
    root: Option<usize>,
    state: State,
    arch: Architecture,
    ats: bool,
    attempted: u8,
}
impl<'a, B: Pool> Tree<'a, B> {
    pub fn new(
        pool: B,
        nodes: &'a mut [NodeSlot<B::Page>],
        edits: &'a mut [EditSlot; 5],
        new_nodes: &'a mut [NewSlot; 5],
        arch: Architecture,
        ats: bool,
    ) -> Result<Self, NewFailure<B>> {
        if !matches!(
            arch,
            Architecture::Pascal
                | Architecture::Volta
                | Architecture::VoltaIntegrated
                | Architecture::Turing
                | Architecture::Ampere
        ) || nodes.is_empty()
            || nodes.iter().any(|n| n.node.is_some())
            || edits.iter().any(|e| e.edit.is_some())
            || new_nodes.iter().any(|n| n.node.is_some())
        {
            return Err(NewFailure {
                error: Error::State,
                pool,
            });
        }
        Ok(Self {
            pool,
            nodes,
            edits,
            new_nodes,
            root: None,
            state: State::Uninitialized,
            arch,
            ats,
            attempted: 0,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn table_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.node.is_some()).count()
    }
    fn clear_journal(&mut self) {
        for e in self.edits.iter_mut() {
            e.edit = None;
        }
        for n in self.new_nodes.iter_mut() {
            n.node = None;
        }
        self.attempted = 0;
    }
    fn address(&self, index: usize) -> Result<u64, Error> {
        self.pool
            .address(
                &self
                    .nodes
                    .get(index)
                    .and_then(|n| n.node.as_ref())
                    .ok_or(Error::Conflict)?
                    .page,
            )
            .map_err(Error::Backend)
    }
    fn read_word(&mut self, index: usize, offset: u64) -> Result<u64, Error> {
        let page = &self
            .nodes
            .get(index)
            .and_then(|n| n.node.as_ref())
            .ok_or(Error::Conflict)?
            .page;
        let mut bytes = [0; 8];
        self.pool.read(CpuPage { page }, offset, &mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }
    fn store_word(&mut self, edit: Edit, restore: bool) -> Result<(), Error> {
        let page = &self
            .nodes
            .get(edit.node)
            .and_then(|n| n.node.as_ref())
            .ok_or(Error::Conflict)?
            .page;
        self.pool.write(
            CpuPage { page },
            edit.offset,
            &if restore { edit.old } else { edit.new }.to_le_bytes(),
        )?;
        Ok(())
    }
    fn allocate_node(&mut self, level: u8, prefix: u64) -> Result<usize, Error> {
        let slot = self
            .nodes
            .iter()
            .position(|n| n.node.is_none())
            .ok_or(Error::Capacity)?;
        let new = self
            .new_nodes
            .iter()
            .position(|n| n.node.is_none())
            .ok_or(Error::Capacity)?;
        let (page, error) = match self.pool.allocate() {
            Ok(p) => (p, None),
            Err(f) => {
                let Some(p) = f.retained else {
                    return Err(Error::Backend(f.error));
                };
                (p, Some(f.error))
            }
        };
        self.nodes[slot].node = Some(Node {
            page,
            level,
            prefix,
        });
        self.new_nodes[new].node = Some(slot);
        if let Some(error) = error {
            return Err(Error::Backend(error));
        }
        let page = &self.nodes[slot].node.as_ref().ok_or(Error::Conflict)?.page;
        // The new page remains unpublished and journal-owned until all edits
        // commit. One full-page write uses the same backing bounds and ordering
        // as 64 separate writes, without 63 extra adapter lock/barrier pairs.
        self.pool
            .write(CpuPage { page }, 0, &super::table_store::ZERO_PAGE)?;
        Ok(slot)
    }
    pub fn initialize(&mut self) -> Result<(), Error> {
        if self.state != State::Uninitialized {
            return Err(Error::State);
        }
        match self.allocate_node(0, 0) {
            Ok(root) => {
                self.root = Some(root);
                self.clear_journal();
                self.state = State::Editable;
                Ok(())
            }
            Err(error) => {
                self.state = State::RecoveryRequired;
                let _ = self.recover();
                Err(error)
            }
        }
    }
    pub fn root_address(&self) -> Result<u64, Error> {
        if !matches!(self.state, State::Editable | State::Frozen) {
            return Err(Error::State);
        }
        self.address(self.root.ok_or(Error::State)?)
    }
    fn validate(&self, va: u64) -> Result<(), Error> {
        if va & 4095 != 0 {
            return Err(Error::Mmu(super::Error::Alignment));
        }
        if va >= 1u64 << 49 {
            return Err(Error::Mmu(super::Error::AddressWidth));
        }
        Ok(())
    }
    fn leaf(&mut self, va: u64, create: bool) -> Result<usize, Error> {
        let mut parent = self.root.ok_or(Error::State)?;
        for (level, shift) in LEVEL_SHIFTS.into_iter().enumerate() {
            let prefix = va >> shift;
            let offset = level_entry_offset(va, level);
            if level == 3 && self.read_word(parent, offset - 8)? != 0 {
                return Err(Error::Conflict);
            }
            let old = self.read_word(parent, offset)?;
            let found = self.nodes.iter().position(|n| {
                n.node
                    .as_ref()
                    .is_some_and(|n| n.level as usize == level + 1 && n.prefix == prefix)
            });
            let child = match found {
                Some(i) => i,
                None => {
                    if !create {
                        return Err(Error::NotMapped);
                    }
                    if old != 0 {
                        return Err(Error::Conflict);
                    }
                    self.allocate_node((level + 1) as u8, prefix)?
                }
            };
            let address = self.address(child)?;
            let expected = if level == 3 {
                encode_volta_dual(None, Some((address, Aperture::SystemCoherent)))?[1]
            } else {
                encode_volta_pde(
                    address,
                    Aperture::SystemCoherent,
                    level as u8,
                    self.ats && self.arch != Architecture::Pascal,
                )?
            };
            if found.is_some() && old == 0 || old != 0 && old != expected {
                return Err(Error::Conflict);
            }
            if old == 0 {
                self.edits[4 - level].edit = Some(Edit {
                    node: parent,
                    offset,
                    old,
                    new: expected,
                });
            }
            parent = child;
        }
        Ok(parent)
    }
    fn edit(&mut self, va: u64, new: u64, unmap: bool) -> Result<(), Error> {
        if self.state != State::Editable {
            return Err(Error::State);
        }
        self.validate(va)?;
        self.clear_journal();
        let result = (|| {
            let leaf = self.leaf(va, !unmap)?;
            let offset = ((va >> 12) & 511) * 8;
            let old = self.read_word(leaf, offset)?;
            if unmap {
                if old & 1 == 0 {
                    return Err(Error::NotMapped);
                }
            } else if old != 0 && old != 8 {
                return Err(Error::Conflict);
            }
            self.edits[0].edit = Some(Edit {
                node: leaf,
                offset,
                old,
                new,
            });
            for index in 0..5 {
                if let Some(edit) = self.edits[index].edit {
                    self.attempted |= 1 << index;
                    self.store_word(edit, false)?;
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.clear_journal();
                Ok(())
            }
            Err(error) => {
                self.state = State::RecoveryRequired;
                let _ = self.recover();
                Err(error)
            }
        }
    }
    pub fn map_4k(&mut self, va: u64, pte: Pte) -> Result<(), Error> {
        let bits = encode_pte(self.arch, pte, K4)?;
        self.edit(va, bits, false)
    }
    pub fn sparsify_4k(&mut self, va: u64) -> Result<(), Error> {
        self.edit(va, 8, false)
    }
    pub fn unmap_to_sparse_4k(&mut self, va: u64) -> Result<(), Error> {
        self.edit(va, 8, true)
    }
    pub fn unmap_4k(&mut self, va: u64) -> Result<(), Error> {
        self.edit(va, 0, true)
    }
    /// Undo all attempted word stores, including an uncertain partial write,
    /// before freeing new child pages. Failure retains every token/journal slot.
    pub fn recover(&mut self) -> Result<(), Error> {
        if matches!(self.state, State::Frozen | State::Closing) {
            return Err(Error::State);
        }
        for index in (0..5).rev() {
            if self.attempted & (1 << index) != 0 {
                self.store_word(self.edits[index].edit.ok_or(Error::Conflict)?, true)?;
                self.attempted &= !(1 << index);
            }
        }
        for new in self.new_nodes.iter_mut().rev() {
            if let Some(index) = new.node {
                let node = self.nodes[index].node.as_mut().ok_or(Error::Conflict)?;
                self.pool.release(&mut node.page)?;
                self.nodes[index].node = None;
                new.node = None;
            }
        }
        for edit in self.edits.iter_mut() {
            edit.edit = None;
        }
        self.state = if self.root.is_some_and(|i| self.nodes[i].node.is_some()) {
            State::Editable
        } else {
            self.root = None;
            State::Uninitialized
        };
        Ok(())
    }
    /// All backing stays logically mapped and owned by this tree. After flush,
    /// no CPU edits/frees are admitted until actual quiescence is proven outside
    /// this pure module. No bind/TLB/IRQ completion is implied by this state.
    pub fn freeze(&mut self) -> Result<(), Error> {
        if self.state != State::Editable {
            return Err(Error::State);
        }
        for slot in self.nodes.iter() {
            if let Some(node) = slot.node.as_ref() {
                self.pool.flush(CpuPage { page: &node.page })?;
            }
        }
        self.state = State::Frozen;
        Ok(())
    }
    /// Platform must remove every hardware root/walk/cache reference first.
    pub fn thaw(&mut self) -> Result<(), Error> {
        if self.state != State::Frozen {
            return Err(Error::State);
        }
        self.state = State::Editable;
        Ok(())
    }
    pub fn inspect_4k(&mut self, va: u64) -> Result<[u64; 5], Error> {
        if self.state != State::Editable {
            return Err(Error::State);
        }
        self.validate(va)?;
        let mut result = [0; 5];
        let mut node = self.root.ok_or(Error::State)?;
        for (index, _) in LEVEL_SHIFTS.into_iter().enumerate() {
            let offset = level_entry_offset(va, index);
            result[index] = self.read_word(node, offset)?;
            let prefix = va >> LEVEL_SHIFTS[index];
            node = self
                .nodes
                .iter()
                .position(|n| {
                    n.node
                        .as_ref()
                        .is_some_and(|n| n.level as usize == index + 1 && n.prefix == prefix)
                })
                .ok_or(Error::NotMapped)?;
        }
        result[4] = self.read_word(node, leaf_entry_offset(va))?;
        Ok(result)
    }
    pub fn inspect_addresses_4k(&self, va: u64) -> Result<[u64; 5], Error> {
        if self.state != State::Editable {
            return Err(Error::State);
        }
        self.validate(va)?;
        let mut result = [0; 5];
        result[0] = self.root_address()?;
        for (level, shift) in LEVEL_SHIFTS.into_iter().enumerate() {
            let prefix = va >> shift;
            let index = self
                .nodes
                .iter()
                .position(|n| {
                    n.node
                        .as_ref()
                        .is_some_and(|n| n.level as usize == level + 1 && n.prefix == prefix)
                })
                .ok_or(Error::NotMapped)?;
            result[level + 1] = self.address(index)?;
        }
        Ok(result)
    }
    pub fn drain(&mut self) -> Result<(), Error> {
        if self.state == State::Frozen {
            return Err(Error::State);
        }
        self.state = State::Closing;
        for slot in self.nodes.iter_mut().rev() {
            if let Some(node) = slot.node.as_mut() {
                self.pool.release(&mut node.page)?;
                slot.node = None;
            }
        }
        self.root = None;
        self.clear_journal();
        self.state = State::Uninitialized;
        Ok(())
    }
    pub fn pool_mut_if_empty(&mut self) -> Result<&mut B, Error> {
        if self.state != State::Uninitialized || self.table_count() != 0 {
            return Err(Error::State);
        }
        Ok(&mut self.pool)
    }
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{boxed::Box, cell::RefCell, collections::BTreeMap, rc::Rc};
    #[derive(Default)]
    struct Seen {
        next: u64,
        pages: BTreeMap<u64, Box<[u8; 4096]>>,
        writes: usize,
        fail_write: usize,
        fail_release: bool,
    }
    struct Memory(Rc<RefCell<Seen>>);
    impl Pool for Memory {
        type Page = u64;
        fn allocate(&mut self) -> Result<u64, AllocationFailure<u64>> {
            let mut s = self.0.borrow_mut();
            s.next += 1;
            let id = s.next;
            s.pages.insert(id, Box::new([0xab; 4096]));
            Ok(id)
        }
        fn release(&mut self, page: &mut u64) -> Result<(), BackendError> {
            let mut s = self.0.borrow_mut();
            if s.fail_release {
                return Err(BackendError(-5));
            }
            assert!(s.pages.remove(page).is_some());
            Ok(())
        }
        fn address(&self, page: &u64) -> Result<u64, BackendError> {
            Ok(0x100000 + page * 4096)
        }
        fn read(
            &mut self,
            page: CpuPage<'_, u64>,
            offset: u64,
            bytes: &mut [u8],
        ) -> Result<(), BackendError> {
            let s = self.0.borrow();
            bytes.copy_from_slice(
                &s.pages[page.page()][offset as usize..offset as usize + bytes.len()],
            );
            Ok(())
        }
        fn write(
            &mut self,
            page: CpuPage<'_, u64>,
            offset: u64,
            bytes: &[u8],
        ) -> Result<(), BackendError> {
            let mut s = self.0.borrow_mut();
            s.writes += 1;
            let fail = s.writes == s.fail_write;
            let count = if fail { bytes.len() / 2 } else { bytes.len() };
            s.pages.get_mut(page.page()).unwrap()[offset as usize..offset as usize + count]
                .copy_from_slice(&bytes[..count]);
            if fail {
                Err(BackendError(-5))
            } else {
                Ok(())
            }
        }
        fn flush(&mut self, _: CpuPage<'_, u64>) -> Result<(), BackendError> {
            Ok(())
        }
    }
    fn pte() -> Pte {
        Pte {
            address: 0x800000,
            aperture: Aperture::SystemCoherent,
            protection: super::super::Protection::ReadWriteAtomic,
            cached: true,
            access_counters_disabled: false,
        }
    }
    #[test]
    fn satisfies_page_table_contract() {
        let observed = Rc::new(RefCell::new(Seen::default()));
        let mut nodes = [const { NodeSlot::empty() }; 24];
        let mut edits = [const { EditSlot::empty() }; 5];
        let mut new_nodes = [const { NewSlot::empty() }; 5];
        let mut tree = match Tree::new(
            Memory(observed),
            &mut nodes,
            &mut edits,
            &mut new_nodes,
            Architecture::Volta,
            false,
        ) {
            Ok(tree) => tree,
            Err(_) => panic!("new"),
        };
        crate::mmu::page_table::exercise(&mut tree, 0x1000, pte()).unwrap();
        crate::mmu::page_table::exercise_transitions(&mut tree, 0x2000, pte());
    }

    #[test]
    fn full_board_sparse_tables_and_mapping_use_stable_external_storage() {
        let observed = Rc::new(RefCell::new(Seen::default()));
        let mut nodes = [const { NodeSlot::empty() }; 24];
        let mut edits = [const { EditSlot::empty() }; 5];
        let mut new = [const { NewSlot::empty() }; 5];
        let mut tree = match Tree::new(
            Memory(observed.clone()),
            &mut nodes,
            &mut edits,
            &mut new,
            Architecture::Volta,
            false,
        ) {
            Ok(t) => t,
            Err(_) => panic!("new"),
        };
        tree.initialize().unwrap();
        for va in (0..0x2000000).step_by(4096) {
            tree.sparsify_4k(va).unwrap();
        }
        assert_eq!(tree.table_count(), 20);
        assert_eq!(tree.inspect_4k(0x1fff000).unwrap()[4], 8);
        tree.map_4k(0x1fff000, pte()).unwrap();
        assert_eq!(
            tree.inspect_4k(0x1fff000).unwrap()[4],
            encode_pte(Architecture::Volta, pte(), K4).unwrap()
        );
        tree.freeze().unwrap();
        assert_eq!(tree.drain(), Err(Error::State));
        assert_eq!(tree.map_4k(0, pte()), Err(Error::State));
        tree.thaw().unwrap();
        tree.drain().unwrap();
        assert!(observed.borrow().pages.is_empty());
    }
    #[test]
    fn full_page_clear_is_complete_and_root_failure_never_publishes() {
        let observed = Rc::new(RefCell::new(Seen::default()));
        let mut nodes = [const { NodeSlot::empty() }; 5];
        let mut edits = [const { EditSlot::empty() }; 5];
        let mut new = [const { NewSlot::empty() }; 5];
        let mut tree = match Tree::new(
            Memory(observed.clone()),
            &mut nodes,
            &mut edits,
            &mut new,
            Architecture::Volta,
            false,
        ) {
            Ok(t) => t,
            Err(_) => panic!("new"),
        };
        observed.borrow_mut().fail_write = 1;
        assert!(tree.initialize().is_err());
        assert_eq!(tree.state(), State::Uninitialized);
        assert!(observed.borrow().pages.is_empty());
        assert_eq!(tree.root_address(), Err(Error::State));
        let before = observed.borrow().writes;
        tree.initialize().unwrap();
        assert_eq!(observed.borrow().writes - before, 1);
        assert!(observed
            .borrow()
            .pages
            .values()
            .all(|p| p.iter().all(|&b| b == 0)));
        let before = observed.borrow().writes;
        tree.map_4k(0, pte()).unwrap();
        assert_eq!(observed.borrow().writes - before, 9);
        assert_eq!(tree.table_count(), 5);
        // Every untouched entry in every newly cleared table is zero, not the
        // mock allocator's dirty 0xab fill. Five entries were committed.
        assert_eq!(
            observed
                .borrow()
                .pages
                .values()
                .map(|p| p
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .filter(|w| w.iter().any(|&b| b != 0))
                    .count())
                .sum::<usize>(),
            5
        );
        tree.drain().unwrap();
        assert!(observed.borrow().pages.is_empty());
    }

    #[test]
    fn every_partial_child_leaf_or_parent_store_rolls_back_and_retains_free_failures() {
        // Four child-page clears, then the leaf and four parent stores.
        for relative in 1..=9 {
            let observed = Rc::new(RefCell::new(Seen::default()));
            let mut nodes = [const { NodeSlot::empty() }; 5];
            let mut edits = [const { EditSlot::empty() }; 5];
            let mut new = [const { NewSlot::empty() }; 5];
            let mut tree = match Tree::new(
                Memory(observed.clone()),
                &mut nodes,
                &mut edits,
                &mut new,
                Architecture::Volta,
                false,
            ) {
                Ok(t) => t,
                Err(_) => panic!("new"),
            };
            tree.initialize().unwrap();
            let before = observed.borrow().writes;
            observed.borrow_mut().fail_write = before + relative;
            assert!(tree.map_4k(0, pte()).is_err());
            assert_eq!(tree.state(), State::Editable);
            assert_eq!(tree.table_count(), 1);
            assert_eq!(observed.borrow().pages.len(), 1);
            tree.map_4k(0, pte()).unwrap();
            tree.drain().unwrap();
        }
    }
    #[test]
    fn failed_page_release_keeps_journal_and_all_real_pages_until_retry() {
        let observed = Rc::new(RefCell::new(Seen::default()));
        let mut nodes = [const { NodeSlot::empty() }; 5];
        let mut edits = [const { EditSlot::empty() }; 5];
        let mut new = [const { NewSlot::empty() }; 5];
        let mut tree = match Tree::new(
            Memory(observed.clone()),
            &mut nodes,
            &mut edits,
            &mut new,
            Architecture::Volta,
            false,
        ) {
            Ok(t) => t,
            Err(_) => panic!("new"),
        };
        tree.initialize().unwrap();
        let before = observed.borrow().writes;
        observed.borrow_mut().fail_write = before + 5;
        observed.borrow_mut().fail_release = true;
        assert!(tree.map_4k(0, pte()).is_err());
        assert_eq!(tree.state(), State::RecoveryRequired);
        assert_eq!(observed.borrow().pages.len(), 5);
        assert_eq!(tree.root_address(), Err(Error::State));
        observed.borrow_mut().fail_release = false;
        tree.recover().unwrap();
        assert_eq!(tree.table_count(), 1);
        tree.map_4k(0, pte()).unwrap();
        tree.unmap_to_sparse_4k(0).unwrap();
        assert_eq!(tree.inspect_4k(0).unwrap()[4], 8);
        observed.borrow_mut().fail_release = true;
        assert!(tree.drain().is_err());
        assert_eq!(tree.state(), State::Closing);
        assert_eq!(observed.borrow().pages.len(), 5);
        observed.borrow_mut().fail_release = false;
        tree.drain().unwrap();
        assert!(observed.borrow().pages.is_empty());
    }
}
