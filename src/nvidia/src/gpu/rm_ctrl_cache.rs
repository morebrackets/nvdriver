//! Per-GPU RM control response cache matching stock 620.73.04 `rmapi_cache.c`,
//! `rmapi_cache_handlers.c`, and CPU-RM static capability tables (`g_*_nvoc.c`).
//!
//! Only strictly GPU-lifetime-immutable controls (or immutable `GET_INFO` indices) with
//! `accessRight == 0` are cached, after all host-side patches (`kernel_view`,
//! `patch_fb_caps_gsp`, `answer_cpu_rm_entries`) have been applied. Valid all-zero.

use crate::le::idx;

const WHOLE_SLOTS: usize = 48;
const WHOLE_MAX_BYTES: usize = 512;
const KEYED_SLOTS: usize = 128;
const KEYED_MAX_BYTES: usize = 280;
const LARGE_SLOTS: usize = 8;
const LARGE_MAX_BYTES: usize = 1536;
const INFO_SLOTS: usize = 320;
const MAX_INFO_STAGED: usize = 128;

#[inline]
fn rd32(buf: &[u8], off: usize) -> u32 {
    idx::u32(buf, off)
}

#[inline]
fn pick_ring_slot(free_idx: Option<usize>, next: &mut usize, cap: usize) -> usize {
    free_idx.unwrap_or_else(|| {
        let i = *next % cap;
        *next = (i + 1) % cap;
        i
    })
}

#[inline]
fn wr32(buf: &mut [u8], off: usize, v: u32) {
    idx::put_u32(buf, off, v);
}

#[derive(Clone, Copy)]
struct WholeSlot {
    cmd: u32,
    len: u16,
    valid: bool,
    data: [u8; WHOLE_MAX_BYTES],
}

impl WholeSlot {
    const fn zeroed() -> Self {
        Self {
            cmd: 0,
            len: 0,
            valid: false,
            data: [0; WHOLE_MAX_BYTES],
        }
    }
}

#[derive(Clone, Copy)]
struct KeyedSlot {
    cmd: u32,
    len: u16,
    valid: bool,
    key: u64,
    data: [u8; KEYED_MAX_BYTES],
}

impl KeyedSlot {
    const fn zeroed() -> Self {
        Self {
            cmd: 0,
            len: 0,
            valid: false,
            key: 0,
            data: [0; KEYED_MAX_BYTES],
        }
    }
}

#[derive(Clone, Copy)]
struct LargeSlot {
    cmd: u32,
    len: u16,
    valid: bool,
    key: u64,
    data: [u8; LARGE_MAX_BYTES],
}

impl LargeSlot {
    const fn zeroed() -> Self {
        Self {
            cmd: 0,
            len: 0,
            valid: false,
            key: 0,
            data: [0; LARGE_MAX_BYTES],
        }
    }
}

#[derive(Clone, Copy, Default)]
struct InfoSlot {
    cmd: u32,
    index: u32,
    data: u32,
    valid: bool,
}

/// Fixed-capacity per-GPU RM control cache (valid all-zero, zero heap allocation).
pub struct RmCtrlCache {
    whole: [WholeSlot; WHOLE_SLOTS],
    keyed: [KeyedSlot; KEYED_SLOTS],
    large: [LargeSlot; LARGE_SLOTS],
    info: [InfoSlot; INFO_SLOTS],
    whole_next: usize,
    keyed_next: usize,
    large_next: usize,
    info_next: usize,
    info_stage: [u32; MAX_INFO_STAGED],
}

impl Default for RmCtrlCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RmCtrlCache {
    pub const fn new() -> Self {
        Self {
            whole: [WholeSlot::zeroed(); WHOLE_SLOTS],
            keyed: [KeyedSlot::zeroed(); KEYED_SLOTS],
            large: [LargeSlot::zeroed(); LARGE_SLOTS],
            info: [InfoSlot {
                cmd: 0,
                index: 0,
                data: 0,
                valid: false,
            }; INFO_SLOTS],
            whole_next: 0,
            keyed_next: 0,
            large_next: 0,
            info_next: 0,
            info_stage: [0; MAX_INFO_STAGED],
        }
    }

