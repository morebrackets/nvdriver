//! Canonical owned clock graph over actual constructor images. Logical image
//! addresses retain alias identity; no host pointers or empty live graph exist.
use super::{
    clock_factory as factory, clock_level as level, clock_objects::OriginalMethod,
    clock_pool as pool,
};
use core::{
    num::{NonZeroU32, NonZeroU64},
    sync::atomic::{AtomicU32, Ordering},
};
use nv_rs_abi::NvStatus;
const INVALID: NvStatus = NvStatus(0x40);
const TEXT: u64 = 0x0616f810;
static NAMESPACE: AtomicU32 = AtomicU32::new(1);
#[derive(Clone, Copy)]
struct Address {
    pointer: u64,
    header: Option<u64>,
    reachable: bool,
    checked: bool,
}
pub struct ObjectSlot {
    entry: Option<Address>,
}
pub struct NodeSlot {
    entry: Option<Address>,
}
impl ObjectSlot {
    pub const fn vacant() -> Self {
        Self { entry: None }
    }
}
impl NodeSlot {
    pub const fn vacant() -> Self {
        Self { entry: None }
    }
}
#[derive(Clone, Copy)]
enum Phase {
    Enter,
    SingleReturn,
    ForwardStart,
    ForwardNext,
    ReverseNext,
}
#[derive(Clone, Copy)]
struct Frame {
    object: u64,
    method: u64,
    saved: u64,
    phase: Phase,
    index: u16,
    list_offset: u64,
}
pub struct FrameSlot {
    entry: Option<Frame>,
}
impl FrameSlot {
    pub const fn vacant() -> Self {
        Self { entry: None }
    }
}
/// Scratch pool views are caller/heap storage. They are never exposed until
/// every field has been populated from the actual retained pool image.
pub struct Storage<'a> {
    pub objects: &'a mut [ObjectSlot],
    pub nodes: &'a mut [NodeSlot],
    pub frames: &'a mut [FrameSlot],
    pub pool: &'a mut pool::Pool,
    pub shadow: &'a mut pool::Pool,
}
#[derive(Clone, Copy)]
enum Pending {
    None,
    Pool,
    Object {
        address: u64,
        method: Option<pool::MethodId>,
    },
    Node {
        address: u64,
        object: Option<pool::ObjectId>,
        flags: u8,
    },
}
/// Mandatory original registry service. Outer Err is unavailable, never an
/// executed failed read; the latter is the typed ProviderFailure variant.
pub trait Policy {
    fn rm_clk2_enable(&mut self, gpu: u64) -> Result<factory::RegistryValue, NvStatus>;
    fn log_047868(&mut self, args: &[u64]) -> Result<(), NvStatus>;
}
pub trait Services: level::Io + Policy {}
impl<T: level::Io + Policy> Services for T {}
impl<B: super::clock_level_memory::Services + Policy> Policy
    for super::clock_level_memory::Backend<'_, '_, B>
{
    fn rm_clk2_enable(&mut self, gpu: u64) -> Result<factory::RegistryValue, NvStatus> {
        self.provider().rm_clk2_enable(gpu)
    }
    fn log_047868(&mut self, args: &[u64]) -> Result<(), NvStatus> {
        self.provider().log_047868(args)
    }
}
pub struct Registry<'a, B: Services> {
    io: &'a mut B,
    storage: Storage<'a>,
    images: level::Images,
    namespace: u32,
    objects: usize,
    nodes: usize,
    pending: Pending,
    object: pool::Object,
    node: pool::Node,
    failed: Option<NvStatus>,
    work_limit: NonZeroU32,
}
fn token(namespace: u32, index: usize) -> Result<NonZeroU32, NvStatus> {
    if index >= u16::MAX as usize {
        return Err(NvStatus::INSUFFICIENT_RESOURCES);
    }
    NonZeroU32::new((namespace << 16) | (index as u32 + 1)).ok_or(INVALID)
}
fn method(pointer: u64) -> Result<Option<pool::MethodId>, NvStatus> {
    if pointer == 0 {
        return Ok(None);
    }
    let offset = pointer.checked_sub(TEXT).ok_or(NvStatus::NOT_SUPPORTED)?;
    let value = u32::try_from(offset.checked_add(1).ok_or(INVALID)?).map_err(|_| INVALID)?;
    Ok(Some(pool::MethodId(NonZeroU32::new(value).ok_or(INVALID)?)))
}
fn method_address(method: pool::MethodId) -> u64 {
    TEXT + u64::from(method.0.get() - 1)
}
impl<'a, B: Services> Registry<'a, B> {
    fn bind(
        io: &'a mut B,
        storage: Storage<'a>,
        images: level::Images,
        namespace: u32,
        journal: &level::Journal<'_>,
        completed: &[Option<level::ConstructedLevel>; 8],
        work_limit: NonZeroU32,
    ) -> Result<Self, NvStatus> {
        if storage.objects.iter().any(|slot| slot.entry.is_some())
            || storage.nodes.iter().any(|slot| slot.entry.is_some())
            || storage.frames.iter().any(|slot| slot.entry.is_some())
        {
            return Err(INVALID);
        }
        for (index, completion) in completed.iter().enumerate() {
            let completion = completion.as_ref().ok_or(INVALID)?;
            let actual = completion.images();
            if completion.level().index as usize != index
                || actual.gpu != images.gpu
                || actual.clock != images.clock
                || actual.cache != images.cache
                || completion.journal_range().is_none()
                || completion.node_range().is_none()
            {
                return Err(INVALID);
            }
        }
        let mut objects = 0;
        for entry in journal.entries() {
            if level::original_header(entry.header).is_none() {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            let slot = storage
                .objects
                .get_mut(objects)
                .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
            slot.entry = Some(Address {
                pointer: entry.address,
                header: Some(entry.header),
                reachable: false,
                checked: false,
            });
            objects += 1;
        }
        let mut nodes = 0;
        for entry in journal.node_entries().ok_or(INVALID)? {
            let slot = storage
                .nodes
                .get_mut(nodes)
                .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
            slot.entry = Some(Address {
                pointer: entry.address,
                header: Some(entry.header),
                reachable: false,
                checked: false,
            });
            nodes += 1;
        }
        if objects == 0 || nodes == 0 {
            return Err(INVALID);
        }
        Ok(Self {
            io,
            storage,
            images,
            namespace,
            objects,
            nodes,
            pending: Pending::None,
            object: pool::Object { method_8: None },
            node: pool::Node {
                object: None,
                flags_28: 0,
            },
            failed: None,
            work_limit,
        })
    }
    fn source(&mut self) -> &mut B {
        self.io
    }
    fn id(&self) -> pool::PoolId {
        pool::PoolId(token(self.namespace, 0).expect("allocated namespace"))
    }
    fn index(&self, id: NonZeroU32, len: usize) -> Result<usize, NvStatus> {
        if id.get() >> 16 != self.namespace {
            return Err(INVALID);
        }
        let i = ((id.get() & 0xffff).checked_sub(1).ok_or(INVALID)?) as usize;
        if i >= len {
            return Err(INVALID);
        }
        Ok(i)
    }
    fn read(&mut self, address: u64, width: u8) -> Result<u64, NvStatus> {
        match self.io.load(address, width) {
            Ok(value) => Ok(value),
            Err(cause) => {
                self.failed = Some(cause);
                Err(cause)
            }
        }
    }
    fn write(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus> {
        match self.io.store(address, width, value) {
            Ok(()) => Ok(()),
            Err(cause) => {
                self.failed = Some(cause);
                Err(cause)
            }
        }
    }
    fn fail<T>(&mut self, status: NvStatus) -> Result<T, NvStatus> {
        self.failed = Some(status);
        Err(status)
    }
    fn object_pointer(&self, id: pool::ObjectId) -> Result<u64, NvStatus> {
        Ok(self.storage.objects[self.index(id.0, self.objects)?]
            .entry
            .ok_or(INVALID)?
            .pointer)
    }
    fn resolve_object(&mut self, address: u64) -> Result<pool::ObjectId, NvStatus> {
        let index = self.storage.objects[..self.objects]
            .iter()
            .position(|slot| slot.entry.is_some_and(|entry| entry.pointer == address));
        match index {
            Some(index) => Ok(pool::ObjectId(token(self.namespace, index)?)),
            None => self.fail(NvStatus::NOT_SUPPORTED),
        }
    }
    fn resolve_node(&mut self, address: u64) -> Result<pool::NodeId, NvStatus> {
        if let Some(index) = self.storage.nodes[..self.nodes]
            .iter()
            .position(|slot| slot.entry.is_some_and(|entry| entry.pointer == address))
        {
            return Ok(pool::NodeId(token(self.namespace, index)?));
        }
        let slot = self
            .storage
            .nodes
            .get_mut(self.nodes)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        slot.entry = Some(Address {
            pointer: address,
            header: None,
            reachable: false,
            checked: false,
        });
        let id = pool::NodeId(token(self.namespace, self.nodes)?);
        self.nodes += 1;
        Ok(id)
    }
    fn node_pointer(&self, id: pool::NodeId) -> Result<u64, NvStatus> {
        let entry = self.storage.nodes[self.index(id.0, self.nodes)?]
            .entry
            .ok_or(INVALID)?;
        if entry.header.is_none() {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(entry.pointer)
    }
    fn check(&mut self) -> Result<(), NvStatus> {
        if self.failed.is_some() {
            return Err(INVALID);
        }
        self.flush()
    }
    fn flush(&mut self) -> Result<(), NvStatus> {
        let pending = core::mem::replace(&mut self.pending, Pending::None);
        match pending {
            Pending::None => (),
            Pending::Object {
                address,
                method: old,
            } => {
                if self.object.method_8 != old {
                    self.write(
                        address + 8,
                        64,
                        self.object.method_8.map_or(0, method_address),
                    )?;
                }
            }
            Pending::Node {
                address,
                object,
                flags,
            } => {
                if self.node.object != object {
                    let pointer = match self.node.object {
                        Some(object) => self.object_pointer(object)?,
                        None => 0,
                    };
                    self.write(address + 8, 64, pointer)?;
                }
                if self.node.flags_28 != flags {
                    self.write(address + 0x28, 8, u64::from(self.node.flags_28))?;
                }
            }
            Pending::Pool => {
                for index in 0..pool::RECORDS {
                    let actual = self.storage.pool.records[index];
                    let old = self.storage.shadow.records[index];
                    for (offset, value, previous) in [
                        (0, actual.valid, old.valid),
                        (4, actual.word_4, old.word_4),
                        (8, actual.word_8, old.word_8),
                        (12, actual.flags_c, old.flags_c),
                    ] {
                        if value != previous {
                            self.write(
                                self.images.cache + index as u64 * 16 + offset,
                                32,
                                u64::from(value),
                            )?;
                        }
                    }
                }
                for level in 0..pool::LEVELS {
                    for slot in 0..pool::SLOTS {
                        let value = self.storage.pool.slots[level][slot];
                        if value != self.storage.shadow.slots[level][slot] {
                            let pointer = match value {
                                Some(node) => {
                                    self.storage.nodes[self.index(node.0, self.nodes)?]
                                        .entry
                                        .ok_or(INVALID)?
                                        .pointer
                                }
                                None => 0,
                            };
                            self.write(
                                self.images.cache
                                    + 0x5b58
                                    + level as u64 * 0x5370
                                    + slot as u64 * 8,
                                64,
                                pointer,
                            )?;
                        }
                    }
                }
                if self.storage.pool.depth != self.storage.shadow.depth {
                    self.write(
                        self.images.cache + 0x2a490,
                        8,
                        u64::from(self.storage.pool.depth),
                    )?;
                }
                for (offset, value, old) in [
                    (
                        0x820,
                        self.storage.pool.word_820,
                        self.storage.shadow.word_820,
                    ),
                    (
                        0x828,
                        self.storage.pool.word_828,
                        self.storage.shadow.word_828,
                    ),
                ] {
                    if value != old {
                        self.write(self.images.cache + offset, 64, value)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn refresh_pool(&mut self) -> Result<(), NvStatus> {
        for index in 0..pool::RECORDS {
            let base = self.images.cache + index as u64 * 16;
            let record = pool::Record {
                valid: self.read(base, 32)? as u32,
                word_4: self.read(base + 4, 32)? as u32,
                word_8: self.read(base + 8, 32)? as u32,
                flags_c: self.read(base + 12, 32)? as u32,
            };
            self.storage.pool.records[index] = record;
            self.storage.shadow.records[index] = record;
        }
        for level in 0..pool::LEVELS {
            for slot in 0..pool::SLOTS {
                let pointer = self.read(
                    self.images.cache + 0x5b58 + level as u64 * 0x5370 + slot as u64 * 8,
                    64,
                )?;
                let node = if pointer == 0 {
                    None
                } else {
                    Some(self.resolve_node(pointer)?)
                };
                self.storage.pool.slots[level][slot] = node;
                self.storage.shadow.slots[level][slot] = node;
            }
        }
        let depth = self.read(self.images.cache + 0x2a490, 8)? as u8;
        self.storage.pool.depth = depth;
        self.storage.shadow.depth = depth;
        self.storage.pool.word_820 = self.read(self.images.cache + 0x820, 64)?;
        self.storage.shadow.word_820 = self.storage.pool.word_820;
        self.storage.pool.word_828 = self.read(self.images.cache + 0x828, 64)?;
        self.storage.shadow.word_828 = self.storage.pool.word_828;
        Ok(())
    }
    fn header(&mut self, object: u64, scalars: bool) -> Result<(), NvStatus> {
        let template = self.read(object, 64)?;
        let header = level::original_header(template).ok_or(NvStatus::NOT_SUPPORTED)?;
        self.write(object + 0x5c, 8, 0)?;
        if scalars {
            self.write(object + 0x50, 64, 0xffffffff00000000)?;
            self.write(object + 0x58, 32, 0xffff02)?;
        }
        for (index, value) in header.into_iter().enumerate() {
            self.write(object + index as u64 * 8, 64, value)?;
        }
        Ok(())
    }
    fn mark_record(&mut self, object: u64, offset: u64) -> Result<(), NvStatus> {
        let record = self.read(object + offset, 64)?;
        let delta = record.checked_sub(self.images.cache).ok_or(INVALID)?;
        if delta >= pool::RECORDS as u64 * 16 || delta % 16 != 0 {
            return self.fail(INVALID);
        }
        self.write(record + 12, 8, 1)
    }
    fn bound_child(&mut self, pointer: u64) -> Result<(), NvStatus> {
        if pointer == 0 {
            return self.fail(INVALID);
        }
        self.resolve_object(pointer)?;
        Ok(())
    }
    fn push(&mut self, len: &mut usize, object: u64, method: u64) -> Result<(), NvStatus> {
        self.bound_child(object)?;
        let slot = self
            .storage
            .frames
            .get_mut(*len)
            .ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        slot.entry = Some(Frame {
            object,
            method,
            saved: 0,
            phase: Phase::Enter,
            index: 0,
            list_offset: 0,
        });
        *len += 1;
        Ok(())
    }
    fn dispatch(&mut self, object: u64, binding: u64) -> Result<(), NvStatus> {
        if self.storage.frames.iter().any(|slot| slot.entry.is_some()) {
            return self.fail(INVALID);
        }
        let mut len = 0;
        self.push(&mut len, object, binding)?;
        for _ in 0..self.work_limit.get() {
            if len == 0 {
                return Ok(());
            }
            let mut frame = self.storage.frames[len - 1].entry.ok_or(INVALID)?;
            let object = frame.object;
            let classify = |pointer: u64| -> Result<OriginalMethod, NvStatus> {
                let method = method(pointer)?.ok_or(INVALID)?;
                Ok(OriginalMethod::from_580_text_offset(method.0.get() - 1))
            };
            match frame.phase {
                Phase::Enter => {
                    if self.read(object + 8, 64)? != frame.method {
                        return self.fail(INVALID);
                    }
                    let kind = classify(frame.method)?;
                    match kind {
                        OriginalMethod::Nv021089 => (),
                        OriginalMethod::Nv021082 => self.header(object, true)?,
                        OriginalMethod::Nv021079 => {
                            let value = self.read(object + 0x50, 64)? & 0xffffffff00000000;
                            self.write(object + 0x50, 64, value)?;
                            self.header(object, true)?;
                        }
                        OriginalMethod::Nv021081 => {
                            if self.read(object + 0x50, 32)? == 0 {
                                self.io.clock_assert_020158()?;
                            }
                            self.write(object + 0x5c, 8, 0)?;
                        }
                        OriginalMethod::Nv021091 => {
                            self.header(object, false)?;
                            if self.read(object + 0x50, 32)? != 0
                                && self.read(object + 0x40, 64)? == 0
                                && self.read(object + 0x54, 8)? & 15 != 0
                            {
                                for (index, value) in
                                    level::fixed_addresses().into_iter().enumerate()
                                {
                                    self.write(object + 0x10 + index as u64 * 8, 64, value)?;
                                }
                            }
                        }
                        OriginalMethod::Nv021087 | OriginalMethod::Nv021093 => {
                            frame.saved = self.read(object + 8, 64)?;
                            self.header(object, true)?;
                            frame.list_offset = if kind == OriginalMethod::Nv021087 {
                                0x90
                            } else {
                                0x70
                            };
                            frame.index = self.read(object + frame.list_offset + 8, 8)? as u16;
                            self.write(object + 8, 64, level::noop_address())?;
                            frame.phase = Phase::ReverseNext;
                            self.storage.frames[len - 1].entry = Some(frame);
                            continue;
                        }
                        OriginalMethod::Nv021096
                        | OriginalMethod::Nv021084
                        | OriginalMethod::Nv021090
                        | OriginalMethod::Nv021095
                        | OriginalMethod::Nv021080
                        | OriginalMethod::Nv021094
                        | OriginalMethod::Nv021085
                        | OriginalMethod::Nv021088
                        | OriginalMethod::Nv021083
                        | OriginalMethod::Nv021092
                        | OriginalMethod::Nv021086 => {
                            match kind {
                                OriginalMethod::Nv021090 => self.write(object + 0x80, 8, 0)?,
                                OriginalMethod::Nv021080 => self.write(object + 0xbc, 16, 0)?,
                                OriginalMethod::Nv021094 => self.write(object + 0xa8, 16, 0)?,
                                OriginalMethod::Nv021085 => self.write(object + 0x68, 64, 0)?,
                                OriginalMethod::Nv021088 => {
                                    for (offset, width) in
                                        [(0x10c, 32), (0x110, 16), (0xd4, 32), (0xe0, 64)]
                                    {
                                        self.write(object + offset, width, 0)?;
                                    }
                                }
                                OriginalMethod::Nv021083 => {
                                    self.mark_record(object, 0x68)?;
                                    self.mark_record(object, 0x70)?;
                                }
                                OriginalMethod::Nv021092 => self.mark_record(object, 0x68)?,
                                _ => (),
                            }
                            if matches!(
                                kind,
                                OriginalMethod::Nv021095
                                    | OriginalMethod::Nv021080
                                    | OriginalMethod::Nv021094
                                    | OriginalMethod::Nv021088
                            ) {
                                self.write(object + 0x90, 32, 0)?;
                                self.write(object + 0x95, 16, 0)?;
                                self.write(object + 0x88, 64, 0)?;
                            }
                            frame.saved = self.read(object + 8, 64)?;
                            self.header(object, true)?;
                            self.write(object + 8, 64, level::noop_address())?;
                            let child = self.read(object + 0x60, 64)?;
                            self.bound_child(child)?;
                            let target = self.read(child.checked_add(8).ok_or(INVALID)?, 64)?;
                            frame.phase = Phase::SingleReturn;
                            self.storage.frames[len - 1].entry = Some(frame);
                            self.push(&mut len, child, target)?;
                            continue;
                        }
                        _ => return self.fail(NvStatus::NOT_SUPPORTED),
                    }
                }
                Phase::SingleReturn => {
                    self.write(object + 8, 64, frame.saved)?;
                    match classify(frame.method)? {
                        OriginalMethod::Nv021084 => self.write(object + 0x74, 16, 0)?,
                        OriginalMethod::Nv021086 => {
                            frame.phase = Phase::ForwardStart;
                            self.storage.frames[len - 1].entry = Some(frame);
                            continue;
                        }
                        _ => (),
                    }
                }
                Phase::ForwardStart => {
                    let count = self.read(object + 0x70, 8)?;
                    self.write(object + 8, 64, level::noop_address())?;
                    if count == 0 {
                        self.write(object + 8, 64, frame.saved)?;
                    } else {
                        frame.index = 0;
                        frame.phase = Phase::ForwardNext;
                        self.storage.frames[len - 1].entry = Some(frame);
                        continue;
                    }
                }
                Phase::ForwardNext => {
                    if frame.index != 0 && frame.index >= self.read(object + 0x70, 8)? as u16 {
                        self.write(object + 8, 64, frame.saved)?;
                    } else {
                        let list = self.read(object + 0x68, 64)?;
                        if list == 0 {
                            return self.fail(INVALID);
                        }
                        let child = self.read(list + u64::from(frame.index) * 8, 64)?;
                        frame.index += 1;
                        self.storage.frames[len - 1].entry = Some(frame);
                        if child != 0 {
                            self.bound_child(child)?;
                            let method = self.read(child + 8, 64)?;
                            self.push(&mut len, child, method)?;
                        }
                        continue;
                    }
                }
                Phase::ReverseNext => {
                    if frame.index == 0 {
                        self.write(object + 8, 64, frame.saved)?;
                    } else {
                        frame.index -= 1;
                        let list = self.read(object + frame.list_offset, 64)?;
                        if list == 0 {
                            return self.fail(INVALID);
                        }
                        let child = self.read(list + u64::from(frame.index) * 8, 64)?;
                        self.storage.frames[len - 1].entry = Some(frame);
                        if child != 0 {
                            self.bound_child(child)?;
                            let method = self.read(child + 8, 64)?;
                            self.push(&mut len, child, method)?;
                        }
                        continue;
                    }
                }
            }
            self.storage.frames[len - 1].entry = None;
            len -= 1;
        }
        if len == 0 {
            Ok(())
        } else {
            self.fail(INVALID)
        }
    }
    fn preflight(&mut self) -> Result<(), NvStatus> {
        self.check()?;
        self.refresh_pool()?;
        for slot in &mut self.storage.objects[..self.objects] {
            let entry = slot.entry.as_mut().ok_or(INVALID)?;
            entry.reachable = false;
            entry.checked = false;
        }
        for level in 0..8 {
            for slot in 0..pool::SLOTS {
                if let Some(id) = self.storage.pool.slots[level][slot] {
                    let node = self.node_pointer(id)?;
                    let header = self.read(node, 64)?;
                    if !level::known_node_header(header) {
                        return self.fail(INVALID);
                    }
                    let pointer = self.read(node + 8, 64)?;
                    let id = self.resolve_object(pointer)?;
                    let index = self.index(id.0, self.objects)?;
                    self.storage.objects[index]
                        .entry
                        .as_mut()
                        .ok_or(INVALID)?
                        .reachable = true;
                }
            }
        }
        loop {
            let mut progress = false;
            for index in 0..self.objects {
                let entry = self.storage.objects[index].entry.ok_or(INVALID)?;
                if !entry.reachable || entry.checked {
                    continue;
                }
                self.storage.objects[index]
                    .entry
                    .as_mut()
                    .ok_or(INVALID)?
                    .checked = true;
                progress = true;
                let object = entry.pointer;
                let header = self.read(object, 64)?;
                if level::original_header(header).is_none() {
                    return self.fail(NvStatus::NOT_SUPPORTED);
                }
                let target = self.read(object + 8, 64)?;
                let target = method(target)?.ok_or(INVALID)?;
                let kind = OriginalMethod::from_580_text_offset(target.0.get() - 1);
                let (single, list) = match kind {
                    OriginalMethod::Nv021082
                    | OriginalMethod::Nv021079
                    | OriginalMethod::Nv021081
                    | OriginalMethod::Nv021091 => (false, None),
                    OriginalMethod::Nv021087 => (false, Some((0x90, 0x98))),
                    OriginalMethod::Nv021093 => (false, Some((0x70, 0x78))),
                    OriginalMethod::Nv021086 => (true, Some((0x68, 0x70))),
                    OriginalMethod::Nv021096
                    | OriginalMethod::Nv021084
                    | OriginalMethod::Nv021090
                    | OriginalMethod::Nv021095
                    | OriginalMethod::Nv021080
                    | OriginalMethod::Nv021094
                    | OriginalMethod::Nv021085
                    | OriginalMethod::Nv021088
                    | OriginalMethod::Nv021083
                    | OriginalMethod::Nv021092 => (true, None),
                    _ => return self.fail(NvStatus::NOT_SUPPORTED),
                };
                if single {
                    let pointer = self.read(object + 0x60, 64)?;
                    let id = self.resolve_object(pointer)?;
                    let i = self.index(id.0, self.objects)?;
                    self.storage.objects[i]
                        .entry
                        .as_mut()
                        .ok_or(INVALID)?
                        .reachable = true;
                }
                if let Some((pointer_offset, count_offset)) = list {
                    let count = self.read(object + count_offset, 8)?;
                    if count != 0 {
                        let list = self.read(object + pointer_offset, 64)?;
                        if list == 0 {
                            return self.fail(INVALID);
                        }
                        for index in 0..count {
                            let pointer = self.read(list + index * 8, 64)?;
                            if pointer != 0 {
                                let id = self.resolve_object(pointer)?;
                                let i = self.index(id.0, self.objects)?;
                                self.storage.objects[i]
                                    .entry
                                    .as_mut()
                                    .ok_or(INVALID)?
                                    .reachable = true;
                            }
                        }
                    }
                }
                if matches!(kind, OriginalMethod::Nv021083 | OriginalMethod::Nv021092) {
                    for offset in if kind == OriginalMethod::Nv021083 {
                        &[0x68, 0x70][..]
                    } else {
                        &[0x68][..]
                    } {
                        let record = self.read(object + offset, 64)?;
                        let delta = record.checked_sub(self.images.cache).ok_or(INVALID)?;
                        if delta >= pool::RECORDS as u64 * 16 || delta % 16 != 0 {
                            return self.fail(INVALID);
                        }
                    }
                }
            }
            if !progress {
                break;
            }
        }
        Ok(())
    }
}
impl<B: Services> pool::Io for Registry<'_, B> {
    fn current_pool(&mut self) -> Result<Option<pool::PoolId>, NvStatus> {
        self.check()?;
        let pointer = self.read(self.images.clock + 0x8a0, 64)?;
        if pointer == 0 {
            Ok(None)
        } else if pointer == self.images.cache {
            Ok(Some(self.id()))
        } else {
            self.fail(NvStatus::NOT_SUPPORTED)
        }
    }
    fn pool(&mut self, id: pool::PoolId) -> Result<&mut pool::Pool, NvStatus> {
        self.check()?;
        if id != self.id() {
            return self.fail(INVALID);
        }
        self.refresh_pool()?;
        self.pending = Pending::Pool;
        Ok(self.storage.pool)
    }
    fn node(&mut self, id: pool::NodeId) -> Result<&mut pool::Node, NvStatus> {
        self.check()?;
        let address = self.node_pointer(id)?;
        let pointer = self.read(address + 8, 64)?;
        let object = if pointer == 0 {
            None
        } else {
            Some(self.resolve_object(pointer)?)
        };
        let flags = self.read(address + 0x28, 8)? as u8;
        self.node.object = object;
        self.node.flags_28 = flags;
        self.pending = Pending::Node {
            address,
            object,
            flags,
        };
        Ok(&mut self.node)
    }
    fn object(&mut self, id: pool::ObjectId) -> Result<&mut pool::Object, NvStatus> {
        self.check()?;
        let address = self.object_pointer(id)?;
        let pointer = self.read(address + 8, 64)?;
        let method = method(pointer)?;
        self.object.method_8 = method;
        self.pending = Pending::Object { address, method };
        Ok(&mut self.object)
    }
    fn deactivate(&mut self, id: pool::ObjectId, method: pool::MethodId) -> Result<(), NvStatus> {
        self.check()?;
        let address = self.object_pointer(id)?;
        let result = self.dispatch(address, method_address(method));
        if let Err(cause) = result {
            self.failed = Some(cause);
        }
        result
    }
}

/// Private-origin proof of the retained canonical graph between borrowed
/// transport sessions. It owns no references and grants no hardware readiness.
/// Arena identity, logical owner, HAL and actual publication are rechecked.
pub struct RetainedGraph {
    images: level::Images,
    namespace: u32,
    objects: usize,
    nodes: usize,
    owner: NonZeroU32,
    arena_fingerprint: u64,
}
fn arena_fingerprint(storage: &Storage<'_>, objects: usize, nodes: usize) -> Result<u64, NvStatus> {
    let mut hash = 14695981039346656037_u64;
    for (kind, count) in [(0, objects), (1, nodes)] {
        for index in 0..count {
            let entry = if kind == 0 {
                storage.objects.get(index).and_then(|slot| slot.entry)
            } else {
                storage.nodes.get(index).and_then(|slot| slot.entry)
            }
            .ok_or(INVALID)?;
            for value in [entry.pointer, entry.header.unwrap_or(0)] {
                for byte in value.to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(1099511628211);
                }
            }
        }
    }
    Ok(hash)
}
/// Actual source-owner addresses and independent safety budgets. Budgets fail
/// outward; they never synthesize an executed original RM timeout/status.
pub struct Arguments {
    pub gpu: NonZeroU64,
    pub clock: NonZeroU64,
    pub resource_walk_limit: NonZeroU32,
    pub callback_step_limit: NonZeroU32,
}
pub struct Factory<'a, 'storage, B: Services> {
    producer: Option<level::Producer<'a, 'storage, B>>,
    registry: Option<Registry<'a, B>>,
    storage: Option<Storage<'a>>,
    completed: [Option<level::ConstructedLevel>; 8],
    arguments: Arguments,
    namespace: u32,
    cache: Option<u64>,
    captured_parent: Option<(factory::ParentId, u64)>,
    failed: Option<NvStatus>,
}
impl<'a, 'storage, B: Services> Factory<'a, 'storage, B> {
    pub fn bind(
        io: &'a mut B,
        journal: &'a mut level::Journal<'storage>,
        storage: Storage<'a>,
        arguments: Arguments,
    ) -> Result<Self, NvStatus> {
        if journal.node_entries().is_none() {
            return Err(INVALID);
        }
        if io.load(arguments.clock.get() + 0x140, 64)? != 0x0637c590
            || io.load(arguments.clock.get() + 0x218, 64)? != 0x06346b00
        {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let namespace = NAMESPACE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n <= u16::MAX as u32).then_some(n + 1)
            })
            .map_err(|_| NvStatus::INSUFFICIENT_RESOURCES)?;
        Ok(Self {
            producer: Some(level::Producer::with_journal(io, journal)),
            registry: None,
            storage: Some(storage),
            completed: core::array::from_fn(|_| None),
            arguments,
            namespace,
            cache: None,
            captured_parent: None,
            failed: None,
        })
    }
    /// Resume the same owner and actual graph without reconstructing objects,
    /// repeating101000 reads or keeping references to a temporary transport.
    pub fn resume(
        io: &'a mut B,
        storage: Storage<'a>,
        state: RetainedGraph,
        arguments: Arguments,
    ) -> Result<Self, NvStatus> {
        if io.gpu_owner() != state.owner
            || arguments.gpu.get() != state.images.gpu
            || arguments.clock.get() != state.images.clock
            || io.load(state.images.clock + 0x140, 64)? != 0x0637c590
            || io.load(state.images.clock + 0x218, 64)? != 0x06346b00
            || io.load(state.images.clock + 0x8a0, 64)? != state.images.cache
            || storage.frames.iter().any(|slot| slot.entry.is_some())
            || storage
                .objects
                .get(state.objects..)
                .ok_or(INVALID)?
                .iter()
                .any(|slot| slot.entry.is_some())
            || storage
                .nodes
                .get(state.nodes..)
                .ok_or(INVALID)?
                .iter()
                .any(|slot| slot.entry.is_some())
            || arena_fingerprint(&storage, state.objects, state.nodes)? != state.arena_fingerprint
        {
            return Err(INVALID);
        }
        let registry = Registry {
            io,
            storage,
            images: state.images,
            namespace: state.namespace,
            objects: state.objects,
            nodes: state.nodes,
            pending: Pending::None,
            object: pool::Object { method_8: None },
            node: pool::Node {
                object: None,
                flags_28: 0,
            },
            failed: None,
            work_limit: arguments.callback_step_limit,
        };
        Ok(Self {
            producer: None,
            registry: Some(registry),
            storage: None,
            completed: core::array::from_fn(|_| None),
            arguments,
            namespace: state.namespace,
            cache: Some(state.images.cache),
            captured_parent: None,
            failed: None,
        })
    }
    /// End a synchronous session. Only a successfully bound, still-published
    /// graph can resume. Failure returns no success/recovery token; backing and
    /// arenas remain with their owning caller and retain partial mutations.
    pub fn into_state(mut self) -> Result<Option<RetainedGraph>, NvStatus> {
        self.guard()?;
        let Some(registry) = self.registry.as_mut() else {
            if self.completed.iter().any(Option::is_some) {
                return Err(INVALID);
            }
            return Ok(None);
        };
        registry.check()?;
        if registry.read(registry.images.clock + 0x8a0, 64)? != registry.images.cache {
            return Err(INVALID);
        }
        Ok(Some(RetainedGraph {
            images: registry.images,
            namespace: registry.namespace,
            objects: registry.objects,
            nodes: registry.nodes,
            owner: registry.io.gpu_owner(),
            arena_fingerprint: arena_fingerprint(
                &registry.storage,
                registry.objects,
                registry.nodes,
            )?,
        }))
    }
    pub fn initialize(&mut self) -> Result<(), factory::Error> {
        if self.failed.is_some() {
            return Err(factory::Error::Backend(INVALID));
        }
        let result = factory::initialize(self).and_then(|()| {
            self.registry
                .as_mut()
                .ok_or(factory::Error::Backend(INVALID))?
                .check()
                .map_err(factory::Error::Backend)
        });
        if let Err(error) = result {
            self.failed = Some(match error {
                factory::Error::Backend(status) => status,
                factory::Error::Reset(error) => error.status(),
            });
        }
        result
    }
    /// Selected original021074 path, including its observed-null-pool return.
    /// A missing retained registry for a nonnull pool is an error, never a skip.
    pub fn reset(&mut self) -> Result<(), pool::Error> {
        if self.failed().is_some() {
            return Err(pool::Error::Backend(INVALID));
        }
        let result = match <Self as pool::Io>::current_pool(self) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => pool::reset_present(self),
            Err(error) => Err(pool::Error::Backend(error)),
        }
        .and_then(|()| match self.registry.as_mut() {
            Some(registry) => registry.check().map_err(pool::Error::Backend),
            None => Ok(()),
        });
        if let Err(error) = result {
            self.failed = Some(error.status());
        }
        result
    }
    pub fn failed(&self) -> Option<NvStatus> {
        self.failed
            .or_else(|| self.registry.as_ref().and_then(|registry| registry.failed))
    }
    fn guard(&self) -> Result<(), NvStatus> {
        if self.failed().is_some() {
            Err(INVALID)
        } else {
            Ok(())
        }
    }
    fn source(&mut self) -> Result<&mut B, NvStatus> {
        self.guard()?;
        if let Some(ref mut registry) = self.registry {
            return Ok(registry.source());
        }
        Ok(self.producer.as_mut().ok_or(INVALID)?.source())
    }
    fn id(&self) -> pool::PoolId {
        pool::PoolId(token(self.namespace, 0).expect("allocated namespace"))
    }
    fn registry(&mut self) -> Result<&mut Registry<'a, B>, NvStatus> {
        self.guard()?;
        self.registry.as_mut().ok_or(NvStatus::NOT_SUPPORTED)
    }
    fn finish_binding(&mut self) -> Result<(), NvStatus> {
        let producer = self.producer.take().ok_or(INVALID)?;
        let (io, journal) = producer.into_parts()?;
        let images = self.completed[0].as_ref().ok_or(INVALID)?.images();
        let registry = Registry::bind(
            io,
            self.storage.take().ok_or(INVALID)?,
            images,
            self.namespace,
            journal,
            &self.completed,
            self.arguments.callback_step_limit,
        )?;
        self.registry = Some(registry);
        Ok(())
    }
}
impl<B: Services> pool::Io for Factory<'_, '_, B> {
    fn current_pool(&mut self) -> Result<Option<pool::PoolId>, NvStatus> {
        self.guard()?;
        if let Some(ref mut registry) = self.registry {
            return registry.current_pool();
        }
        let clock = self.arguments.clock.get();
        let pointer = self.source()?.load(clock + 0x8a0, 64)?;
        if pointer == 0 {
            Ok(None)
        } else {
            Err(NvStatus::NOT_SUPPORTED)
        } // existing pool requires its retained registry, not empty reconstruction.
    }
    fn pool(&mut self, id: pool::PoolId) -> Result<&mut pool::Pool, NvStatus> {
        self.registry()?.pool(id)
    }
    fn node(&mut self, id: pool::NodeId) -> Result<&mut pool::Node, NvStatus> {
        self.registry()?.node(id)
    }
    fn object(&mut self, id: pool::ObjectId) -> Result<&mut pool::Object, NvStatus> {
        self.registry()?.object(id)
    }
    fn deactivate(&mut self, id: pool::ObjectId, method: pool::MethodId) -> Result<(), NvStatus> {
        self.registry()?.deactivate(id, method)
    }
}
impl<B: Services> factory::Io for Factory<'_, '_, B> {
    fn registry_value_notice(&mut self, value: u32) -> Result<(), NvStatus> {
        self.source()?
            .log_047868(&[0xe2f7019, 0x1d71000, u64::from(value)])
    }
    fn disabled_slot_notice(&mut self, slot: usize, protected: u64) -> Result<(), NvStatus> {
        if let Some(ref mut registry) = self.registry {
            registry.check()?;
        }
        let clock = self.arguments.clock.get();
        let second = self.source()?.load(clock + 0x14a0, 64)?;
        self.source()?
            .log_047868(&[0xe2f7019, 0x2181220, slot as u64, protected, second])
    }
    fn existing_pool_notice(&mut self, pool: pool::PoolId) -> Result<(), NvStatus> {
        if pool != self.id() {
            return Err(INVALID);
        }
        let clock = self.arguments.clock.get();
        let cache = self.cache.ok_or(INVALID)?;
        self.source()?
            .log_047868(&[0xe2f7019, 0x18c4400, clock, cache])
    }

    fn parent_1f70(&mut self) -> Result<Option<factory::ParentId>, NvStatus> {
        let gpu = self.arguments.gpu.get();
        let pointer = self.source()?.load(gpu + 0x1f70, 64)?;
        if pointer == 0 {
            self.captured_parent = None;
            return Ok(None);
        }
        let id = factory::ParentId(token(self.namespace, 0)?);
        self.captured_parent = Some((id, pointer));
        Ok(Some(id))
    }
    fn parent_190a(&mut self, parent: factory::ParentId) -> Result<bool, NvStatus> {
        let (id, address) = self.captured_parent.ok_or(INVALID)?;
        if id != parent {
            return Err(INVALID);
        }
        Ok(self.source()?.load(address + 0x190a, 8)? != 0)
    }
    fn lookup_type200(&mut self) -> Result<pool::PoolId, NvStatus> {
        let clock = self.arguments.clock.get();
        let mut pointer = self.source()?.load(clock + 0x800, 64)?;
        for _ in 0..self.arguments.resource_walk_limit.get() {
            if pointer == 0 {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            if self.source()?.load(pointer, 32)? == 0x200 {
                let cache = self.source()?.load(pointer + 8, 64)?;
                if cache == 0 {
                    return Err(INVALID);
                }
                self.cache = Some(cache);
                return Ok(self.id());
            }
            pointer = self.source()?.load(pointer + 0x10, 64)?;
        }
        Err(INVALID)
    }
    fn construct_level(
        &mut self,
        pool: pool::PoolId,
        level: factory::Level,
    ) -> Result<(), NvStatus> {
        self.guard()?;
        if pool != self.id() {
            return Err(INVALID);
        }
        let cache = self.cache.ok_or(INVALID)?;
        let images = level::Images {
            gpu: self.arguments.gpu.get(),
            clock: self.arguments.clock.get(),
            cache,
            level: cache.checked_add(level.offset as u64).ok_or(INVALID)?,
            parent: level
                .predecessor
                .map(|offset| cache.checked_add(offset as u64).ok_or(INVALID))
                .transpose()?,
        };
        let complete = self
            .producer
            .as_mut()
            .ok_or(INVALID)?
            .construct(images, level)?;
        let slot = self
            .completed
            .get_mut(usize::from(level.index))
            .ok_or(INVALID)?;
        if slot.is_some() {
            return Err(INVALID);
        }
        *slot = Some(complete);
        if level.index == 7 {
            self.finish_binding()?;
        }
        Ok(())
    }
    fn rm_clk2_enable(&mut self) -> Result<factory::RegistryValue, NvStatus> {
        let gpu = self.arguments.gpu.get();
        self.source()?.rm_clk2_enable(gpu)
    }
    fn protected_slots_1498(&mut self) -> Result<u64, NvStatus> {
        if let Some(ref mut registry) = self.registry {
            registry.check()?;
        }
        let clock = self.arguments.clock.get();
        self.source()?.load(clock + 0x1498, 64)
    }
    fn publish_pool(&mut self, pool: pool::PoolId) -> Result<(), NvStatus> {
        if pool != self.id() {
            return Err(INVALID);
        }
        let registry = self.registry()?;
        registry.preflight()?;
        registry.write(registry.images.clock + 0x8a0, 64, registry.images.cache)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::super::{
        clock_inputs::{CacheServices, ObjectOwner, PartitionIo, PartitionOwners},
        clock_level::tests::{backend, Backend as Image, FactoryVector, CLOCK, GPU, POOL, TABLE},
        gv100::power::FusePolicy,
        registers::RegisterIo,
    };
    use super::level::Io as _;
    use super::*;
    use std::{boxed::Box, vec, vec::Vec};
    struct Source {
        image: Image,
        mask: factory::RegistryValue,
        missing_policy: bool,
        warnings: Vec<Vec<u64>>,
        watch: Option<u64>,
        watched_reads: usize,
    }
    impl PartitionIo for Source {
        fn gpu_owner(&self) -> NonZeroU32 {
            self.image.gpu_owner()
        }
        fn fuse_query_118(&mut self, owner: ObjectOwner, key: u32) -> Result<FusePolicy, NvStatus> {
            self.image.fuse_query_118(owner, key)
        }
        fn bus_count_664(&mut self, owner: ObjectOwner) -> Result<u32, NvStatus> {
            self.image.bus_count_664(owner)
        }
        fn query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus> {
            self.image.query_failure_diagnostic(status)
        }
        fn zero_count_diagnostic(&mut self) -> Result<(), NvStatus> {
            self.image.zero_count_diagnostic()
        }
    }
    impl CacheServices for Source {
        fn capture_partition_owners(&mut self) -> Result<PartitionOwners, NvStatus> {
            self.image.capture_partition_owners()
        }
        fn memory_engine_mask_8c0(&mut self) -> Result<u64, NvStatus> {
            self.image.memory_engine_mask_8c0()
        }
        fn cache_query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus> {
            self.image.cache_query_failure_diagnostic(status)
        }
    }
    impl RegisterIo for Source {
        fn read32(&mut self, address: u32) -> Result<u32, NvStatus> {
            self.image.read32(address)
        }
        fn write32(&mut self, address: u32, value: u32) -> Result<(), NvStatus> {
            self.image.write32(address, value)
        }
    }
    impl level::Io for Source {
        fn validate_images(
            &mut self,
            images: level::Images,
            level: factory::Level,
        ) -> Result<(), NvStatus> {
            self.image.validate_images(images, level)
        }
        fn load(&mut self, address: u64, width: u8) -> Result<u64, NvStatus> {
            if self
                .watch
                .is_some_and(|watch| address >= watch && address < watch + 0x100)
            {
                self.watched_reads += 1;
            }
            self.image.load(address, width)
        }
        fn store(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus> {
            self.image.store(address, width, value)
        }
        fn table_lookup_020418(&mut self, clock: u64, index: u32) -> Result<Option<u64>, NvStatus> {
            self.image.table_lookup_020418(clock, index)
        }
        fn log_047869(&mut self, args: &[u64]) -> Result<(), NvStatus> {
            self.image.log_047869(args)
        }
        fn diagnostic_046745(&mut self, site: u32) -> Result<(), NvStatus> {
            self.image.diagnostic_046745(site)
        }
        fn clock_assert_020158(&mut self) -> Result<(), NvStatus> {
            self.image.clock_assert_020158()
        }
    }
    impl Policy for Source {
        fn rm_clk2_enable(&mut self, _gpu: u64) -> Result<factory::RegistryValue, NvStatus> {
            if self.missing_policy {
                Err(NvStatus::NOT_SUPPORTED)
            } else {
                Ok(self.mask)
            }
        }
        fn log_047868(&mut self, args: &[u64]) -> Result<(), NvStatus> {
            self.warnings.push(args.to_vec());
            Ok(())
        }
    }
    fn pool_scratch() -> pool::Pool {
        pool::Pool {
            records: [pool::Record {
                valid: 0,
                word_4: 0,
                word_8: 0,
                flags_c: 0,
            }; pool::RECORDS],
            slots: [[None; pool::SLOTS]; pool::LEVELS],
            depth: 0,
            word_820: 0,
            word_828: 0,
        }
    }
    fn source(word: u32) -> Source {
        let image = backend(&FactoryVector {
            word,
            present: false,
            failure: false,
            seed: 17,
            pattern: 0,
            hashes: [0; 8],
        });
        let mut source = Source {
            image,
            mask: factory::RegistryValue::Value(u32::MAX),
            missing_policy: false,
            warnings: Vec::new(),
            watch: None,
            watched_reads: 0,
        };
        source.store(CLOCK + 0x8a0, 64, 0).unwrap();
        source.store(CLOCK + 0x140, 64, 0x0637c590).unwrap();
        source.store(CLOCK + 0x218, 64, 0x06346b00).unwrap();
        source.store(CLOCK + 0x800, 64, TABLE + 0x10000).unwrap();
        source.store(TABLE + 0x10000, 32, 0x200).unwrap();
        source.store(TABLE + 0x10008, 64, POOL).unwrap();
        source.store(TABLE + 0x10010, 64, 0).unwrap();
        source.image.stores = 0;
        source
    }
    fn args() -> Arguments {
        Arguments {
            gpu: NonZeroU64::new(GPU).unwrap(),
            clock: NonZeroU64::new(CLOCK).unwrap(),
            resource_walk_limit: NonZeroU32::new(4).unwrap(),
            callback_step_limit: NonZeroU32::new(100000).unwrap(),
        }
    }
    macro_rules! with_factory {
        ($source:expr,$frames:expr,$factory:ident,$body:block) => {{
            let mut data = $source;
            let mut objects = vec![None; 1100];
            let mut nodes = vec![None; 300];
            let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
            let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
            let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
            let mut frames: Vec<_> = (0..$frames).map(|_| FrameSlot::vacant()).collect();
            let mut work = Box::new(pool_scratch());
            let mut shadow = Box::new(pool_scratch());
            let mut $factory = Factory::bind(
                &mut data,
                &mut journal,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow,
                },
                args(),
            )
            .unwrap();
            $body
        }};
    }
    #[test]
    fn retained_graph_resumes_new_borrowed_sessions_without_reconstruction_and_rejects_mixed_arenas(
    ) {
        let vector = &REGISTRY_VECTORS[35];
        let mut data = source_vector(vector);
        let mut objects = vec![None; 1100];
        let mut nodes = vec![None; 300];
        let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
        let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
        let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
        let mut frames: Vec<_> = (0..64).map(|_| FrameSlot::vacant()).collect();
        let mut work = Box::new(pool_scratch());
        let mut shadow = Box::new(pool_scratch());
        let state = {
            let mut factory = Factory::bind(
                &mut data,
                &mut journal,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow,
                },
                args(),
            )
            .unwrap();
            factory.initialize().unwrap();
            factory.into_state().unwrap().unwrap()
        };
        let state = {
            let mut factory = Factory::resume(
                &mut data,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow,
                },
                state,
                args(),
            )
            .unwrap();
            factory.initialize().unwrap();
            factory.reset().unwrap();
            factory.into_state().unwrap().unwrap()
        };
        assert_eq!(data.image.reads, [0x101000]);
        let begin = (POOL - GPU) as usize;
        let hash = data.image.memory[begin..begin + 0x2a491]
            .iter()
            .fold(14695981039346656037_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(1099511628211)
            });
        assert_eq!(hash, vector.hashes[1]);
        object_slots.swap(0, 1);
        let writes = data.image.stores;
        assert!(matches!(
            Factory::resume(
                &mut data,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow
                },
                state,
                args()
            ),
            Err(INVALID)
        ));
        assert_eq!(data.image.stores, writes);
    }
    #[test]
    fn observed_null_reset_is_original_noop_without_an_empty_graph_fallback() {
        let mut data = source(14);
        data.missing_policy = true;
        with_factory!(data, 64, factory, {
            factory.reset().unwrap();
            assert!(factory.registry.is_none());
            let source = factory.source().unwrap();
            assert!(source.image.reads.is_empty());
            assert!(source.warnings.is_empty());
            assert_eq!(source.load(CLOCK + 0x8a0, 64), Ok(0));
        });
    }
    #[test]
    fn policy_can_disable_opaque_slot_without_dereferencing_it_but_active_binding_blocks_publication(
    ) {
        let mut data = source(14);
        data.mask = factory::RegistryValue::Value(0);
        data.watch = Some(0xdead0000);
        for level in 0..8 {
            data.store(POOL + 0x5b58 + level * 0x5370 + 8 * 8, 64, 0xdead0000)
                .unwrap();
        }
        with_factory!(data, 64, factory, {
            factory.initialize().unwrap();
            let registry = factory.registry.as_mut().unwrap();
            assert_eq!(registry.io.watched_reads, 0);
            assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(POOL));
            assert_eq!(registry.read(POOL + 0x5b58 + 8 * 8, 64), Ok(0));
        });
        let mut data = source(14);
        data.watch = Some(0xdead0000);
        data.store(POOL + 0x5b58, 64, 0xdead0000).unwrap();
        with_factory!(data, 64, factory, {
            assert_eq!(
                factory.initialize(),
                Err(factory::Error::Backend(NvStatus::NOT_SUPPORTED))
            );
            let registry = factory.registry.as_mut().unwrap();
            assert_eq!(registry.io.watched_reads, 0);
            assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(0));
        });
    }
    #[test]
    fn callback_capacity_failure_retains_published_pool_temporary_noop_and_uncleared_node_flags() {
        let mut data = source(14);
        for level in 0..8 {
            data.store(POOL + 0x910 + level * 0x5370 + 0xb98 + 0x28, 8, 0xfd)
                .unwrap();
        }
        with_factory!(data, 1, factory, {
            assert_eq!(
                factory.initialize(),
                Err(factory::Error::Reset(pool::Error::Backend(
                    NvStatus::INSUFFICIENT_RESOURCES
                )))
            );
            let registry = factory.registry.as_mut().unwrap();
            assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(POOL));
            assert_eq!(registry.read(POOL + 0x2a490, 8), Ok(8));
            // Descending level7 fails first. Its actual composite method is now
            // originaltemporaryNoop, but it cannot mask the unavailable child.
            let top = POOL + 0x910 + 7 * 0x5370;
            assert_eq!(
                registry.read(top + 0xf88 + 8, 64),
                Ok(level::noop_address())
            );
            let before = registry.io.image.memory.clone();
            let writes = registry.io.image.stores;
            assert_eq!(factory.initialize(), Err(factory::Error::Backend(INVALID)));
            let registry = factory.registry.as_ref().unwrap();
            assert_eq!(registry.io.image.stores, writes);
            assert_eq!(registry.io.image.memory, before);
        });
    }
    #[test]
    fn mismatched_selected_constructor_identity_fails_before_any_construction() {
        let mut data = source(14);
        data.store(CLOCK + 0x140, 64, 0x0637c591).unwrap();
        let writes = data.image.stores;
        let mut objects = vec![None; 1100];
        let mut nodes = vec![None; 300];
        let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
        let mut object_slots = [];
        let mut node_slots = [];
        let mut frames = [];
        let mut work = pool_scratch();
        let mut shadow = pool_scratch();
        assert!(matches!(
            Factory::bind(
                &mut data,
                &mut journal,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow
                },
                args()
            ),
            Err(NvStatus::NOT_SUPPORTED)
        ));
        assert_eq!(data.image.stores, writes);
        assert!(data.image.reads.is_empty());
    }
    struct RegistryVector {
        word: u32,
        mask: u32,
        display: u32,
        protected: u64,
        seed: u32,
        pattern: u8,
        registry_failure: bool,
        query_failure: bool,
        hashes: [u64; 2],
    }
    include!("clock_registry_original_vectors.rs");
    fn source_vector(vector: &RegistryVector) -> Source {
        let mut source = source(vector.word);
        source.image.seed = vector.seed;
        source.image.failure = vector.query_failure;
        source.mask = if vector.registry_failure {
            factory::RegistryValue::ProviderFailure(NvStatus(0x51))
        } else {
            factory::RegistryValue::Value(vector.mask)
        };
        let begin = (POOL - GPU) as usize;
        source.image.memory[begin..begin + 0x2a491].fill(vector.pattern);
        for level in 0..8 {
            source.image.memory
                [begin + 0x5b58 + level * 0x5370..begin + 0x5b58 + level * 0x5370 + 37 * 8]
                .fill(0);
        }
        source
            .store(
                GPU + 0x1f70,
                64,
                if vector.display == 0 {
                    0
                } else {
                    super::super::clock_level::tests::DISPLAY
                },
            )
            .unwrap();
        source
            .store(
                super::super::clock_level::tests::DISPLAY + 0x190a,
                8,
                u64::from(vector.display == 2),
            )
            .unwrap();
        source.store(CLOCK + 0x1300, 32, 64000).unwrap();
        source.store(CLOCK + 0x1498, 64, vector.protected).unwrap();
        source.store(CLOCK + 0x14a0, 64, 0x12345678).unwrap();
        source
    }
    fn assert_original_020155_vectors_quarter(quarter: usize) {
        let total = REGISTRY_VECTORS.len();
        let chunk = total.div_ceil(4);
        let start = (quarter * chunk).min(total);
        let end = ((quarter + 1) * chunk).min(total);
        for vector in &REGISTRY_VECTORS[start..end] {
            let mut source = source_vector(vector);
            let begin = (POOL - GPU) as usize;
            let mut objects = vec![None; 1100];
            let mut nodes = vec![None; 300];
            let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
            let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
            let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
            let mut frames: Vec<_> = (0..64).map(|_| FrameSlot::vacant()).collect();
            let mut work = Box::new(pool_scratch());
            let mut shadow = Box::new(pool_scratch());
            let mut factory = Factory::bind(
                &mut source,
                &mut journal,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow,
                },
                args(),
            )
            .unwrap();
            for (invocation, expected) in vector.hashes.iter().enumerate() {
                factory.initialize().unwrap();
                let registry = factory.registry.as_mut().unwrap();
                let hash = registry.io.image.memory[begin..begin + 0x2a491]
                    .iter()
                    .fold(14695981039346656037_u64, |hash, byte| {
                        (hash ^ u64::from(*byte)).wrapping_mul(1099511628211)
                    });
                assert_eq!(
                    hash,
                    *expected,
                    "word={} mask={:x} display={} protected={} pattern={} invocation={}",
                    vector.word,
                    vector.mask,
                    vector.display,
                    vector.protected,
                    vector.pattern,
                    invocation
                );
                assert_eq!(registry.io.image.reads, [0x101000]);
                assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(POOL));
            }
        }
    }
    #[test]
    fn whole_original_020155_factory_policy_and_actual_reset_144_images_match_q1() {
        assert_original_020155_vectors_quarter(0);
    }
    #[test]
    fn whole_original_020155_factory_policy_and_actual_reset_144_images_match_q2() {
        assert_original_020155_vectors_quarter(1);
    }
    #[test]
    fn whole_original_020155_factory_policy_and_actual_reset_144_images_match_q3() {
        assert_original_020155_vectors_quarter(2);
    }
    #[test]
    fn whole_original_020155_factory_policy_and_actual_reset_144_images_match_q4() {
        assert_original_020155_vectors_quarter(3);
    }
    #[test]
    fn actual_full_constructor_graph_policy_publication_and_reset_runs() {
        let mut source = source(14);
        let mut objects = vec![None; 1100];
        let mut nodes = vec![None; 300];
        let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
        let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
        let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
        let mut frames: Vec<_> = (0..64).map(|_| FrameSlot::vacant()).collect();
        let mut work = Box::new(pool_scratch());
        let mut shadow = Box::new(pool_scratch());
        let mut factory = Factory::bind(
            &mut source,
            &mut journal,
            Storage {
                objects: &mut object_slots,
                nodes: &mut node_slots,
                frames: &mut frames,
                pool: &mut work,
                shadow: &mut shadow,
            },
            args(),
        )
        .unwrap();
        factory.initialize().unwrap();
        assert_eq!(factory.failed(), None);
        let registry = factory.registry.as_mut().unwrap();
        assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(POOL));
        assert_eq!(registry.read(POOL + 0x2a490, 8), Ok(1));
        assert_eq!(registry.read(POOL + 0x5b58 + 7 * 8, 64), Ok(0));
        assert!(registry
            .storage
            .frames
            .iter()
            .all(|slot| slot.entry.is_none()));
        assert_eq!(registry.objects, 1032);
        assert_eq!(registry.io.image.reads, [0x101000]);
        factory.initialize().unwrap();
        assert_eq!(
            factory.registry.as_ref().unwrap().io.image.reads,
            [0x101000]
        );
        assert_eq!(
            factory
                .registry
                .as_ref()
                .unwrap()
                .io
                .warnings
                .last()
                .unwrap()[1],
            0x18c4400
        );
    }
    #[test]
    fn missing_policy_keeps_graph_unpublished_and_quarantines_retry() {
        let mut source = source(13);
        source.missing_policy = true;
        let mut objects = vec![None; 1100];
        let mut nodes = vec![None; 300];
        let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
        let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
        let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
        let mut frames: Vec<_> = (0..64).map(|_| FrameSlot::vacant()).collect();
        let mut work = Box::new(pool_scratch());
        let mut shadow = Box::new(pool_scratch());
        let mut factory = Factory::bind(
            &mut source,
            &mut journal,
            Storage {
                objects: &mut object_slots,
                nodes: &mut node_slots,
                frames: &mut frames,
                pool: &mut work,
                shadow: &mut shadow,
            },
            args(),
        )
        .unwrap();
        assert_eq!(
            factory.initialize(),
            Err(factory::Error::Backend(NvStatus::NOT_SUPPORTED))
        );
        let registry = factory.registry.as_mut().unwrap();
        assert_eq!(registry.read(CLOCK + 0x8a0, 64), Ok(0));
        let writes = registry.io.image.stores;
        assert_eq!(factory.initialize(), Err(factory::Error::Backend(INVALID)));
        assert_eq!(factory.registry.as_ref().unwrap().io.image.stores, writes);
    }
    impl super::super::clock_level_memory::Services for Source {
        fn log_047869(&mut self, args: &[u64]) -> Result<(), NvStatus> {
            <Self as level::Io>::log_047869(self, args)
        }
        fn diagnostic_046745(&mut self, site: u32) -> Result<(), NvStatus> {
            <Self as level::Io>::diagnostic_046745(self, site)
        }
        fn clock_assert_020158(&mut self) -> Result<(), NvStatus> {
            <Self as level::Io>::clock_assert_020158(self)
        }
    }
    #[test]
    fn concrete_region_backend_runs_full_owned_factory_against_original_images() {
        use super::super::clock_level_memory::{Backend, Memory, Region, Role};
        for index in [0, 1, 6, 13, 22, 35, 48, 63, 71] {
            let vector = &REGISTRY_VECTORS[index];
            let mut services = source_vector(vector);
            let mut bytes = core::mem::take(&mut services.image.memory);
            let (gpu, rest) = bytes.split_at_mut(0x10000);
            let (clock, rest) = rest.split_at_mut(0x10000);
            let (memory, rest) = rest.split_at_mut(0x10000);
            let (display, rest) = rest.split_at_mut(0x10000);
            let (pool, rest) = rest.split_at_mut(0x40000);
            let (table, resources) = rest.split_at_mut(0x10000);
            let owner = NonZeroU32::new(1).unwrap();
            let address = |value| NonZeroU64::new(value).unwrap();
            let mut regions = [
                Region {
                    owner,
                    address: address(GPU),
                    role: Role::Gpu,
                    writable: false,
                    bytes: gpu,
                },
                Region {
                    owner,
                    address: address(CLOCK),
                    role: Role::ClockManager,
                    writable: true,
                    bytes: clock,
                },
                Region {
                    owner,
                    address: address(super::super::clock_level::tests::MEMORY),
                    role: Role::MemorySystem,
                    writable: false,
                    bytes: memory,
                },
                Region {
                    owner,
                    address: address(super::super::clock_level::tests::DISPLAY),
                    role: Role::Display,
                    writable: false,
                    bytes: display,
                },
                Region {
                    owner,
                    address: address(POOL),
                    role: Role::Pool,
                    writable: true,
                    bytes: pool,
                },
                Region {
                    owner,
                    address: address(TABLE),
                    role: Role::Table,
                    writable: false,
                    bytes: table,
                },
                Region {
                    owner,
                    address: address(TABLE + 0x10000),
                    role: Role::Other,
                    writable: false,
                    bytes: resources,
                },
            ];
            let memory = Memory::bind(owner, &mut regions).unwrap();
            let mut backend = Backend::bind(memory, &mut services).unwrap();
            let mut objects = vec![None; 1100];
            let mut nodes = vec![None; 300];
            let mut journal = level::Journal::with_nodes(&mut objects, &mut nodes).unwrap();
            let mut object_slots: Vec<_> = (0..1100).map(|_| ObjectSlot::vacant()).collect();
            let mut node_slots: Vec<_> = (0..300).map(|_| NodeSlot::vacant()).collect();
            let mut frames: Vec<_> = (0..64).map(|_| FrameSlot::vacant()).collect();
            let mut work = Box::new(pool_scratch());
            let mut shadow = Box::new(pool_scratch());
            let mut factory = Factory::bind(
                &mut backend,
                &mut journal,
                Storage {
                    objects: &mut object_slots,
                    nodes: &mut node_slots,
                    frames: &mut frames,
                    pool: &mut work,
                    shadow: &mut shadow,
                },
                args(),
            )
            .unwrap();
            for (invocation, expected) in vector.hashes.iter().enumerate() {
                factory.initialize().unwrap();
                let registry = factory.registry.as_mut().unwrap();
                let mut hash = 14695981039346656037_u64;
                for offset in 0..0x2a491 {
                    let byte = registry.read(POOL + offset, 8).unwrap() as u8;
                    hash = (hash ^ u64::from(byte)).wrapping_mul(1099511628211);
                }
                assert_eq!(
                    hash, *expected,
                    "concrete region case={index} invocation={invocation}"
                );
            }
        }
    }
}
