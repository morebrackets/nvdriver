//! The resource server's handle database as the original keeps it, and the alloc, free
//! and control entry rules in front of it.
//!
//! Original path (all executed by the oracle):
//! `_nv000646rm`/`_nv000647rm` -> `_nv054201rm` (rmapiAllocWithSecInfo) -> `_nv056297rm`
//! (serverAllocResource) -> client factory or `_nv056299rm` (serverAllocResourceUnderLock);
//! `_nv000641rm` -> `_nv054234rm` -> `_nv056325rm` (serverFreeResourceTree);
//! `_nv000653rm` -> `_nv014199rm` -> `_nv015942rm` (_rmapiRmControl) -> `_nv056303rm`.
//!
//! Rules and where each one comes from are tabulated in
//! `analysis/closed-driver-580/rmapi-implementation-notes.md`. Storage is fixed-size: when a
//! table is full the request fails with INSUFFICIENT_RESOURCES, where the original would
//! only fail on memory exhaustion.
use crate::resources::{self, ResourceDescriptor};
use crate::rmapi::client::{self, ShareList, SystemView, UserWrites};
use crate::rmapi::control_table::{ControlMethod, ANCESTORS, METHODS};
use crate::rmapi::slab::{DefaultAlloc, DynVec, RmAlloc, Slab};
use crate::rmapi::{escape, status};
use nv_rs_abi::NvStatus;

/// `_nv054244rm` passes this base to `_nv056365rm` (serverSetClientHandleBase).
pub const CLIENT_HANDLE_BASE: u32 = 0xc1d0_0000;
pub const CLIENT_INDEX_MASK: u32 = 0x000f_ffff;
pub const CLIENT_BUCKET_MASK: u32 = 0x3ff;
pub const CLIENT_BUCKET_COUNT: u32 = 0x400;
/// Generated resource handles: RsClient+0xa0 (start) and +0xa4 (count).
pub const RESOURCE_HANDLE_BASE: u32 = 0xcaf0_0000;
pub const RESOURCE_HANDLE_COUNT: u32 = 0x0008_0000;
/// Range a caller may not choose handles from: RsClient+0xa8..=+0xb0, set by the RmClient
/// constructor `_nv054356rm` through `_nv019566rm(client, 0xc9f00000, 0x80000)`.
pub const RESTRICTED_FIRST: u32 = 0xc9f0_0000;
pub const RESTRICTED_LAST: u32 = 0xc9f7_ffff;
/// NVOC class id of RmClientResource, the class of every client's root object.
pub const CLIENT_CLASS_ID: u32 = 0x37a701;
pub const ROOT_CLASS: u32 = escape::ROOT_CLIENT_CLASS;

const CLASS_PRIVILEGED: u32 = 0x200;
const CLASS_KERNEL_PRIVILEGED: u32 = 0x400;
const CLASS_INTERNAL_ONLY: u32 = 0x80;
const ALLOC_FLAG_SERIALIZED: u32 = 1;
const CONTROL_FLAGS_REJECTED: u32 = 3;
const CONTROL_FLAG_SERIALIZED: u32 = 4;

/// Who issued the request: the file it came through (the original compares the client's
/// `nv_file_private_t` with the caller's) and whether the caller is an administrator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    pub owner: u64,
    /// Calling process id (`os_get_current_process`), recorded on client creation for
    /// ChID isolation; 0 falls back to `owner`.
    pub pid: u32,
    pub admin: bool,
    /// Bit n: the calling process holds the device node with minor number n open
    /// (`nv_is_gpu_accessible` of the open layer walks the process's descriptors).
    pub gpu_access: u32,
    /// The request is the kernel-built allocation of `NV_ESC_RM_ALLOC_MEMORY` (class 0x71
    /// with a pinned page array), which user callers cannot issue themselves.
    pub pinned: bool,
}

/// One object as class code sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectRef {
    pub client: u32,
    pub handle: u32,
    pub parent: u32,
    pub class: u32,
    pub internal_class: u32,
}

/// What a constructor may ask about the request beyond its own object.
pub struct Scope<'a> {
    pub caller: &'a Caller,
    /// The file that owns a client handle; `None` when no such client exists.
    pub owner_of: &'a dyn Fn(u32) -> Option<u64>,
    /// The ChID isolation id of a client handle (its creation `pid` when non-zero, else
    /// its owning file); `None` when no such client exists.
    pub isolation_of: &'a dyn Fn(u32) -> Option<u64>,
    /// An allocation the constructor makes itself through the internal RM API, as the
    /// original's constructors do (a channel group's graphics context objects, a
    /// channel's physical channel): a child of `parent` (an object of the same client) of
    /// class `class`, with a generated handle, which is returned. The resource exists once
    /// the constructor has succeeded; a failing constructor leaves only the handle
    /// counter advanced. `None` when no handle or no room is left.
    pub internal: &'a dyn Fn(u32, u32) -> Option<u32>,
}

/// Internal allocations one constructor can make (up to 6 for a device-parented channel
/// that creates its own RM-allocated TSG, 0x93, 0x90, 2 legacy shares, and 0xc572).
pub const INTERNAL_PER_REQUEST: usize = 8;

/// Class-specific behaviour behind the resource server. A constructor runs after every
/// server check has passed and the handle has been assigned.
pub trait Objects {
    fn construct(
        &mut self,
        object: &ObjectRef,
        descriptor: &'static ResourceDescriptor,
        params: &mut [u8],
        scope: &Scope,
    ) -> NvStatus;
    fn destruct(&mut self, object: &ObjectRef);
    fn control(
        &mut self,
        object: &ObjectRef,
        method: &ControlMethod,
        params: &mut [u8],
    ) -> NvStatus;
    /// Whether `candidate` has registered itself as a dependant of `object`
    /// (`refAddDependant`). Queried during `clientUpdatePendingFreeList` to enumerate
    /// live dependants in `(internal_class, handle)` order.
    fn depends_on(&self, _candidate: &ObjectRef, _object: &ObjectRef) -> bool {
        false
    }
    /// An internal resource handle that `object`'s destructor frees via a nested
    /// `pRmApi->Free` (e.g., a channel's RM-allocated 0xa06c group, or a group's
    /// 0x90 KernelGraphicsContext when invalidated).
    fn nested_free(&self, _object: &ObjectRef) -> Option<u32> {
        None
    }
    /// A command of the client object that reads other objects of the client (0xd01).
    fn client_control(&mut self, _client: u32, _cmd: u32, _params: &mut [u8]) -> NvStatus {
        status::NOT_SUPPORTED
    }
}