    /// Attempts to serve `(class, cmd, params)` from cache. Returns `true` on full cache hit.
    #[inline(never)]
    pub fn try_get(&self, class: u32, cmd: u32, params: &mut [u8]) -> bool {
        if whole_cacheable(class, cmd, params) && params.len() <= WHOLE_MAX_BYTES {
            let want_len = params.len() as u16;
            for slot in &self.whole {
                if slot.valid && slot.cmd == cmd && slot.len == want_len {
                    idx::copy(params, &slot.data[..params.len()]);
                    return true;
                }
            }
            return false;
        }
        if let Some(key) = keyed_cache_key(class, cmd, params) {
            if params.len() <= KEYED_MAX_BYTES {
                let want_len = params.len() as u16;
                for slot in &self.keyed {
                    if slot.valid && slot.cmd == cmd && slot.key == key && slot.len == want_len {
                        idx::copy(params, &slot.data[..params.len()]);
                        return true;
                    }
                }
            }
            return false;
        }
        if let Some(key) = large_cache_key(class, cmd, params) {
            if params.len() <= LARGE_MAX_BYTES {
                let want_len = params.len() as u16;
                for slot in &self.large {
                    if large_slot_matches(cmd, key, want_len, params, slot) {
                        idx::copy(params, &slot.data[..params.len()]);
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Stores a successful (`status == 0`, full `copied_back`) whole-reply or keyed-reply result.
    #[inline(never)]
    pub fn store(&mut self, class: u32, cmd: u32, key_before: Option<u64>, params: &[u8]) {
        if whole_cacheable(class, cmd, params) && params.len() <= WHOLE_MAX_BYTES {
            let len = params.len() as u16;
            let mut free_idx = None;
            for (i, slot) in self.whole.iter_mut().enumerate() {
                if slot.valid && slot.cmd == cmd && slot.len == len {
                    idx::copy(&mut slot.data[..params.len()], params);
                    return;
                }
                if !slot.valid && free_idx.is_none() {
                    free_idx = Some(i);
                }
            }
            let target = pick_ring_slot(free_idx, &mut self.whole_next, WHOLE_SLOTS);
            let slot = &mut self.whole[target];
            slot.cmd = cmd;
            slot.len = len;
            slot.valid = true;
            idx::copy(&mut slot.data[..params.len()], params);
            return;
        }
        if let Some(key) = key_before.or_else(|| keyed_cache_key(class, cmd, params)) {
            if params.len() <= KEYED_MAX_BYTES && keyed_cache_key(class, cmd, params).is_some() {
                let len = params.len() as u16;
                let mut free_idx = None;
                for (i, slot) in self.keyed.iter_mut().enumerate() {
                    if slot.valid && slot.cmd == cmd && slot.key == key && slot.len == len {
                        idx::copy(&mut slot.data[..params.len()], params);
                        return;
                    }
                    if !slot.valid && free_idx.is_none() {
                        free_idx = Some(i);
                    }
                }
                let target = pick_ring_slot(free_idx, &mut self.keyed_next, KEYED_SLOTS);
                let slot = &mut self.keyed[target];
                slot.cmd = cmd;
                slot.len = len;
                slot.key = key;
                slot.valid = true;
                idx::copy(&mut slot.data[..params.len()], params);
                return;
            }
        }
        if is_large_cacheable(class, cmd)
            && params.len() <= LARGE_MAX_BYTES
            && let Some(key) = key_before
        {
            let len = params.len() as u16;
            let mut free_idx = None;
            for (i, slot) in self.large.iter_mut().enumerate() {
                if large_slot_matches(cmd, key, len, params, slot) {
                    idx::copy(&mut slot.data[..params.len()], params);
                    return;
                }
                if !slot.valid && free_idx.is_none() {
                    free_idx = Some(i);
                }
            }
            let target = pick_ring_slot(free_idx, &mut self.large_next, LARGE_SLOTS);
            let slot = &mut self.large[target];
            slot.cmd = cmd;
            slot.len = len;
            slot.key = key;
            slot.valid = true;
            idx::copy(&mut slot.data[..params.len()], params);
        }
    }

    /// Returns the input cache key before executing a keyed control (so in/out fields mutated by
    /// the handler still store under the request key).
    #[inline]
    pub fn pre_key(&self, class: u32, cmd: u32, params: &[u8]) -> Option<u64> {
        keyed_cache_key(class, cmd, params).or_else(|| large_cache_key(class, cmd, params))
    }

    /// Invalidates all keyed cache entries for `cmd` (e.g. `0x9096_0107` after a ZBC table write).
    #[inline]
    pub fn invalidate_keyed(&mut self, cmd: u32) {
        for slot in &mut self.keyed {
            if slot.valid && slot.cmd == cmd {
                slot.valid = false;
            }
        }
    }

    /// Invalidates all whole-reply cache entries for `cmd` (e.g. `0x2080_0131` after `0x2080_0130`).
    #[inline]
    pub fn invalidate_whole(&mut self, cmd: u32) {
        for slot in &mut self.whole {
            if slot.valid && slot.cmd == cmd {
                slot.valid = false;
            }
        }
    }

    /// Attempts to satisfy all `{ index, data }` entries of a `GET_INFO` list (`0x2080_0102`,
    /// `0x2080_1109`, `0x2080_1823`, `0x2080_0810`, `0x2080_1303`, `0x2080_1228`, `0x2080_8159`)
    /// from cached entries plus an optional host-side resolver (`host_value`). Resolves each entry
    /// once into the heap-backed staging buffer and leaves `params` untouched on any miss or
    /// out-of-bounds count.
    #[inline(never)]
    pub fn try_get_info(
        &mut self,
        class: u32,
        cmd: u32,
        params: &mut [u8],
        mut host_value: impl FnMut(u32) -> Option<u32>,
    ) -> bool {
        let Some(max_n) = info_list_max(class, cmd) else {
            return false;
        };
        if params.len() < 4 {
            return false;
        }
        let n = rd32(params, 0) as usize;
        let list_bytes = info_list_bytes(cmd, params.len());
        if n == 0 || n > max_n || n > MAX_INFO_STAGED || n * 8 > list_bytes {
            return false;
        }
        let info = &self.info;
        for (i, slot) in self.info_stage.iter_mut().take(n).enumerate() {
            let idx = rd32(params, 4 + i * 8);
            let Some(val) = host_value(idx).or_else(|| lookup_info_in(info, cmd, idx)) else {
                return false;
            };
            *slot = val;
        }
        for (i, &val) in self.info_stage.iter().take(n).enumerate() {
            wr32(params, 4 + i * 8 + 4, val);
        }
        true
    }

    /// Stores all cacheable `{ index, data }` entries from a successful `GET_INFO` reply.
    #[inline(never)]
    pub fn store_info(&mut self, class: u32, cmd: u32, params: &[u8]) {
        let Some(max_n) = info_list_max(class, cmd) else {
            return;
        };
        if params.len() < 4 {
            return;
        }
        let list_bytes = info_list_bytes(cmd, params.len());
        let n = (rd32(params, 0) as usize).min(max_n).min(list_bytes / 8);
        for i in 0..n {
            let idx = rd32(params, 4 + i * 8);
            if !is_cacheable_info_index(cmd, idx) {
                continue;
            }
            let val = rd32(params, 4 + i * 8 + 4);
            self.insert_info(cmd, idx, val);
        }
    }

    fn insert_info(&mut self, cmd: u32, idx: u32, val: u32) {
        let mut free_idx = None;
        for (i, slot) in self.info.iter_mut().enumerate() {
            if slot.valid && slot.cmd == cmd && slot.index == idx {
                slot.data = val;
                return;
            }
            if !slot.valid && free_idx.is_none() {
                free_idx = Some(i);
            }
        }
        let target = free_idx.unwrap_or_else(|| {
            let i = self.info_next % INFO_SLOTS;
            self.info_next = (i + 1) % INFO_SLOTS;
            i
        });
        self.info[target] = InfoSlot {
            cmd,
            index: idx,
            data: val,
            valid: true,
        };
    }
}

fn lookup_info_in(info: &[InfoSlot; INFO_SLOTS], cmd: u32, idx: u32) -> Option<u32> {
    info.iter()
        .find(|s| s.valid && s.cmd == cmd && s.index == idx)
        .map(|s| s.data)
}

/// Whole-reply GPU-scoped controls marked `RMCTRL_FLAGS_CACHEABLE` or static CPU-RM capabilities
/// in stock 620.73.04 (`g_*_nvoc.c` / `rmapi_cache_handlers.c`).
fn whole_cacheable(class: u32, cmd: u32, params: &[u8]) -> bool {
    match class {
        0x0080 => match cmd {
            0x0080_0280 | 0x0080_0289 | 0x0080_028e | 0x0080_0294 | 0x0080_1307 | 0x0080_1402
            | 0x0080_1713 | 0x0080_1b02 => true,
            0x0080_1109 => {
                params.len() >= 41 && params[24..40].iter().all(|&b| b == 0) && params[40] == 0
            }
            0x0080_180d => params.len() == 12 && rd32(params, 0) == 8,
            _ => false,
        },
        0x2080 => match cmd {
            0x2080_0111 | 0x2080_0119 | 0x2080_0131 | 0x2080_013f | 0x2080_0156 | 0x2080_0169
            | 0x2080_0170 | 0x2080_017e | 0x2080_01a4 | 0x2080_01e6 | 0x2080_1206 | 0x2080_1213
            | 0x2080_1315 | 0x2080_1352 | 0x2080_1363 | 0x2080_1364 | 0x2080_1701 | 0x2080_1801
            | 0x2080_1803 | 0x2080_182a | 0x2080_182b | 0x2080_1830 | 0x2080_183c | 0x2080_2a09
            | 0x2080_2a0a | 0x2080_3601 | 0x2080_8162 | 0x2080_a084 => true,
            0x2080_1227 => {
                params.len() >= 41 && params[24..40].iter().all(|&b| b == 0) && params[40] == 0
            }
            0x2080_122a => params.len() == 24 && params[0..16].iter().all(|&b| b == 0),
            _ => false,
        },
        _ => false,
    }
}

/// Key extraction for `RMCTRL_FLAGS_CACHEABLE_BY_INPUT` and fixed-topology input-keyed queries.
fn keyed_cache_key(class: u32, cmd: u32, params: &[u8]) -> Option<u64> {
    match (class, cmd) {
        (0x0080, 0x0080_1707) if params.len() >= 12 => Some(u64::from(rd32(params, 0))),
        (0x0080, 0x0080_1c02) if params.len() == 12 => Some(u64::from(rd32(params, 8))),
        (0x2080, 0x2080_0110) if params.len() >= 4 => Some(u64::from(rd32(params, 0))),
        (0x2080, 0x2080_0147) if params.len() >= 144 => {
            Some((u64::from(rd32(params, 0)) << 32) | u64::from(rd32(params, 4)))
        }
        (0x2080, 0x2080_2a02) if params.len() >= 4 => Some(u64::from(rd32(params, 0))),
        (0x2080, 0x2080_2a0c) if params.len() >= 4 => Some(u64::from(rd32(params, 0))),
        (0x2080, 0x2080_9001) if params.len() >= 8 => Some(u64::from(rd32(params, 4))),
        (0x2080, 0x2080_9009) if params.len() >= 8 => Some(u64::from(rd32(params, 0))),
        (0x2080, 0x2080_014a) if params.len() >= 8 => {
            Some((u64::from(rd32(params, 0)) << 32) | u64::from(rd32(params, 4)))
        }
        (0x2080, 0x2080_014b) if params.len() >= 5 => {
            Some(u64::from(params[0]) | (u64::from(params[1]) << 8) | (u64::from(params[2]) << 16))
        }
        (0x2080, 0x2080_122b) if params.len() == 24 && params[0..16].iter().all(|&b| b == 0) => {
            Some(u64::from(rd32(params, 16)))
        }
        (0x0073, 0x0073_0107 | 0x0073_0116) if params.len() >= 4 => {
            Some(u64::from(rd32(params, 0)))
        }
        (0x0073, 0x0073_0240) if params.len() >= 8 => {
            Some((u64::from(rd32(params, 0)) << 32) | u64::from(rd32(params, 4)))
        }
        (0x9096, 0x9096_0106) if params.len() >= 12 => Some(u64::from(rd32(params, 8))),
        (0x9096, 0x9096_0107) if params.len() == 56 => {
            Some((u64::from(rd32(params, 52)) << 32) | u64::from(rd32(params, 44)))
        }
        _ => None,
    }
}

const fn is_large_cacheable(class: u32, cmd: u32) -> bool {
    matches!((class, cmd), (0x2080, 0x2080_9064) | (0x2081, 0x2081_0108))
}

fn large_cache_key(class: u32, cmd: u32, params: &[u8]) -> Option<u64> {
    if params.len() > LARGE_MAX_BYTES {
        return None;
    }
    match (class, cmd) {
        // NV2080_CTRL_CMD_CLK_GET_PUBLIC_DOMAIN_INFO: flags (+0, 0 in), numEntries (+4, 1..=32),
        // entries[i].publicDomain (+8 + i*16). Immutable public -> internal clock domain map.
        (0x2080, 0x2080_9064) if params.len() >= 8 && rd32(params, 0) == 0 => {
            let count = rd32(params, 4) as usize;
            if count == 0 || count > 32 || 8 + count * 16 > params.len() {
                return None;
            }
            let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (count as u64);
            h = h.wrapping_mul(0x1000_0000_01b3);
            for i in 0..count {
                h ^= u64::from(rd32(params, 8 + i * 16));
                h = h.wrapping_mul(0x1000_0000_01b3);
            }
            Some(h)
        }
        // NV2081_BINAPI 0x2081_0108: cache only all-zero request payloads (`pre_key` == Some(0));
        // non-zero vGPU/GRID requests are never cached.
        (0x2081, 0x2081_0108) if params.iter().all(|&b| b == 0) => Some(0),
        _ => None,
    }
}

fn large_slot_matches(cmd: u32, key: u64, want_len: u16, params: &[u8], slot: &LargeSlot) -> bool {
    if !slot.valid || slot.cmd != cmd || slot.len != want_len || slot.key != key {
        return false;
    }
    if cmd == 0x2080_9064 {
        let count = rd32(params, 4) as usize;
        if rd32(&slot.data, 4) != count as u32 || 8 + count * 16 > params.len() {
            return false;
        }
        for i in 0..count {
            if rd32(params, 8 + i * 16) != rd32(&slot.data, 8 + i * 16) {
                return false;
            }
        }
    }
    true
}

/// Available payload bytes for `{ index, data }` entries. For `0x2080_1228`
/// (`NV2080_CTRL_GR_GET_INFO_V2_PARAMS`), reserves the trailing 16-byte `grRouteInfo`.
const fn info_list_bytes(cmd: u32, params_len: usize) -> usize {
    if cmd == 0x2080_1228 {
        params_len.saturating_sub(20)
    } else {
        params_len.saturating_sub(4)
    }
}

const fn info_list_max(class: u32, cmd: u32) -> Option<usize> {
    if class != 0x2080 {
        return None;
    }
    match cmd {
        0x2080_0102 => Some(73),
        0x2080_0810 => Some(15),
        0x2080_1109 => Some(60),
        0x2080_1228 => Some(63),
        0x2080_1303 => Some(128),
        0x2080_1823 => Some(52),
        0x2080_8159 => Some(41),
        _ => None,
    }
}

/// Exact set of cacheable `{ index }` values from stock 620.73.04 `rmapi_cache.c:645-750`
/// plus strictly static topology/capability fields verified against `ogkm-620.73.04`.
pub const fn is_cacheable_info_index(cmd: u32, index: u32) -> bool {
    match cmd {
        // _isGpuGetInfoIndexCacheable + static R620 GPU capability indices
        0x2080_0102 => matches!(
            index,
            0x01 | 0x02
                | 0x04
                | 0x12
                | 0x13
                | 0x1b
                | 0x1f
                | 0x22
                | 0x25
                | 0x27
                | 0x28
                | 0x29
                | 0x2b
                | 0x2c
                | 0x2d
                | 0x2f
                | 0x30
                | 0x34
                | 0x35
                | 0x36
                | 0x37
                | 0x3a
                | 0x3b
                | 0x3c
                | 0x3d
                | 0x3f
                | 0x41
                | 0x42
                | 0x43
                | 0x44
                | 0x45
                | 0x46
                | 0x47
                | 0x48
        ),
        // _isFifoGetInfoIndexCacheable
        0x2080_1109 => matches!(index, 0x00..=0x05),
        // _kgraphicsCtrlCmdGrGetInfoV2 reads KGRAPHICS_STATIC_INFO (immutable per GPU/GR0)
        0x2080_1228 => true,
        // _isBusGetInfoIndexCacheable + static GPU GART size (never dynamic link status)
        0x2080_1823 => matches!(
            index,
            0x00 | 0x01
                | 0x02
                | 0x06
                | 0x0b
                | 0x0c
                | 0x0d
                | 0x0f
                | 0x10
                | 0x13
                | 0x2c
                | 0x2e
                | 0x32
        ),
        // _isVbiosGetInfoIndexCacheable
        0x2080_0810 => matches!(index, 0x00 | 0x01),
        // _isFBGetInfoIndexCacheable + static FB topology/carveout indices (excludes dynamic heap/BAR1 free)
        0x2080_1303 => matches!(
            index,
            0x04 | 0x05
                | 0x07
                | 0x08
                | 0x0b
                | 0x0c
                | 0x0d
                | 0x0e
                | 0x10
                | 0x14
                | 0x17
                | 0x18
                | 0x19
                | 0x1a
                | 0x1b
                | 0x1c
                | 0x20
                | 0x22
                | 0x23
                | 0x28
                | 0x2a
                | 0x2b
                | 0x36
                | 0x3a
                | 0x3b
        ),
        // RMCTRL_FLAGS_PERSISTENT_CACHEABLE | RMCTRL_FLAGS_CACHEABLE_BY_INPUT (BYTE_TABLE, 41 entries)
        0x2080_8159 => index < 41,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_and_keyed_cache_roundtrip_and_class_isolation() {
        let mut cache = RmCtrlCache::new();
        let mut out = [0u8; 16];
        assert!(!cache.try_get(0x2080, 0x2080_1701, &mut out));

        let reply = [0x11u8; 16];
        cache.store(0x2080, 0x2080_1701, None, &reply);
        assert!(cache.try_get(0x2080, 0x2080_1701, &mut out));
        assert_eq!(out, reply);

        // Wrong class must not hit the cache.
        let mut wrong = [0u8; 16];
        assert!(!cache.try_get(0x0080, 0x2080_1701, &mut wrong));

        // Keyed control: separate entries per key.
        let mut gid0 = [0u8; 268];
        wr32(&mut gid0, 0, 0);
        wr32(&mut gid0, 4, 2);
        let k0 = cache.pre_key(0x2080, 0x2080_014a, &gid0);
        wr32(&mut gid0, 8, 16);
        gid0[12] = 0xaa;
        cache.store(0x2080, 0x2080_014a, k0, &gid0);

        let mut gid1 = [0u8; 268];
        wr32(&mut gid1, 0, 0);
        wr32(&mut gid1, 4, 0);
        assert!(!cache.try_get(0x2080, 0x2080_014a, &mut gid1));

        wr32(&mut gid1, 4, 2);
        assert!(cache.try_get(0x2080, 0x2080_014a, &mut gid1));
        assert_eq!(rd32(&gid1, 8), 16);
        assert_eq!(gid1[12], 0xaa);
    }

    #[test]
    fn get_info_cache_respects_dynamic_and_partial_misses() {
        let mut cache = RmCtrlCache::new();
        let mut reply = [0u8; 420];
        wr32(&mut reply, 0, 3);
        wr32(&mut reply, 4, 0x0f); // BUS_NUMBER (cacheable)
        wr32(&mut reply, 8, 0xb3);
        wr32(&mut reply, 12, 0x07); // PCIE_GPU_LINK_CTRL_STATUS (NOT cacheable)
        wr32(&mut reply, 16, 0x1234);
        wr32(&mut reply, 20, 0x2c); // DOMAIN_NUMBER (cacheable)
        wr32(&mut reply, 24, 0x0);
        cache.store_info(0x2080, 0x2080_1823, &reply);

        // Requesting cached + host-resolved succeeds without mutating on miss.
        let mut req_ok = [0u8; 420];
        wr32(&mut req_ok, 0, 2);
        wr32(&mut req_ok, 4, 0x0f);
        wr32(&mut req_ok, 12, 0x03); // host link cap
        assert!(cache.try_get_info(0x2080, 0x2080_1823, &mut req_ok, |idx| {
            (idx == 0x03).then_some(0xdead_beef)
        }));
        assert_eq!(rd32(&req_ok, 8), 0xb3);
        assert_eq!(rd32(&req_ok, 16), 0xdead_beef);

        // Requesting uncached dynamic index 0x07 misses without partial overwrite.
        let mut req_miss = [0u8; 420];
        wr32(&mut req_miss, 0, 2);
        wr32(&mut req_miss, 4, 0x0f);
        wr32(&mut req_miss, 12, 0x07);
        assert!(!cache.try_get_info(0x2080, 0x2080_1823, &mut req_miss, |_| None));
        assert_eq!(rd32(&req_miss, 8), 0);
    }

    #[test]
    fn extended_cache_controls_and_ring_eviction() {
        let mut cache = RmCtrlCache::new();

        // 0x0080_180d: whole-cached only for host-visible params (size=12, word0=8).
        let mut p180d = [0u8; 12];
        wr32(&mut p180d, 0, 8);
        let k_whole = cache.pre_key(0x0080, 0x0080_180d, &p180d);
        wr32(&mut p180d, 4, 0x55aa);
        cache.store(0x0080, 0x0080_180d, k_whole, &p180d);
        let mut p180d_req = [0u8; 12];
        wr32(&mut p180d_req, 0, 8);
        assert!(cache.try_get(0x0080, 0x0080_180d, &mut p180d_req));
        assert_eq!(rd32(&p180d_req, 4), 0x55aa);

        // 0x2080_1228 (GR_GET_INFO_V2, max 63 entries in 524-byte struct).
        let mut gr_reply = [0u8; 524];
        wr32(&mut gr_reply, 0, 2);
        wr32(&mut gr_reply, 4, 0x01);
        wr32(&mut gr_reply, 8, 0x1234);
        wr32(&mut gr_reply, 12, 0x3e);
        wr32(&mut gr_reply, 16, 0xabcd);
        cache.store_info(0x2080, 0x2080_1228, &gr_reply);

        let mut gr_req = [0u8; 524];
        wr32(&mut gr_req, 0, 2);
        wr32(&mut gr_req, 4, 0x01);
        wr32(&mut gr_req, 12, 0x3e);
        assert!(cache.try_get_info(0x2080, 0x2080_1228, &mut gr_req, |_| None));
        assert_eq!(rd32(&gr_req, 8), 0x1234);
        assert_eq!(rd32(&gr_req, 16), 0xabcd);

        // Ring eviction for KEYED_SLOTS (> 64 distinct keys): newest replaces oldest and hits.
        for i in 0..(KEYED_SLOTS + 4) {
            let mut zbc = [0u8; 20];
            wr32(&mut zbc, 8, i as u32); // tableType (IN)
            let k = cache.pre_key(0x9096, 0x9096_0106, &zbc);
            wr32(&mut zbc, 0, (i as u32) + 100); // indexStart (OUT)
            cache.store(0x9096, 0x9096_0106, k, &zbc);
        }
        let mut zbc_old = [0u8; 20];
        wr32(&mut zbc_old, 8, 0);
        assert!(!cache.try_get(0x9096, 0x9096_0106, &mut zbc_old));
        let mut zbc_new = [0u8; 20];
        wr32(&mut zbc_new, 8, (KEYED_SLOTS + 3) as u32);
        assert!(cache.try_get(0x9096, 0x9096_0106, &mut zbc_new));
        assert_eq!(rd32(&zbc_new, 0), (KEYED_SLOTS + 3 + 100) as u32);

        // 0x9096_0107 (ZBC entry): keyed by (tableType, index) and invalidated by write.
        let mut zbc_e = [0u8; 56];
        wr32(&mut zbc_e, 44, 5); // index
        wr32(&mut zbc_e, 52, 1); // tableType
        let k_e = cache.pre_key(0x9096, 0x9096_0107, &zbc_e);
        wr32(&mut zbc_e, 0, 0xdead_beef);
        wr32(&mut zbc_e, 48, 1);
        cache.store(0x9096, 0x9096_0107, k_e, &zbc_e);

        let mut zbc_req = [0u8; 56];
        wr32(&mut zbc_req, 44, 5);
        wr32(&mut zbc_req, 52, 1);
        assert!(cache.try_get(0x9096, 0x9096_0107, &mut zbc_req));
        assert_eq!(rd32(&zbc_req, 0), 0xdead_beef);

        cache.invalidate_keyed(0x9096_0107);
        let mut zbc_miss = [0u8; 56];
        wr32(&mut zbc_miss, 44, 5);
        wr32(&mut zbc_miss, 52, 1);
        assert!(!cache.try_get(0x9096, 0x9096_0107, &mut zbc_miss));

        // 0x2080_1206 (GR_GET_ZCULL_INFO, 40 B) and 0x2080_1315 (FB_GET_GPU_CACHE_INFO, 16 B).
        let mut zcull = [0u8; 40];
        wr32(&mut zcull, 0, 128);
        wr32(&mut zcull, 36, 64);
        cache.store(0x2080, 0x2080_1206, None, &zcull);
        let mut zcull_out = [0u8; 40];
        assert!(cache.try_get(0x2080, 0x2080_1206, &mut zcull_out));
        assert_eq!(rd32(&zcull_out, 0), 128);
        assert_eq!(rd32(&zcull_out, 36), 64);

        let mut fb_cache = [0u8; 16];
        wr32(&mut fb_cache, 4, 1);
        cache.store(0x2080, 0x2080_1315, None, &fb_cache);
        let mut fb_cache_out = [0u8; 16];
        assert!(cache.try_get(0x2080, 0x2080_1315, &mut fb_cache_out));
        assert_eq!(rd32(&fb_cache_out, 4), 1);

        // 0x0080_1c02 (NVDEC_GET_CAPS_V2, 12 B): keyed by instanceId (+8).
        let mut nvdec0 = [0u8; 12];
        wr32(&mut nvdec0, 8, 0);
        let k_nv0 = cache.pre_key(0x0080, 0x0080_1c02, &nvdec0);
        nvdec0[0] = 0x5a;
        cache.store(0x0080, 0x0080_1c02, k_nv0, &nvdec0);
        let mut nvdec_req0 = [0u8; 12];
        wr32(&mut nvdec_req0, 8, 0);
        assert!(cache.try_get(0x0080, 0x0080_1c02, &mut nvdec_req0));
        assert_eq!(nvdec_req0[0], 0x5a);
        let mut nvdec_req1 = [0u8; 12];
        wr32(&mut nvdec_req1, 8, 1);
        assert!(!cache.try_get(0x0080, 0x0080_1c02, &mut nvdec_req1));

        // 0x2080_0131 compute mode rules cache + invalidation by 0x2080_0130.
        let mut cm = [0u8; 4];
        wr32(&mut cm, 0, 1);
        cache.store(0x2080, 0x2080_0131, None, &cm);
        let mut cm_out = [0u8; 4];
        assert!(cache.try_get(0x2080, 0x2080_0131, &mut cm_out));
        assert_eq!(rd32(&cm_out, 0), 1);
        cache.invalidate_whole(0x2080_0131);
        assert!(!cache.try_get(0x2080, 0x2080_0131, &mut cm_out));

        // Read-only static controls: 0x2080_9001 (keyed by dom_type @ +4),
        // 0x2080_9009 (keyed by flags @ +0), 0x2080_a084 (whole 4 B).
        let mut clk0 = [0u8; 8];
        wr32(&mut clk0, 4, 0);
        let k_clk0 = cache.pre_key(0x2080, 0x2080_9001, &clk0);
        wr32(&mut clk0, 0, 0x003c_0037);
        cache.store(0x2080, 0x2080_9001, k_clk0, &clk0);
        let mut clk0_out = [0u8; 8];
        wr32(&mut clk0_out, 4, 0);
        assert!(cache.try_get(0x2080, 0x2080_9001, &mut clk0_out));
        assert_eq!(rd32(&clk0_out, 0), 0x003c_0037);
        let mut clk1_out = [0u8; 8];
        wr32(&mut clk1_out, 4, 1);
        assert!(!cache.try_get(0x2080, 0x2080_9001, &mut clk1_out));

        let mut perf_caps = [0u8; 4];
        wr32(&mut perf_caps, 0, 0x0100_0001);
        cache.store(0x2080, 0x2080_a084, None, &perf_caps);
        let mut perf_caps_out = [0u8; 4];
        assert!(cache.try_get(0x2080, 0x2080_a084, &mut perf_caps_out));
        assert_eq!(rd32(&perf_caps_out, 0), 0x0100_0001);

        // Static FB_GET_INFO_V2 indices (e.g. 0x0b BUS_WIDTH, 0x1b L2CACHE_SIZE) cache while
        // dynamic heap/BAR1 indices (0x09, 0x12, 0x16, 0x1d) never cache.
        let mut fb_info = [0u8; 4 + 2 * 8];
        wr32(&mut fb_info, 0, 2);
        wr32(&mut fb_info, 4, 0x0b);
        wr32(&mut fb_info, 8, 384);
        wr32(&mut fb_info, 12, 0x1b);
        wr32(&mut fb_info, 16, 73728);
        cache.store_info(0x2080, 0x2080_1303, &fb_info);
        let mut fb_req = [0u8; 4 + 2 * 8];
        wr32(&mut fb_req, 0, 2);
        wr32(&mut fb_req, 4, 0x0b);
        wr32(&mut fb_req, 12, 0x1b);
        assert!(cache.try_get_info(0x2080, 0x2080_1303, &mut fb_req, |_| None));
        assert_eq!(rd32(&fb_req, 8), 384);
        assert_eq!(rd32(&fb_req, 16), 73728);
        assert!(!is_cacheable_info_index(0x2080_1303, 0x09));
        assert!(!is_cacheable_info_index(0x2080_1303, 0x16));
        assert!(!is_cacheable_info_index(0x2080_1303, 0x1d));

        // 320 INFO_SLOTS holds >256 unique GET_INFO indices without eviction thrashing.
        // 0x2080_1228 carries a trailing 16-byte `grRouteInfo`, so a 1-entry buffer is >= 28 B.
        for idx in 0..300u32 {
            let mut g_in = [0u8; 4 + 8 + 16];
            wr32(&mut g_in, 0, 1);
            wr32(&mut g_in, 4, idx);
            wr32(&mut g_in, 8, 0x7000 + idx);
            cache.store_info(0x2080, 0x2080_1228, &g_in);
        }
        let mut g_first = [0u8; 4 + 8 + 16];
        wr32(&mut g_first, 0, 1);
        wr32(&mut g_first, 4, 0);
        assert!(cache.try_get_info(0x2080, 0x2080_1228, &mut g_first, |_| None));
        assert_eq!(rd32(&g_first, 8), 0x7000);

        // Large-control caches: 0x2080_9064 (520 B) and all-zero 0x2081_0108 (1376 B).
        let mut clk_pub = [0u8; 520];
        wr32(&mut clk_pub, 4, 2);
        wr32(&mut clk_pub, 8, 1);
        wr32(&mut clk_pub, 24, 4);
        let k_pub = cache.pre_key(0x2080, 0x2080_9064, &clk_pub);
        assert!(k_pub.is_some());
        wr32(&mut clk_pub, 12, 0x0000_0001);
        wr32(&mut clk_pub, 28, 0x0000_0010);
        cache.store(0x2080, 0x2080_9064, k_pub, &clk_pub);

        let mut clk_pub_req = [0u8; 520];
        wr32(&mut clk_pub_req, 4, 2);
        wr32(&mut clk_pub_req, 8, 1);
        wr32(&mut clk_pub_req, 24, 4);
        assert!(cache.try_get(0x2080, 0x2080_9064, &mut clk_pub_req));
        assert_eq!(rd32(&clk_pub_req, 28), 0x0000_0010);

        let mut clk_pub_diff = [0u8; 520];
        wr32(&mut clk_pub_diff, 4, 1);
        wr32(&mut clk_pub_diff, 8, 8);
        assert!(!cache.try_get(0x2080, 0x2080_9064, &mut clk_pub_diff));

        let mut binapi = [0u8; 1376];
        let k_bin = cache.pre_key(0x2081, 0x2081_0108, &binapi);
        assert_eq!(k_bin, Some(0));
        binapi[0] = 1;
        wr32(&mut binapi, 0x84, 3);
        cache.store(0x2081, 0x2081_0108, k_bin, &binapi);

        let mut binapi_zero_req = [0u8; 1376];
        assert!(cache.try_get(0x2081, 0x2081_0108, &mut binapi_zero_req));
        assert_eq!(binapi_zero_req[0], 1);
        assert_eq!(rd32(&binapi_zero_req, 0x84), 3);

        let mut binapi_nz_req = [0u8; 1376];
        binapi_nz_req[10] = 0x55;
        assert!(cache.pre_key(0x2081, 0x2081_0108, &binapi_nz_req).is_none());
        assert!(!cache.try_get(0x2081, 0x2081_0108, &mut binapi_nz_req));

        // 0x2080_014b keyed InfoROM object version + 0x0080_028e/0294 whole device caps.
        let mut irom = [b'O', b'E', b'M', 0, 0];
        let k_irom = cache.pre_key(0x2080, 0x2080_014b, &irom);
        irom[3] = 2;
        irom[4] = 1;
        cache.store(0x2080, 0x2080_014b, k_irom, &irom);
        let mut irom_req = [b'O', b'E', b'M', 0, 0];
        assert!(cache.try_get(0x2080, 0x2080_014b, &mut irom_req));
        assert_eq!((irom_req[3], irom_req[4]), (2, 1));
        let mut irom_miss = [b'E', b'C', b'C', 0, 0];
        assert!(!cache.try_get(0x2080, 0x2080_014b, &mut irom_miss));

        let vgx = [1u8; 1];
        cache.store(0x0080, 0x0080_028e, None, &vgx);
        let mut vgx_out = [0u8; 1];
        assert!(cache.try_get(0x0080, 0x0080_028e, &mut vgx_out));
        assert_eq!(vgx_out[0], 1);

        let mut brand = [0u8; 4];
        wr32(&mut brand, 0, 0x42);
        cache.store(0x0080, 0x0080_0294, None, &brand);
        let mut brand_out = [0u8; 4];
        assert!(cache.try_get(0x0080, 0x0080_0294, &mut brand_out));
        assert_eq!(rd32(&brand_out, 0), 0x42);

        // 0x2080_8159 (BYTE_TABLE, 332 B) info cache + 0x2080_8162 (PREDICATE, 1 B) whole cache.
        let mut bt = [0u8; 332];
        wr32(&mut bt, 0, 2);
        wr32(&mut bt, 4, 0x03);
        wr32(&mut bt, 8, 0x1111_2222);
        wr32(&mut bt, 12, 0x28);
        wr32(&mut bt, 16, 0x3333_4444);
        cache.store_info(0x2080, 0x2080_8159, &bt);

        let mut bt_req = [0u8; 332];
        wr32(&mut bt_req, 0, 1);
        wr32(&mut bt_req, 4, 0x28);
        assert!(cache.try_get_info(0x2080, 0x2080_8159, &mut bt_req, |_| None));
        assert_eq!(rd32(&bt_req, 8), 0x3333_4444);

        let mut bt_miss = [0u8; 332];
        wr32(&mut bt_miss, 0, 1);
        wr32(&mut bt_miss, 4, 0x29);
        assert!(!cache.try_get_info(0x2080, 0x2080_8159, &mut bt_miss, |_| None));

        cache.store(0x2080, 0x2080_8162, None, &[1]);
        let mut pred_out = [0u8; 1];
        assert!(cache.try_get(0x2080, 0x2080_8162, &mut pred_out));
        assert_eq!(pred_out[0], 1);

        // GR_GET_INFO_V2 (0x2080_1228) on 488-byte R580 layout: 58 entries hit, 59 entries must
        // not overwrite trailing 16-byte grRouteInfo (+472..+488) on lookup or insertion.
        let mut gr_580 = [0u8; 488];
        wr32(&mut gr_580, 0, 58);
        for i in 0..58u32 {
            wr32(&mut gr_580, 4 + (i as usize) * 8, i);
            wr32(&mut gr_580, 8 + (i as usize) * 8, 0x5000 + i);
        }
        cache.store_info(0x2080, 0x2080_1228, &gr_580);
        let mut gr_580_hit = [0u8; 488];
        wr32(&mut gr_580_hit, 0, 58);
        for i in 0..58u32 {
            wr32(&mut gr_580_hit, 4 + (i as usize) * 8, i);
        }
        assert!(cache.try_get_info(0x2080, 0x2080_1228, &mut gr_580_hit, |_| None));
        assert_eq!(rd32(&gr_580_hit, 8 + 57 * 8), 0x5039);

        let mut gr_580_overflow = [0u8; 488];
        wr32(&mut gr_580_overflow, 0, 59);
        for i in 0..59u32 {
            wr32(&mut gr_580_overflow, 4 + (i as usize) * 8, i % 58);
        }
        wr32(&mut gr_580_overflow, 472, 0x1234_5678);
        assert!(!cache.try_get_info(0x2080, 0x2080_1228, &mut gr_580_overflow, |_| None));
        assert_eq!(rd32(&gr_580_overflow, 472), 0x1234_5678);

        // try_get_info calls host_value once per entry and preserves valid 0 results.
        let mut calls = 0u32;
        let mut single = [0u8; 20];
        wr32(&mut single, 0, 2);
        wr32(&mut single, 4, 0x09);
        wr32(&mut single, 12, 0x12);
        assert!(cache.try_get_info(0x2080, 0x2080_1303, &mut single, |idx| {
            calls += 1;
            if calls <= 2 {
                Some(if idx == 0x09 { 0 } else { 7 })
            } else {
                None
            }
        }));
        assert_eq!(calls, 2);
        assert_eq!(rd32(&single, 8), 0);
        assert_eq!(rd32(&single, 16), 7);

        // Device class (0x0080) must never hit or populate 0x2080_0102 info cache/host fast-path.
        let mut dev_info = [0u8; 12];
        wr32(&mut dev_info, 0, 1);
        wr32(&mut dev_info, 4, 0x3d);
        wr32(&mut dev_info, 8, 99);
        cache.store_info(0x0080, 0x2080_0102, &dev_info);
        wr32(&mut dev_info, 8, 0);
        assert!(!cache.try_get_info(0x0080, 0x2080_0102, &mut dev_info, |_| Some(1)));
        assert_eq!(rd32(&dev_info, 8), 0);
        assert!(cache.try_get_info(0x2080, 0x2080_0102, &mut dev_info, |_| Some(1)));
        assert_eq!(rd32(&dev_info, 8), 1);
    }
}