/// No class other than the client is available: constructors and controls answer
/// NOT_SUPPORTED. This is the production table of the first slice.
pub struct NoObjects;
impl Objects for NoObjects {
    fn construct(
        &mut self,
        _: &ObjectRef,
        _: &'static ResourceDescriptor,
        _: &mut [u8],
        _: &Scope,
    ) -> NvStatus {
        status::NOT_SUPPORTED
    }
    fn destruct(&mut self, _: &ObjectRef) {}
    fn control(&mut self, _: &ObjectRef, _: &ControlMethod, _: &mut [u8]) -> NvStatus {
        status::NOT_SUPPORTED
    }
}

/// NVOS21/NVOS64 fields the server reads and writes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alloc {
    pub root: u32,
    pub parent: u32,
    pub new: u32,
    pub class: u32,
    pub flags: u32,
}

/// NVOS54 fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Control {
    pub client: u32,
    pub object: u32,
    pub cmd: u32,
    pub flags: u32,
    pub params_size: u32,
    pub pointer_nonnull: bool,
}

/// What the adapter does before it calls [`Server::control`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlPlan {
    /// Finished without touching the parameter block.
    Done(NvStatus),
    /// Copy this many bytes of the parameter block in, call `control`, copy them back.
    Copy(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Freed {
    pub status: NvStatus,
    /// The request freed a client itself: the caller purges that client's OS events
    /// (`_nv054153rm`).
    pub client: bool,
}

#[derive(Clone, Copy)]
struct Client {
    handle: u32,
    owner: u64,
    pid: u32,
    /// RsClient+0xb8: next generated resource index.
    generator: u32,
    share: ShareList,
}

#[derive(Clone, Copy)]
struct Resource {
    client: u32,
    handle: u32,
    parent: u32,
    class: u32,
    internal_class: u32,
    high_priority: bool,
    /// Destroyed as a dependant of another resource; the handle is still assigned.
    invalidated: bool,
    /// Explicit cross-client share policy (`NV_ESC_RM_SHARE` / `_nv000663rm`).
    shared_all: bool,
    shared_pid: u32,
}

pub struct Server<const C: usize, const R: usize, A: RmAlloc = DefaultAlloc> {
    clients: Slab<Client, C, A>,
    resources: Slab<Resource, R, A>,
    /// RsServer `clientCurrentHandleIndex`.
    client_index: u32,
    /// Pending-free list of the request being served (slot numbers).
    order: DynVec<usize, A>,
}

impl<const C: usize, const R: usize, A: RmAlloc> Default for Server<C, R, A> {
    fn default() -> Self {
        Self::new()
    }
}

/// A command with a zero command or interface field is a NULL command: it succeeds before
/// any other check.
pub const fn is_null_command(cmd: u32) -> bool {
    cmd & 0x3fff == 0
}

/// R620 (620.73.04) resized RM controls whose parameter struct size changed relative to
/// the 580.178.04 export table (`captures/golden/controls.tsv`).
pub const fn r620_resized_control(cmd: u32) -> Option<u32> {
    match cmd {
        0x0073_010c => Some(20),
        0x2080_0102 => Some(588),
        0x2080_0110 => Some(68),
        0x2080_019f => Some(688),
        0x2080_121b => Some(10_264),
        0x2080_3002 => Some(27_704),
        0x2080_852e => Some(1_432),
        0x2080_a612 => Some(54_352),
        0x2080_a618 => Some(20_512),
        0x2081_0108 => Some(1_376),
        _ => None,
    }
}

/// Returns `true` when `size` matches either the 580.178.04 table size, the 620.73.04
/// resized control size, or the deprecated `0x101` (40-byte) build-version converter.
pub fn control_size_matches(cmd: u32, size: u32) -> bool {
    if cmd == client::CMD_BUILD_VERSION {
        return size == 40;
    }
    control_info(cmd)
        .is_some_and(|m| m.param_size == size || r620_resized_control(cmd) == Some(size))
}

/// Static synthetic descriptors for controls handled outside the 580 class export table
/// (`0x3d0f` OS-Unix 620 control, `0x20800802` BIOS info v1, `0x20801802` bus info v1).
const SYNTH_CMD_3D0F: ControlMethod = ControlMethod {
    class: 0,
    id: 0x0000_3d0f,
    flags: 0x48,
    access_right: 0,
    param_size: 4,
    handler: 0,
};
const SYNTH_CMD_2080_0802: ControlMethod = ControlMethod {
    class: 0x4b01b3,
    id: 0x2080_0802,
    flags: 0x48,
    access_right: 0,
    param_size: 16,
    handler: 0,
};
const SYNTH_CMD_2080_1802: ControlMethod = ControlMethod {
    class: 0x4b01b3,
    id: 0x2080_1802,
    flags: 0x48,
    access_right: 0,
    param_size: 16,
    handler: 0,
};

/// `_nv054283rm` (rmapiutilGetControlInfo): the class is named by the command's upper half
/// and only that class's own export table is searched.
pub fn control_info(cmd: u32) -> Option<&'static ControlMethod> {
    if let Some(desc) = resources::lookup(cmd >> 16) {
        if let Some(method) = object_method(desc.internal_class, cmd) {
            return Some(method);
        }
    }
    if let Some(method) = METHODS.iter().find(|method| method.id == cmd) {
        return Some(method);
    }
    match cmd {
        0x0000_3d0f => Some(&SYNTH_CMD_3D0F),
        0x2080_0802 => Some(&SYNTH_CMD_2080_0802),
        0x2080_1802 => Some(&SYNTH_CMD_2080_1802),
        _ => None,
    }
}

fn find_method(class: u32, cmd: u32) -> Option<&'static ControlMethod> {
    METHODS
        .binary_search_by(|method| (method.class, method.id).cmp(&(class, cmd)))
        .ok()
        .map(|index| &METHODS[index])
}

/// The object's class first, then its ancestors, as `resControlLookup` walks them.
fn object_method(class: u32, cmd: u32) -> Option<&'static ControlMethod> {
    if let Some(method) = find_method(class, cmd) {
        return Some(method);
    }
    let ancestors = ANCESTORS
        .binary_search_by(|entry| entry.0.cmp(&class))
        .ok()
        .map(|index| ANCESTORS[index].1)?;
    ancestors
        .iter()
        .find_map(|ancestor| find_method(*ancestor, cmd))
}

impl<const C: usize, const R: usize, A: RmAlloc> Server<C, R, A> {
    pub const fn new() -> Self {
        Self {
            clients: Slab::new(),
            resources: Slab::new(),
            client_index: 0,
            order: DynVec::new(),
        }
    }
    pub fn client_count(&self) -> usize {
        self.clients.iter().flatten().count()
    }
    pub fn resource_count(&self) -> usize {
        self.resources.iter().flatten().count()
    }
    pub fn client_exists(&self, handle: u32) -> bool {
        self.client_slot(handle).is_some()
    }
    /// The file a client was allocated through.
    pub fn client_owner(&self, handle: u32) -> Option<u64> {
        let slot = self.client_slot(handle)?;
        self.clients[slot].map(|client| client.owner)
    }
    /// The process a client was allocated by (`RmClient::ProcID`); 0 for a client the kernel made.
    pub fn client_pid(&self, handle: u32) -> Option<u32> {
        let slot = self.client_slot(handle)?;
        self.clients[slot].map(|client| client.pid)
    }
    /// Parent and class of a live object; the client's root object has parent 0.
    pub fn object(&self, client: u32, handle: u32) -> Option<ObjectRef> {
        self.client_slot(client)?;
        if handle == client {
            return Some(ObjectRef {
                client,
                handle,
                parent: 0,
                class: ROOT_CLASS,
                internal_class: CLIENT_CLASS_ID,
            });
        }
        self.resource_slot(client, handle)
            .and_then(|slot| self.resources[slot])
            .map(|resource| resource.object())
    }
    /// The share policies recorded for a client by 0xd04.
    pub fn share_list(&self, client: u32) -> Option<&ShareList> {
        let slot = self.client_slot(client)?;
        self.clients[slot].as_ref().map(|entry| &entry.share)
    }

    /// Cross-process share policy (`_nv000655rm` -> `serverDupResource` ->
    /// `clientCanShareResource`): `caller` may take a reference to `(client, handle)` when it
    /// owns the client, has the same non-zero PID, is admin, or the resource was shared with
    /// it through `NV_ESC_RM_SHARE` (`_nv000663rm`). Returns the resource slot.
    fn share_check(&self, caller: &Caller, client: u32, handle: u32) -> Result<usize, NvStatus> {
        let Some(slot) = self.resource_slot(client, handle) else {
            return Err(status::OBJECT_NOT_FOUND);
        };
        let Some(res) = self.resources[slot] else {
            return Err(status::OBJECT_NOT_FOUND);
        };
        let src_owner = self.client_owner(client);
        let src_pid = self
            .client_slot(client)
            .and_then(|s| self.clients[s])
            .map_or(0, |c| c.pid);
        let allowed = src_owner == Some(caller.owner)
            || caller.admin
            || (caller.pid != 0 && src_pid == caller.pid)
            || res.shared_all
            || (res.shared_pid != 0 && caller.pid != 0 && res.shared_pid == caller.pid);
        if !allowed {
            return Err(status::INSUFFICIENT_PERMISSIONS);
        }
        Ok(slot)
    }

    /// The share policy of [`Self::dup_resource`] for kernel paths that take a reference to
    /// a user's object without an RM dup of their own (the integrated UVM node's
    /// `uvm_rm_user_object_t` arguments, which the original dups through RM).
    pub fn may_share(&self, caller: &Caller, client: u32, handle: u32) -> Result<(), NvStatus> {
        self.share_check(caller, client, handle).map(|_| ())
    }

    /// `serverDupResource` (`NV_ESC_RM_DUP_OBJECT`): duplicates `(src_client, src_handle)`
    /// into `(dst_client, dst_parent, *dst_handle)`.
    pub fn dup_resource(
        &mut self,
        caller: &Caller,
        dst_client: u32,
        dst_parent: u32,
        dst_handle: &mut u32,
        src_client: u32,
        src_handle: u32,
    ) -> Result<ObjectRef, NvStatus> {
        let Some(dst_client_slot) = self.client_slot(dst_client) else {
            return Err(status::INVALID_CLIENT);
        };
        if self.clients[dst_client_slot].is_none_or(|c| c.owner != caller.owner) {
            return Err(status::INVALID_CLIENT);
        }
        if !self.object_exists(dst_client, dst_parent) {
            return Err(status::INVALID_OBJECT_PARENT);
        }
        let src_slot = self.share_check(caller, src_client, src_handle)?;
        let Some(src) = self.resources[src_slot] else {
            return Err(status::OBJECT_NOT_FOUND);
        };
        let handle = if *dst_handle == 0 {
            self.generate_resource_handle(dst_client_slot)?
        } else {
            if *dst_handle == dst_client
                || (RESTRICTED_FIRST..=RESTRICTED_LAST).contains(dst_handle)
            {
                return Err(status::INVALID_OBJECT_HANDLE);
            }
            if self.object_exists(dst_client, *dst_handle) {
                return Err(status::INSERT_DUPLICATE_NAME);
            }
            *dst_handle
        };
        *dst_handle = handle;
        let Some(slot) = self.resources.alloc_slot() else {
            return Err(status::INSUFFICIENT_RESOURCES);
        };
        let dup = Resource {
            client: dst_client,
            handle,
            parent: dst_parent,
            class: src.class,
            internal_class: src.internal_class,
            high_priority: src.high_priority,
            invalidated: false,
            shared_all: false,
            shared_pid: 0,
        };
        self.resources[slot] = Some(dup);
        Ok(dup.object())
    }

    /// `NV_ESC_RM_SHARE` (`_nv000663rm`): updates the share policy of `(client, handle)`.
    pub fn share_resource(
        &mut self,
        caller: &Caller,
        client: u32,
        handle: u32,
        target: u32,
        share_type: u16,
        action: u16,
    ) -> NvStatus {
        if self.client_owner(client) != Some(caller.owner) {
            return status::INVALID_CLIENT;
        }
        let Some(slot) = self.resource_slot(client, handle) else {
            return status::OBJECT_NOT_FOUND;
        };
        let Some(res) = self.resources[slot].as_mut() else {
            return status::OBJECT_NOT_FOUND;
        };
        // RS_SHARE_ACTION_FLAG_SHARE = 1, RS_SHARE_ACTION_FLAG_REVOKE = 2.
        // RS_SHARE_TYPE_PID = 5 (target = PID); other share types grant broad share.
        if action == 2 {
            res.shared_all = false;
            res.shared_pid = 0;
        } else if share_type == 5 && target != 0 {
            res.shared_pid = target;
        } else {
            res.shared_all = true;
        }
        status::OK
    }

    /// Returns `(class, internal_class, high_priority)` for a live resource handle.
    pub fn resource_meta(&self, client: u32, handle: u32) -> Option<(u32, u32, bool)> {
        let slot = self.resource_slot(client, handle)?;
        let res = self.resources[slot]?;
        Some((res.class, res.internal_class, res.high_priority))
    }

    /// Inserts a duplicated resource into `(dst_client, dst_parent, *dst_handle)` from
    /// exported metadata (`NV0000_CTRL_CMD_OS_UNIX_IMPORT_OBJECT(S)_FROM_FD`).
    #[allow(clippy::too_many_arguments)]
    pub fn import_resource(
        &mut self,
        caller: &Caller,
        dst_client: u32,
        dst_parent: u32,
        dst_handle: &mut u32,
        class: u32,
        internal_class: u32,
        high_priority: bool,
    ) -> Result<ObjectRef, NvStatus> {
        let Some(dst_client_slot) = self.client_slot(dst_client) else {
            return Err(status::INVALID_CLIENT);
        };
        if self.clients[dst_client_slot].is_none_or(|c| c.owner != caller.owner) {
            return Err(status::INVALID_CLIENT);
        }
        if !self.object_exists(dst_client, dst_parent) {
            return Err(status::INVALID_OBJECT_PARENT);
        }
        let handle = if *dst_handle == 0 {
            self.generate_resource_handle(dst_client_slot)?
        } else {
            if *dst_handle == dst_client
                || (RESTRICTED_FIRST..=RESTRICTED_LAST).contains(dst_handle)
            {
                return Err(status::INVALID_OBJECT_HANDLE);
            }
            if self.object_exists(dst_client, *dst_handle) {
                return Err(status::INSERT_DUPLICATE_NAME);
            }
            *dst_handle
        };
        *dst_handle = handle;
        let Some(slot) = self.resources.alloc_slot() else {
            return Err(status::INSUFFICIENT_RESOURCES);
        };
        let dup = Resource {
            client: dst_client,
            handle,
            parent: dst_parent,
            class,
            internal_class,
            high_priority,
            invalidated: false,
            shared_all: false,
            shared_pid: 0,
        };
        self.resources[slot] = Some(dup);
        Ok(dup.object())
    }

    fn client_slot(&self, handle: u32) -> Option<usize> {
        self.clients
            .iter()
            .position(|entry| entry.is_some_and(|client| client.handle == handle))
    }
    fn resource_slot(&self, client: u32, handle: u32) -> Option<usize> {
        self.resources.iter().position(|entry| {
            entry.is_some_and(|resource| resource.client == client && resource.handle == handle)
        })
    }
    fn invalidated(&self, client: u32, handle: u32) -> bool {
        self.resource_slot(client, handle)
            .and_then(|slot| self.resources[slot])
            .is_some_and(|resource| resource.invalidated)
    }
    fn object_exists(&self, client: u32, handle: u32) -> bool {
        handle == client || self.resource_slot(client, handle).is_some()
    }

    /// `_serverCreateEntryAndLockForNewClient` with a zero handle: the index advances once
    /// per attempt; inside a bucket an occupied handle moves on by the bucket count; leaving
    /// the handle prefix means trying the next index.
    fn generate_client_handle(&mut self) -> Result<u32, NvStatus> {
        let mut index = self.client_index;
        let first_bucket = index & CLIENT_BUCKET_MASK;
        loop {
            let start = CLIENT_HANDLE_BASE | index;
            index = if index >= CLIENT_INDEX_MASK {
                0
            } else {
                index + 1
            };
            if index & CLIENT_BUCKET_MASK == first_bucket {
                return Err(status::INSUFFICIENT_RESOURCES);
            }
            let mut handle = start;
            let mut steps = 0;
            let max_steps = self.clients.len();
            while self.client_exists(handle) && steps <= max_steps {
                handle = handle.wrapping_add(CLIENT_BUCKET_COUNT);
                steps += 1;
            }
            if handle & !CLIENT_INDEX_MASK == start & !CLIENT_INDEX_MASK {
                self.client_index = index;
                return Ok(handle);
            }
        }
    }

    fn alloc_client(
        &mut self,
        caller: &Caller,
        request: &mut Alloc,
        params: &mut [u8],
    ) -> NvStatus {
        let Some(slot) = self.clients.alloc_slot() else {
            return status::INSUFFICIENT_RESOURCES;
        };
        let handle = if request.root == 0 {
            match self.generate_client_handle() {
                Ok(handle) => handle,
                Err(status) => return status,
            }
        } else {
            if self.client_exists(request.root) {
                return status::INSERT_DUPLICATE_NAME;
            }
            request.root
        };
        // serverAllocClient stores the handle as hResource before the client object exists;
        // it stays in the reply when construction then fails.
        request.new = handle;
        if request.parent != 0 {
            return status::OBJECT_NOT_FOUND;
        }
        self.clients[slot] = Some(Client {
            handle,
            owner: caller.owner,
            pid: caller.pid,
            generator: 0,
            share: ShareList::new(),
        });
        if params.len() >= 4 {
            params[..4].copy_from_slice(&handle.to_le_bytes());
        }
        status::OK
    }

    /// `_nv019538rm` (clientGenResourceHandle).
    fn generate_resource_handle(&mut self, slot: usize) -> Result<u32, NvStatus> {
        let client = self.clients[slot].expect("client slot is live");
        let mut generator = client.generator;
        let mut first = None;
        let result = loop {
            let handle = RESOURCE_HANDLE_BASE + generator % RESOURCE_HANDLE_COUNT;
            generator = generator.wrapping_add(1);
            if !self.object_exists(client.handle, handle) {
                break Ok(handle);
            }
            match first {
                None => first = Some(handle),
                Some(start) if start == handle => break Err(status::INSUFFICIENT_RESOURCES),
                Some(_) => {}
            }
        };
        if let Some(entry) = self.clients[slot].as_mut() {
            entry.generator = generator;
        }
        result
    }

    /// `NV_ESC_RM_ALLOC` after the dispatcher. `pointer_nonnull` says whether the caller
    /// passed a parameter pointer; `params` is the copied-in block, whose length is
    /// `resources::parameter_size(class, pointer_nonnull)` (empty when that fails: the
    /// failure is reported from here). The size field of NVOS64 is not consulted, as in the
    /// original.
    pub fn alloc<O: Objects>(
        &mut self,
        caller: &Caller,
        request: &mut Alloc,
        pointer_nonnull: bool,
        params: &mut [u8],
        objects: &mut O,
    ) -> NvStatus {
        // serverAllocApiCopyIn (_nv056291rm): class and parameter rules come first.
        let expected = match resources::parameter_size(request.class, pointer_nonnull) {
            Ok(size) => size as usize,
            Err(status) => return status,
        };
        if params.len() != expected {
            return status::INVALID_ARGUMENT;
        }
        if request.flags & ALLOC_FLAG_SERIALIZED != 0 {
            return status::LIB_RM_VERSION_MISMATCH;
        }
        if escape::is_client_class(request.class) {
            return self.alloc_client(caller, request, params);
        }
        let Some(descriptor) = resources::lookup(request.class) else {
            return status::INVALID_CLASS;
        };
        let Some(client_slot) = self.client_slot(request.root) else {
            return status::INVALID_OBJECT_HANDLE;
        };
        let client = self.clients[client_slot].expect("client slot is live");
        if client.owner != caller.owner {
            return status::INVALID_CLIENT;
        }
        // _nv056299rm from here on.
        if descriptor.flags & CLASS_KERNEL_PRIVILEGED != 0
            || (descriptor.flags & CLASS_PRIVILEGED != 0 && !caller.admin)
        {
            return status::INSUFFICIENT_PERMISSIONS;
        }
        let parent = if request.new == request.root {
            if !descriptor.parents.is_empty() {
                return status::INVALID_OBJECT_PARENT;
            }
            None
        } else {
            match self.object(request.root, request.parent) {
                Some(parent) => Some(parent),
                None => return status::OBJECT_NOT_FOUND,
            }
        };
        if descriptor.flags & CLASS_INTERNAL_ONLY != 0 {
            return status::INVALID_CLASS;
        }
        if let Some(parent) = parent {
            if !descriptor.multi_instance
                && self.resources.iter().flatten().any(|resource| {
                    resource.client == request.root
                        && resource.parent == parent.handle
                        && resource.internal_class == descriptor.internal_class
                })
            {
                return status::STATE_IN_USE;
            }
            if !descriptor.any_parent && !descriptor.parents.contains(&parent.internal_class) {
                return status::INVALID_OBJECT_PARENT;
            }
        }
        // clientAssignResourceHandle (_nv019503rm).
        let handle = if request.new == 0 {
            match self.generate_resource_handle(client_slot) {
                Ok(handle) => handle,
                Err(status) => return status,
            }
        } else {
            if request.new == request.root
                || (RESTRICTED_FIRST..=RESTRICTED_LAST).contains(&request.new)
            {
                return status::INVALID_OBJECT_HANDLE;
            }
            if self.object_exists(request.root, request.new) {
                return status::INSERT_DUPLICATE_NAME;
            }
            request.new
        };
        request.new = handle;
        let Some(slot) = self.resources.alloc_slot() else {
            return status::INSUFFICIENT_RESOURCES;
        };
        let resource = Resource {
            client: request.root,
            handle,
            parent: parent.map_or(request.root, |parent| parent.handle),
            class: request.class,
            internal_class: descriptor.internal_class,
            high_priority: descriptor.free_priority != 0,
            invalidated: false,
            shared_all: false,
            shared_pid: 0,
        };
        let clients = &self.clients;
        let owner_of = |handle: u32| {
            clients
                .iter()
                .flatten()
                .find(|client| client.handle == handle)
                .map(|client| client.owner)
        };
        let isolation_of = |handle: u32| {
            clients
                .iter()
                .flatten()
                .find(|client| client.handle == handle)
                .map(|client| {
                    if client.pid != 0 {
                        u64::from(client.pid)
                    } else {
                        client.owner
                    }
                })
        };
        // Internal allocations of the constructor: handles come from the client's
        // generator (`_nv019538rm`), in the order the constructor asks.
        let generator = core::cell::Cell::new(
            self.clients[client_slot].map_or(client.generator, |entry| entry.generator),
        );
        let pending = core::cell::Cell::new([(0u32, 0u32, 0u32); INTERNAL_PER_REQUEST]);
        let count = core::cell::Cell::new(0usize);
        let resources = &self.resources;
        let free_slots = resources.free_slots_capped(INTERNAL_PER_REQUEST + 1);
        let max_tries = resources.len() + INTERNAL_PER_REQUEST + 1;
        let internal = |parent: u32, class: u32| {
            if count.get() >= INTERNAL_PER_REQUEST || count.get() + 1 >= free_slots {
                return None;
            }
            let mut tries = 0;
            let found = loop {
                let candidate = RESOURCE_HANDLE_BASE + generator.get() % RESOURCE_HANDLE_COUNT;
                generator.set(generator.get().wrapping_add(1));
                let used = candidate == handle
                    || resources.iter().flatten().any(|resource| {
                        resource.client == request.root && resource.handle == candidate
                    });
                if !used {
                    break candidate;
                }
                tries += 1;
                if tries > max_tries {
                    return None;
                }
            };
            let mut list = pending.get();
            list[count.get()] = (found, parent, class);
            pending.set(list);
            count.set(count.get() + 1);
            Some(found)
        };
        let scope = Scope {
            caller,
            owner_of: &owner_of,
            isolation_of: &isolation_of,
            internal: &internal,
        };
        let constructed = objects.construct(&resource.object(), descriptor, params, &scope);
        let (generator, pending, count) = (generator.get(), pending.get(), count.get());
        if let Some(entry) = self.clients[client_slot].as_mut() {
            entry.generator = generator;
        }
        if constructed != status::OK {
            return constructed;
        }
        self.resources[slot] = Some(resource);
        for (handle, parent, class) in pending.iter().take(count) {
            let Some(descriptor) = resources::lookup(*class) else {
                continue;
            };
            let _ = self.resources.insert(Resource {
                client: request.root,
                handle: *handle,
                parent: *parent,
                class: *class,
                internal_class: descriptor.internal_class,
                high_priority: descriptor.free_priority != 0,
                invalidated: false,
                shared_all: false,
                shared_pid: 0,
            });
        }
        status::OK
    }

    fn list_len(&self) -> usize {
        self.order.len()
    }
    /// listRemove + listPrependExisting on the pending-free list.
    fn move_to_front(&mut self, slot: usize) {
        let end = match self
            .order
            .as_slice()
            .iter()
            .position(|entry| *entry == slot)
        {
            Some(position) => position,
            None => {
                if !self.order.try_push(slot) {
                    return;
                }
                self.order.len() - 1
            }
        };
        // black_box: a plain shift loop is lowered to memmove, which the kernel build of
        // this crate cannot link.
        let mut index = end;
        while index > 0 {
            self.order[index] = core::hint::black_box(self.order[index - 1]);
            index -= 1;
        }
        self.order[0] = slot;
    }
    /// The next child of `parent` after `after` in the child map's order: NVOC class id,
    /// then handle.
    fn next_child(&self, client: u32, parent: u32, after: Option<(u32, u32)>) -> Option<usize> {
        let mut best: Option<(usize, (u32, u32))> = None;
        for (slot, entry) in self.resources.iter().enumerate() {
            let Some(resource) = entry else { continue };
            if resource.client != client || resource.parent != parent {
                continue;
            }
            let key = (resource.internal_class, resource.handle);
            if after.is_some_and(|after| key <= after) {
                continue;
            }
            if best.is_none_or(|(_, best_key)| key < best_key) {
                best = Some((slot, key));
            }
        }
        best.map(|(slot, _)| slot)
    }
    /// The next live (non-invalidated) dependant of `object` after `after` in
    /// `(internal_class, handle)` order (`depRefMap`).
    fn next_dependant<O: Objects>(
        &self,
        object: &ObjectRef,
        after: Option<(u32, u32)>,
        objects: &O,
    ) -> Option<usize> {
        let mut best: Option<(usize, (u32, u32))> = None;
        for (slot, entry) in self.resources.iter().enumerate() {
            let Some(resource) = entry else { continue };
            if resource.client != object.client || resource.invalidated {
                continue;
            }
            if !objects.depends_on(&resource.object(), object) {
                continue;
            }
            let key = (resource.internal_class, resource.handle);
            if after.is_some_and(|after| key <= after) {
                continue;
            }
            if best.is_none_or(|(_, best_key)| key < best_key) {
                best = Some((slot, key));
            }
        }
        best.map(|(slot, _)| slot)
    }
    /// `clientUpdatePendingFreeList(target, move)`: prepends `slot` (or moves it to the
    /// front when `move_to_front`), then recurses on its children in `(internal_class,
    /// handle)` order and its live dependants in `(internal_class, handle)` order.
    fn update_pending<O: Objects>(
        &mut self,
        slot: usize,
        move_to_front: bool,
        objects: &O,
        depth: u8,
    ) {
        if depth >= 16 {
            return;
        }
        let Some(current) = self.resources[slot] else {
            return;
        };
        let present = self.order.as_slice().contains(&slot);
        if !present || move_to_front {
            self.move_to_front(slot);
        }
        let object = current.object();
        let mut after = None;
        while let Some(child) = self.next_child(current.client, current.handle, after) {
            let child_res = self.resources[child].expect("slot is live");
            after = Some((child_res.internal_class, child_res.handle));
            self.update_pending(child, true, objects, depth + 1);
        }
        let mut after = None;
        while let Some(dep) = self.next_dependant(&object, after, objects) {
            let dep_res = self.resources[dep].expect("slot is live");
            after = Some((dep_res.internal_class, dep_res.handle));
            self.update_pending(dep, true, objects, depth + 1);
        }
    }
    /// Builds the pending-free list for `target` (a resource slot) or, with `None`, for
    /// every resource of `client`: serverFreeResourceTree's clientUpdatePendingFreeList and
    /// the RmClient post-processing `rmclientPostProcessPendingFreeList`, which moves each
    /// high-priority resource (class record `freePriority` 1) and its subtree to the front.
    fn build_free_order<O: Objects>(&mut self, client: u32, target: Option<usize>, objects: &O) {
        self.order.clear();
        match target {
            Some(slot) => self.update_pending(slot, false, objects, 0),
            None => {
                let mut after = None;
                while let Some(child) = self.next_child(client, client, after) {
                    let resource = self.resources[child].expect("slot is live");
                    after = Some((resource.internal_class, resource.handle));
                    self.update_pending(child, true, objects, 0);
                }
            }
        }
        // The walk visits the list as it stood before each move; a moved entry lands in
        // front of the walk, so visiting by handle of the remembered successor is exact.
        let mut position = 0;
        while position < self.list_len() {
            let slot = self.order[position];
            let next = if position + 1 < self.list_len() {
                Some(self.order[position + 1])
            } else {
                None
            };
            if target.is_some_and(|target| target == slot) {
                break;
            }
            if self.resources[slot].is_some_and(|resource| resource.high_priority) {
                self.update_pending(slot, true, objects, 0);
            }
            let Some(next_slot) = next else {
                break;
            };
            position = self
                .order
                .as_slice()
                .iter()
                .position(|entry| *entry == next_slot)
                .unwrap_or(self.order.len());
        }
    }

    /// Whether `slot` is `ancestor` or a descendant of `ancestor` in the parent tree.
    fn is_in_subtree(&self, slot: usize, ancestor: usize) -> bool {
        if slot == ancestor {
            return true;
        }
        let Some(root) = self.resources[ancestor] else {
            return false;
        };
        let mut current = self.resources[slot];
        for _ in 0..16 {
            let Some(res) = current else {
                return false;
            };
            if res.client != root.client {
                return false;
            }
            if res.parent == root.handle {
                return true;
            }
            if res.parent == res.client || res.parent == 0 {
                return false;
            }
            current = self
                .resource_slot(res.client, res.parent)
                .and_then(|parent_slot| self.resources[parent_slot]);
        }
        false
    }

    /// `NV_ESC_RM_FREE`. The `hObjectParent` field of NVOS00 is not passed on by the
    /// original thunk `_nv000641rm` and is not looked at here.
    pub fn free<O: Objects>(
        &mut self,
        caller: &Caller,
        root: u32,
        object: u32,
        objects: &mut O,
    ) -> Freed {
        let fail = |status| Freed {
            status,
            client: false,
        };
        let Some(client_slot) = self.client_slot(root) else {
            return fail(status::INVALID_OBJECT_HANDLE);
        };
        if self.clients[client_slot].is_some_and(|client| client.owner != caller.owner) {
            return fail(status::INVALID_CLIENT);
        }
        if object == root {
            self.free_client(client_slot, objects);
            return Freed {
                status: status::OK,
                client: true,
            };
        }
        let Some(slot) = self.resource_slot(root, object) else {
            // Compatibility mode of serverFreeResourceTreeLockAndFindResource.
            return fail(status::OK);
        };
        self.build_free_order(root, Some(slot), objects);
        self.destroy_listed(Some(slot), objects);
        fail(status::OK)
    }

    fn destroy_listed<O: Objects>(&mut self, target: Option<usize>, objects: &mut O) {
        let mut deferred_nested: Option<(u32, u32)> = None;
        let len = self.order.len();
        for position in 0..len {
            let slot = self.order[position];
            let Some(resource) = self.resources[slot] else {
                continue;
            };
            let object = resource.object();
            let real_free = match target {
                None => true,
                Some(ancestor) => self.is_in_subtree(slot, ancestor),
            };
            let nested = objects.nested_free(&object);
            if real_free {
                self.resources[slot] = None;
            } else if let Some(entry) = self.resources[slot].as_mut() {
                entry.invalidated = true;
            }
            objects.destruct(&object);
            if let Some(nested_handle) = nested {
                if let Some(nested_slot) = self.resource_slot(object.client, nested_handle) {
                    // If the nested handle is already on our pending list after `position`
                    // (e.g. a group's 0x90 child freed by 0x93 while invalidating a TSG),
                    // destroy and remove it right here so it is gone on later frees.
                    let in_list = self.order.as_slice()[position + 1..].contains(&nested_slot);
                    if in_list {
                        if let Some(nested_res) = self.resources[nested_slot].take() {
                            objects.destruct(&nested_res.object());
                        }
                    } else if target.is_some() {
                        // Outside the target's list (e.g. a device-parented channel's
                        // RM-allocated 0xa06c group): free after this list completes.
                        deferred_nested = Some((object.client, nested_handle));
                    }
                }
            }
        }
        if let Some((client, handle)) = deferred_nested {
            self.free_object(client, handle, objects);
        }
    }

    fn free_client<O: Objects>(&mut self, client_slot: usize, objects: &mut O) {
        let client = self.clients[client_slot].expect("client slot is live");
        self.build_free_order(client.handle, None, objects);
        self.destroy_listed(None, objects);
        objects.destruct(&ObjectRef {
            client: client.handle,
            handle: client.handle,
            parent: 0,
            class: ROOT_CLASS,
            internal_class: CLIENT_CLASS_ID,
        });
        self.clients[client_slot] = None;
    }

    /// Frees `handle` of `client` and its subtree whoever asks: the adapter of the GPU the
    /// object is bound to is being shut down (public `RmShutdownAdapter`, which deletes the
    /// devices of every client on that GPU before it detaches it).
    pub fn free_object<O: Objects>(&mut self, client: u32, handle: u32, objects: &mut O) -> bool {
        let Some(slot) = self.resource_slot(client, handle) else {
            return false;
        };
        self.build_free_order(client, Some(slot), objects);
        self.destroy_listed(Some(slot), objects);
        true
    }

    /// Frees every client that was allocated through `owner` (`rm_cleanup_file_private`).
    /// Returns how many clients were freed.
    pub fn close_owner<O: Objects>(&mut self, owner: u64, objects: &mut O) -> usize {
        let mut freed = 0;
        for slot in 0..self.clients.len() {
            if self.clients[slot].is_some_and(|client| client.owner == owner) {
                self.free_client(slot, objects);
                freed += 1;
            }
        }
        freed
    }

    /// The checks of `_rmapiRmControl` that precede the parameter copy.
    pub fn control_plan(&self, caller: &Caller, request: &Control) -> ControlPlan {
        if is_null_command(request.cmd) {
            return ControlPlan::Done(status::OK);
        }
        if request.flags & CONTROL_FLAGS_REJECTED != 0 {
            return ControlPlan::Done(status::INVALID_ARGUMENT);
        }
        if request.cmd == client::CMD_BUILD_VERSION {
            // Deprecated command: _nv014199rm hands it to a converter that copies its own
            // 40-byte structure whatever size the caller declared.
            if request.flags & CONTROL_FLAG_SERIALIZED != 0 {
                return ControlPlan::Done(status::NOT_SUPPORTED);
            }
            if !request.pointer_nonnull {
                return ControlPlan::Done(status::INVALID_ARGUMENT);
            }
            return ControlPlan::Copy(40);
        }
        let Some(slot) = self.client_slot(request.client) else {
            return ControlPlan::Done(status::INVALID_CLIENT);
        };
        if self.clients[slot].is_some_and(|client| client.owner != caller.owner) {
            return ControlPlan::Done(status::INVALID_CLIENT);
        }
        if control_info(request.cmd).is_some_and(|method| {
            method.param_size != request.params_size
                && r620_resized_control(request.cmd) != Some(request.params_size)
        }) || (request.params_size != 0) != request.pointer_nonnull
        {
            return ControlPlan::Done(status::INVALID_ARGUMENT);
        }
        ControlPlan::Copy(request.params_size as usize)
    }

    /// `NV_ESC_RM_CONTROL`. `params` holds the bytes [`Self::control_plan`] asked for.
    /// `writes` receives the string copies of 0x101, to be performed by the adapter.
    pub fn control<O: Objects, S: SystemView>(
        &mut self,
        caller: &Caller,
        request: &Control,
        params: &mut [u8],
        system: &S,
        objects: &mut O,
        writes: &mut UserWrites,
    ) -> NvStatus {
        writes.count = 0;
        let expected = match self.control_plan(caller, request) {
            ControlPlan::Done(status) => return status,
            ControlPlan::Copy(size) => size,
        };
        if params.len() != expected {
            return status::INVALID_ARGUMENT;
        }
        if request.cmd == client::CMD_BUILD_VERSION {
            // The converter runs 0x13e on (hClient, hClient) with kernel credentials: the
            // client has to exist, the object handle and the calling file are not checked.
            if !self.client_exists(request.client) {
                return status::INVALID_CLIENT;
            }
            return client::build_version(params, writes);
        }
        let Some(object) = self.object(request.client, request.object) else {
            return status::OBJECT_NOT_FOUND;
        };
        if self.invalidated(request.client, request.object) {
            return status::RESOURCE_LOST;
        }
        let synth;
        let method = if let Some(method) = object_method(object.internal_class, request.cmd) {
            method
        } else if ((request.cmd == crate::rmapi::gpu::CMD_BUS_INFO
            || request.cmd == crate::rmapi::gpu::CMD_BIOS_INFO)
            && object.class == crate::rmapi::gpu::CLASS_SUBDEVICE
            && request.params_size == 16)
            || (request.cmd == 0x80_1b01
                && object.class == crate::rmapi::gpu::CLASS_DEVICE
                && request.params_size == 16)
        {
            // Deprecated v1 converter commands (not in NVOC_EXPORTED_METHOD_DEF):
            // 0x20801802 BUS_GET_INFO, 0x20800802 BIOS_GET_INFO, 0x00801b01 MSENC_GET_CAPS.
            synth = ControlMethod {
                class: object.internal_class,
                id: request.cmd,
                flags: 0,
                access_right: 0,
                param_size: 16,
                handler: 0,
            };
            &synth
        } else {
            return status::NOT_SUPPORTED;
        };
        if request.flags & CONTROL_FLAG_SERIALIZED != 0 {
            return status::LIB_RM_VERSION_MISMATCH;
        }
        if object.internal_class != CLIENT_CLASS_ID {
            return objects.control(&object, method, params);
        }
        match request.cmd {
            client::CMD_BUILD_VERSION_V2 => client::build_version_v2(params),
            client::CMD_FEATURES => client::features(system, params),
            client::CMD_ATTACHED_IDS => client::attached_ids(system, params),
            client::CMD_ID_INFO => client::id_info(system, params),
            client::CMD_ID_INFO_V2 => client::id_info_v2(system, params),
            client::CMD_PROBED_IDS => client::probed_ids(system, params),
            client::CMD_ATTACH_IDS => client::attach_ids(system, params),
            client::CMD_ACTIVE_DEVICE_IDS => client::active_device_ids(system, params),
            client::CMD_BOOST_GROUP_INFO => client::boost_group_info(params),
            client::CMD_GET_ACCOUNTING_STATE => client::get_accounting_state(system, params),
            client::CMD_MEMOP_ENABLE => client::memop_enable(system, params),
            client::CMD_FABRIC_STATUS => client::fabric_status(system, params),
            client::CMD_P2P_GET_CAPS_V2 | client::CMD_P2P_GET_CAPS_V2_EXT => {
                client::p2p_get_caps_v2(system, params)
            }
            client::CMD_P2P_CAPS_MATRIX => client::p2p_caps_matrix(system, params),
            client::CMD_DETACH_IDS => client::detach_ids(system, params),
            client::CMD_GET_PCI_INFO => client::get_pci_info(system, params),
            client::CMD_QUERY_DRAIN_STATE => client::query_drain_state(system, params),
            client::CMD_WAIT_ATTACH_NODES => client::wait_attach_nodes(system, params),
            client::CMD_SET_INHERITED_SHARE_POLICY => {
                let slot = self
                    .client_slot(request.client)
                    .expect("checked by the plan");
                let (left, rest) = self.clients.as_mut_slice().split_at_mut(slot);
                let (cur, right) = rest.split_at_mut(1);
                let entry = cur[0].as_mut().expect("client slot is live");
                let cur_handle = entry.handle;
                entry.share.set_inherited(request.client, params, |handle| {
                    handle == cur_handle
                        || left.iter().flatten().any(|c| c.handle == handle)
                        || right.iter().flatten().any(|c| c.handle == handle)
                })
            }
            // The other RmClientResource commands have no body yet, unless the class
            // table answers them from its objects.
            _ => objects.client_control(request.client, request.cmd, params),
        }
    }
}

impl Resource {
    fn object(&self) -> ObjectRef {
        ObjectRef {
            client: self.client,
            handle: self.handle,
            parent: self.parent,
            class: self.class,
            internal_class: self.internal_class,
        }
    }
}
