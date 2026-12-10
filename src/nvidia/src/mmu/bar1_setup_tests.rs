extern crate std;
use super::*;
use crate::mmu::bar2_setup::{Inputs as Bar2Inputs, Wait};
use crate::mmu::placement;
use std::{collections::BTreeMap, format, string::String, vec::Vec};

/// The BAR2 layout of the physical V100 (`mmu::placement` on its registers).
fn v100_plan() -> Plan {
    Plan::new(Bar2Inputs {
        visible_limit: 0x1ff_ffff,
        hidden_base: 0x200_0000,
        hidden_limit: 0xa09_0fff,
        rm_aperture_limit: 0xff_ffff,
        reserved_base: 0x7_fffa_0000,
        default_window: 0x7_fff0_0000,
        flush_page: 0x7_fdf7_f000,
        verify_page: 0x7_fdf7_e000,
    })
    .unwrap()
}

/// Replays one oracle row: every device access and service call must be the
/// next recorded event. Phase markers (P), result addresses (V), diagnostics
/// (e) and the GPU callback marker (g) are fixture events.
struct Replay<'a> {
    tokens: Vec<&'a str>,
    position: usize,
    name: &'a str,
    plan: &'a Plan,
    /// BAR2 page number to framebuffer page, from the entries written into
    /// the BAR2 page table.
    pages: BTreeMap<u64, u64>,
}
impl<'a> Replay<'a> {
    fn new(name: &'a str, events: &'a str, plan: &'a Plan) -> Self {
        Self {
            tokens: events
                .split_whitespace()
                .filter(|token| !matches!(token.as_bytes()[0], b'P' | b'V' | b'e' | b'g'))
                .collect(),
            position: 0,
            name,
            plan,
            pages: BTreeMap::new(),
        }
    }
    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.position).copied()
    }
    fn expect(&mut self, token: &str) {
        let recorded = self
            .peek()
            .unwrap_or_else(|| panic!("{}: {token} after the recorded end", self.name));
        assert_eq!(recorded, token, "{} event {}", self.name, self.position);
        self.position += 1;
    }
    fn read(&mut self, prefix: &str) -> u64 {
        let recorded = self
            .peek()
            .unwrap_or_else(|| panic!("{}: {prefix} after the recorded end", self.name));
        let value = recorded.strip_prefix(prefix).unwrap_or_else(|| {
            panic!(
                "{} event {}: {recorded} is not {prefix}",
                self.name, self.position
            )
        });
        self.position += 1;
        u64::from_str_radix(value, 16).unwrap()
    }
    fn physical(&self, offset: u32) -> u64 {
        let offset = u64::from(offset);
        if offset >= self.plan.page_levels_va() {
            self.plan.page_directory() + (offset - self.plan.page_levels_va())
        } else if offset & !0xfff == self.plan.flush_va() {
            self.plan.inputs().flush_page + (offset & 0xfff)
        } else {
            let page = self
                .pages
                .get(&(offset >> 12))
                .unwrap_or_else(|| panic!("{}: BAR2 offset {offset:x} is not mapped", self.name));
            page + (offset & 0xfff)
        }
    }
}
impl bar2_setup::Io for Replay<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        Ok(self.read(&format!("r:{offset:x}:")) as u32)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.expect(&format!("w:{offset:x}:{value:x}"));
        Ok(())
    }
    fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let physical = self.physical(offset);
        Ok(self.read(&format!("L4:{offset:x}:{physical:x}:")) as u32)
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        let physical = self.physical(offset);
        self.expect(&format!("S4:{offset:x}:{physical:x}:{value:x}"));
        Ok(())
    }
    fn write_combine_flush(&mut self) {
        self.expect("f");
    }
    fn timeout_start(&mut self, wait: Wait) {
        match wait {
            Wait::Flush => {
                self.expect("tr");
                self.expect("ts:0");
            }
            Wait::InvalidateQueue => self.expect("ts:105"),
            Wait::Bind | Wait::InvalidateAck => unreachable!(),
        }
    }
    fn timeout_check(&mut self, wait: Wait) -> NvStatus {
        NvStatus(self.read(&format!("tc:{:x}:", wait.line())) as u32)
    }
    fn l2_invalidate_evict(&mut self, _: u32) -> Result<(), NvStatus> {
        panic!()
    }
}
impl Io for Replay<'_> {
    fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus> {
        let physical = self.physical(offset);
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        self.expect(&format!("C:{offset:x}:{physical:x}:{hex}"));
        // Entries of the BAR2 page table decide what later offsets reach.
        let tables = self.plan.page_tables();
        if physical >= tables {
            for (index, entry) in bytes.as_chunks::<8>().0.iter().enumerate() {
                let entry = u64::from_le_bytes(*entry);
                let page = (physical - tables) / 8 + index as u64;
                if entry & 1 != 0 {
                    self.pages.insert(page, (entry >> 8) << 12);
                } else {
                    self.pages.remove(&page);
                }
            }
        }
        Ok(())
    }
    fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus> {
        let physical = self.physical(offset);
        self.expect(&format!("Z:{offset:x}:{physical:x}:{bytes:x}:{value:x}"));
        Ok(())
    }
    fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus> {
        let physical = self.physical(offset);
        self.expect(&format!("S8:{offset:x}:{physical:x}:{value:x}"));
        Ok(())
    }
    fn allocate_level(&mut self, request: LevelRequest) -> Result<Result<u64, NvStatus>, NvStatus> {
        if matches!(self.peek(), Some("a:fail" | "a:none")) {
            self.position += 1;
            return Ok(Err(NvStatus(0x51)));
        }
        let alignment = match request {
            LevelRequest::Page => 0x1000,
            LevelRequest::Pieces => 0x100,
        };
        Ok(Ok(self.read(&format!("a:b0:1000:{alignment:x}:1000:"))))
    }
    fn release_level(&mut self, address: u64) -> Result<(), NvStatus> {
        self.expect(&format!("x:{address:x}"));
        Ok(())
    }
    fn bar2_place(&mut self, _address: u64, bytes: u32) -> Result<u32, NvStatus> {
        let token = self.peek().expect("a placement");
        let fields: Vec<&str> = token.split(':').collect();
        assert_eq!(
            (fields[0], fields[2]),
            ("v", format!("{bytes:x}").as_str()),
            "{}",
            self.name
        );
        self.position += 1;
        Ok(u32::from_str_radix(fields[1], 16).unwrap())
    }
    fn bar2_drop(&mut self, offset: u32, bytes: u32) -> Result<(), NvStatus> {
        self.expect(&format!("d:{offset:x}:{bytes:x}"));
        Ok(())
    }
    fn bind_timeout_start(&mut self) {
        self.expect("ts:0");
    }
    fn bind_timeout_check(&mut self) -> NvStatus {
        NvStatus(self.read(&format!("tc:{BIND_LINE:x}:")) as u32)
    }
}
impl crate::gpu::registers::RegisterIo for Replay<'_> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        bar2_setup::Io::read32(self, offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        bar2_setup::Io::write32(self, offset, value)
    }
}

fn hex(text: &str) -> u64 {
    u64::from_str_radix(text, 16).unwrap()
}

/// The page size the original takes: the call's flag (0x400, 0x800, 0x1000),
/// else the descriptor's, whose default (attribute 0, MemoryManager+358) is
/// the largest size address and size are multiples of.
fn page_size(attribute: u64, flags: u64, address: u64, size: u64) -> PageSize {
    if flags & 0x400 != 0 {
        return PageSize::Small;
    }
    if flags & 0x800 != 0 {
        return PageSize::Big;
    }
    if flags & 0x1000 != 0 {
        return PageSize::Huge;
    }
    match attribute {
        1 => PageSize::Small,
        2 => PageSize::Big,
        3 => PageSize::Huge,
        _ if (address | size) & 0x1f_ffff == 0 => PageSize::Huge,
        _ if (address | size) & 0xffff == 0 => PageSize::Big,
        _ => PageSize::Small,
    }
}

struct Outcome {
    /// Events compared.
    events: usize,
    /// The row was followed to its end.
    complete: bool,
    /// The inputs are refused by this module.
    refused: bool,
}

/// Runs the steps of one row (the script language of the harness).
fn replay_row(name: &str, script: &str, statuses: &str, events: &str, plan: &Plan) -> Outcome {
    let mut replay = Replay::new(name, events, plan);
    let mut statuses = statuses.split_whitespace().map(hex);
    let mut status = |got: NvStatus, what: &str| {
        assert_eq!(
            Some(u64::from(got.0)),
            statuses.next(),
            "{name}: status of {what} in {script}"
        );
    };
    let (mut pci, mut registry, mut bif) = (32u64 << 30, None, (false, false, 0u32));
    let mut no_unload = false;
    let steps: Vec<&str> = script.split_whitespace().collect();
    for step in &steps {
        let fields: Vec<&str> = step.split(':').collect();
        match fields[0] {
            "L" => pci = hex(fields[1]),
            "R" => registry = Some(hex(fields[1]) as u32),
            "F" => {
                bif = (
                    hex(fields[1]) != 0,
                    hex(fields[2]) != 0,
                    hex(fields[3]) as u32,
                )
            }
            _ => {}
        }
    }
    let inputs = |_: bool| Inputs {
        aperture: aperture_bytes(pci, registry),
        instance_block: plan.bar1_instance_block(),
        mailbox: mailbox_reserved(bif.0, bif.1, bif.2),
    };
    let mut space = Space::new(inputs(false));
    // Not implemented either: a GPU marked lost or in reset.
    let lost = steps.iter().any(|step| step.starts_with("E:9"));
    if lost || !inputs(false).aperture.is_multiple_of(1 << 21) {
        // Not implemented: an aperture that is not a multiple of 2 MiB (SLOT).
        // Refused before any access.
        if !lost {
            let mut none = Replay::new(name, "", plan);
            assert_eq!(space.init(&mut none, plan), Err(NvStatus::NOT_SUPPORTED));
        }
        return Outcome {
            events: 0,
            complete: false,
            refused: true,
        };
    }
    // Mappings in order of creation: address in the space and, for the
    // reuse database of _nv039502rm, which earlier mapping it repeats.
    let mut made: Vec<(u64, usize)> = Vec::new();
    let mut references: Vec<u32> = Vec::new();
    let mut complete = true;
    for step in &steps {
        let fields: Vec<&str> = step.split(':').collect();
        match fields[0] {
            "L" | "R" | "F" | "pb" | "pc" | "pf" | "pm" | "T" | "G" | "B" => {}
            "E" => match hex(fields[1]) {
                0x917 | 0x918 | 0x919 | 0x926 => unreachable!(),
                0x69e4 => no_unload = hex(fields[2]) == 1,
                other => panic!("{name}: GPU byte {other:x}"),
            },
            "z" => {
                space.instance_block_zero(&mut replay, plan).unwrap();
                status(NvStatus::OK, "zero");
            }
            "i" => {
                let got = space.init(&mut replay, plan).unwrap();
                status(got, "init");
            }
            "m" | "M" => {
                let numbers: Vec<u64> = fields[1..].iter().map(|field| hex(field)).collect();
                let [address, size, attribute, flags, offset, length] = numbers[..] else {
                    panic!("{name}: {step}");
                };
                let bytes = if length == 0 { size } else { length };
                let got = space
                    .map(
                        &mut replay,
                        plan,
                        Mapping {
                            address: address + offset,
                            bytes,
                            page: page_size(attribute, flags, address, size),
                            downward: flags & 4 != 0,
                            read_only: flags & 8 != 0,
                        },
                    )
                    .unwrap_or_else(|error| panic!("{name}: {step} refused: {error:?}"));
                match got {
                    Ok(va) => {
                        status(NvStatus::OK, step);
                        made.push((va, made.len()));
                        references.push(1);
                    }
                    Err(failure) => {
                        status(failure, step);
                        // The original's release of a half-made mapping is
                        // not reproduced; the row ends here.
                        complete = false;
                        break;
                    }
                }
            }
            "Q" => {
                // The same range of the same descriptor again: the reuse
                // database answers without a device access.
                let first = made[hex(fields[1]) as usize];
                references[first.1] += 1;
                made.push(first);
                references.push(0);
                status(NvStatus::OK, step);
            }
            "u" | "U" => {
                let (va, first) = made[hex(fields[1]) as usize];
                references[first] -= 1;
                if references[first] == 0 {
                    let got = space.unmap(&mut replay, plan, va).unwrap();
                    status(got, step);
                } else {
                    status(NvStatus::OK, step);
                }
            }
            "b" => crate::fifo::load::set_bar1_userd_base(
                &mut replay,
                hex(fields[1]) as u32,
                hex(fields[2]),
            )
            .unwrap(),
            "x" => {
                // KernelBus PreUnload _nv039601rm.
                if hex(fields[1]) & 1 == 0 && !no_unload {
                    if space.created {
                        space.destroy(&mut replay, plan).unwrap();
                    }
                    unbind(&mut replay).unwrap();
                    space.unbound();
                }
                status(NvStatus::OK, "unload");
            }
            other => panic!("{name}: step {other}"),
        }
    }
    if complete {
        assert_eq!(
            replay.position,
            replay.tokens.len(),
            "{name}: {script}: events left: {:?}",
            &replay.tokens[replay.position..replay.tokens.len().min(replay.position + 8)]
        );
    }
    Outcome {
        events: replay.position,
        complete,
        refused: false,
    }
}

/// Every store, fill, copy, flush, register access, level request and
/// release of the BAR1 bring-up, of mappings and removals and of the unload,
/// against the original functions executed by
/// tools/check_gpu_bar1_setup_binary.py.
#[test]
#[ignore = "requires the original BAR1 oracle"]
fn compare_original_bar1_setup() {
    let path = std::env::var_os("NV_RS_BAR1_SETUP_ORACLE").expect("generate the oracle first");
    let fixture = std::fs::read_to_string(path).unwrap();
    let plan = v100_plan();
    let (mut rows, mut events, mut partial, mut unbinds, mut refused) = (0, 0usize, 0, 0, 0);
    for line in fixture.lines() {
        let fields: Vec<&str> = line.split(';').collect();
        let [name, script, statuses, recorded] = fields.as_slice() else {
            panic!("malformed BAR1 oracle");
        };
        rows += 1;
        if *name == "unbind" {
            // The register tail alone on a given block value.
            let mut replay = Replay::new(name, recorded, &plan);
            unbind(&mut replay).unwrap();
            assert_eq!(replay.position, replay.tokens.len());
            assert_eq!(
                recorded.split_whitespace().last().unwrap(),
                format!("w:1704:{:x}", hex(script) & 0x4fff_ffff)
            );
            unbinds += 1;
            continue;
        }
        let outcome = replay_row(name, script, statuses, recorded, &plan);
        events += outcome.events;
        partial += usize::from(!outcome.complete && !outcome.refused);
        refused += usize::from(outcome.refused);
    }
    std::println!(
        "{rows} rows, {events} events equal, {partial} rows followed up to a failed mapping, \
         {refused} rows with refused inputs, {unbinds} unbind rows"
    );
    assert!(rows >= 220 && unbinds == 5);
    // Only the allocation failures inside a mapping end early.
    assert!(partial <= 5, "{partial}");
}

struct Registers(BTreeMap<u32, u32>);
impl crate::gpu::registers::RegisterIo for Registers {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        Ok(self.0[&offset])
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.0.insert(offset, value);
        Ok(())
    }
}
impl crate::gpu::gmmu_fault_buffer_size::Services for Registers {
    fn log(&mut self, _: u32, _: u32) -> Result<(), NvStatus> {
        Ok(())
    }
    fn nv046745(&mut self, _: u32) -> Result<(), NvStatus> {
        Ok(())
    }
}

/// Register values of the traced V100 (transcript lines 37530-37598).
const V100: [(u32, u32); 8] = [
    (placement::FRAMEBUFFER_RANGE, 0x20a),
    (placement::ACCESS_COUNTER_ENTRIES, 0x1000),
    (0x10_0e34, 0x6000_2061),
    (0x10_0e48, 0x4000_1800),
    (placement::FIFO_CHANNELS, 0x1000),
    (placement::COPY_ENGINE_0_CAPABILITIES, 0x1ff),
    (placement::LTC_GEOMETRY, 0x401c_0002),
    (placement::LTC_COUNT, 0x10),
];

/// The internal heap as the original has it when KernelBus PostLoad runs:
/// `placement::first_open`, the InitLocked requests, the runlist buffers,
/// the HS load on SEC2 made and released, then the PMU's six page levels.
fn heap_at_post_load() -> (Plan, placement::InternalHeap<4>) {
    let mut registers = Registers(V100.iter().copied().collect());
    let hidden_bytes =
        placement::hidden_aperture_bytes(&mut registers, placement::HiddenConfig::GV100_FIRST_OPEN)
            .unwrap();
    let first = placement::first_open(placement::Inputs {
        framebuffer_range: registers.0[&placement::FRAMEBUFFER_RANGE],
        hidden_bytes,
        ltc_geometry: registers.0[&placement::LTC_GEOMETRY],
        ltc_count: registers.0[&placement::LTC_COUNT],
        workaround: false,
        attribute_bytes: 0,
        other_heap_bytes: 0,
    })
    .unwrap();
    let plan = Plan::new(Bar2Inputs {
        visible_limit: first.ranges.visible_limit,
        hidden_base: first.ranges.hidden_base,
        hidden_limit: first.ranges.hidden_limit,
        rm_aperture_limit: placement::DEFAULT_RM_APERTURE_LIMIT,
        reserved_base: first.reserved_base,
        default_window: (first.megabytes << 20) - 0x10_0000,
        flush_page: first.flush_page,
        verify_page: first.test_page,
    })
    .unwrap();
    assert_eq!(plan, v100_plan());
    let mut heap = first.heap_after_test().unwrap();
    let surface = crate::gpu::pmu_surface_size::super_surface(
        crate::gpu::pmu_surface_size::GV100_CHIP_WORD,
        || unreachable!(),
    );
    let init = placement::init_locked(
        &mut heap,
        placement::InitLockedRequests {
            wpr: Some(placement::WPR_REQUEST_GV100),
            wpr_shadow: true,
            pmu_instance_block: true,
            pmu_surface_bytes: Some(surface.bytes),
        },
    )
    .unwrap();
    // The PMU instance block took the page the BAR2 test page had.
    assert_eq!(init.pmu_instance_block.unwrap().address, 0x7_fdf7_e000);
    let mut buffers = [[0; placement::RUNLIST_BUFFERS]; 13];
    placement::fifo_init(
        &mut heap,
        placement::InitRequests {
            wpr: None,
            wpr_shadow: false,
            pmu_surface_bytes: None,
            channels: 0x1000,
        },
        &mut buffers,
    )
    .unwrap();
    // The HS load on SEC2: its root is 0x7fdf77000 (transcript, and the
    // level 8 hardware run: instance block page 0x7fdf78, image 0x7fdf79).
    let load = placement::HsLoad::allocate(&mut heap, 0x4700).unwrap();
    assert_eq!(load.image.address, 0x7_fdf7_9000);
    assert_eq!(load.instance_block.address, 0x7_fdf7_8000);
    assert_eq!(load.levels[0].address, 0x7_fdf7_7000);
    load.release(&mut heap).unwrap();
    // The PMU Load: root 0x7fdf7d000 (level 9 hardware run) down to 0x7fdf78000.
    for page in (0x7f_df78_u64..=0x7f_df7d).rev() {
        let level = heap.allocate(placement::PAGE_LEVEL_REQUEST).unwrap();
        assert_eq!(level.address, page << 12);
    }
    (plan, heap)
}

/// The two users of 0x7fdf77000 do not overlap in time: the SEC2 root is
/// released before the PMU Load, and at KernelBus PostLoad the three highest
/// free pages are the BAR1 levels.
#[test]
fn bar1_levels_follow_the_pmu_levels_on_the_traced_heap() {
    let (_, mut heap) = heap_at_post_load();
    let levels = placement::bar1_levels(&mut heap).unwrap();
    assert_eq!(
        levels.map(|level| level.address),
        [0x7_fdf7_7000, 0x7_fdf7_6000, 0x7_fdf7_5000]
    );
    for level in levels.into_iter().rev() {
        heap.release(level).unwrap();
    }
}

/// BAR0 accesses of the original on the traced V100, transcript lines
/// 165442-165465 (KernelBus PostLoad up to the bind status).
const TRACED_INIT: &str = "R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;\
R 100c80 208001;R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fdf770;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
W 70000 1;R 70000 0;W 1704 807fffa0;R 1710 0";
/// Lines 167098-167137: the preallocated USERD mapping and its base.
const TRACED_USERD: &str = "R 100c80 208001;W 100cb8 7fdf770;W 100cec 0;W 100cbc 80000005;\
R 100c80 208001;R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fffa20;W 100cec 0;W 100cbc 80000005;R 100c80 208001;\
R 100c80 208001;W 100cb8 7fdf770;W 100cec 0;W 100cbc 800000c5;R 100c80 208001;\
W 70000 1;R 70000 0;W 70000 1;R 70000 0;W 2254 107ffdf0";
/// The BAR2 accesses of the bring-up in the BAR1/BAR2 extract (times
/// 217520.543671-217520.644153): U a byte copy whose data the tracer did not
/// record, Z a zero fill, W/R a store or load with its value.
const TRACED_INIT_BAR2: &str = "U faf280 8;R fa9000;Z 250000 1000;R fa9000;Z 250000 20;R fa9000;\
U faf288 8;R fa9000;Z 251000 1000;R fa9000;U 250000 8;R fa9000;\
U faf290 8;R fa9000;Z 252000 1000;R fa9000;U 251000 8;R fa9000;U 252000 200;R fa9000;\
R fa9000;W 208 7ffffffff;W 204 7;W 200 fdf77c00;R fa9000;R fa9000;R fa9000";

/// Records what the module does on the heap model.
struct Recorder {
    heap: placement::InternalHeap<4>,
    bar0: Vec<String>,
    bar2: Vec<String>,
    levels: Vec<u64>,
    released: Vec<u64>,
    fail_release_level: bool,
    fail_bar2_place: bool,
    bar2_drops: Vec<(u32, u32)>,
    next_bar2: u32,
    bind_status: u32,
    bind_timeout: NvStatus,
    bar1_block: u32,
    fail_bar1_enable: bool,
    bar1_block_read: Option<Result<u32, NvStatus>>,
    mmu_control: u32,
    invalidate_ack_remaining: usize,
    mmu_control_after_invalidate: Option<u32>,
    invalidate_commands: usize,
    stall_on_invalidate: Option<usize>,
    flush_commands: usize,
    flush_busy_at: Option<usize>,
    fail_commit: bool,
    fail_bar2_drop: bool,
    bar2_copy_calls: usize,
    fail_bar2_copy_at: Option<usize>,
    fail_flush_after_copy: Option<usize>,
    bar2_fill_calls: usize,
    fail_bar2_fill_at: Option<usize>,
    bar2_drop_calls: usize,
    fail_bar2_drop_at: Option<usize>,
    fail_bar2_drop_offset: Option<u32>,
}

impl Recorder {
    fn new(heap: placement::InternalHeap<4>) -> Self {
        Self {
            heap,
            bar0: Vec::new(),
            bar2: Vec::new(),
            levels: Vec::new(),
            released: Vec::new(),
            fail_release_level: false,
            fail_bar2_place: false,
            bar2_drops: Vec::new(),
            next_bar2: 0,
            bind_status: 0,
            bind_timeout: NvStatus::OK,
            bar1_block: 0,
            fail_bar1_enable: false,
            bar1_block_read: None,
            mmu_control: 0x20_8001,
            invalidate_ack_remaining: 0,
            mmu_control_after_invalidate: None,
            invalidate_commands: 0,
            stall_on_invalidate: None,
            flush_commands: 0,
            flush_busy_at: None,
            fail_commit: false,
            fail_bar2_drop: false,
            bar2_copy_calls: 0,
            fail_bar2_copy_at: None,
            fail_flush_after_copy: None,
            bar2_fill_calls: 0,
            fail_bar2_fill_at: None,
            bar2_drop_calls: 0,
            fail_bar2_drop_at: None,
            fail_bar2_drop_offset: None,
        }
    }
}
impl bar2_setup::Io for Recorder {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        let value = match offset {
            BIND_STATUS => self.bind_status,
            BAR1_BLOCK => self.bar1_block_read.take().unwrap_or(Ok(self.bar1_block))?,
            0x10_0c80 => self.mmu_control,
            FLUSH if self.flush_busy_at == Some(self.flush_commands) => 3,
            _ => 0,
        };
        self.bar0.push(format!("R {offset:x} {value:x}"));
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.bar0.push(format!("W {offset:x} {value:x}"));
        if offset == BAR1_BLOCK {
            self.bar1_block = value;
            if self.fail_bar1_enable && value & BAR1_BLOCK_ENABLE != 0 {
                return Err(INVALID_STATE);
            }
        }
        if offset == FLUSH {
            self.flush_commands += 1;
        }
        if offset == 0x10_0cbc {
            if self.stall_on_invalidate == Some(self.invalidate_commands) {
                self.mmu_control = 0x1_0000;
            }
            self.invalidate_commands += 1;
        }
        if self.fail_commit && offset == 0x10_0cbc && value == INVALIDATE_ENTRIES {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        if offset == 0x10_0cbc && value == INVALIDATE_ENTRIES {
            if self.invalidate_ack_remaining > 0 {
                self.invalidate_ack_remaining -= 1;
            } else if let Some(next) = self.mmu_control_after_invalidate.take() {
                self.mmu_control = next;
            }
        }
        Ok(())
    }
    fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.bar2.push(format!("R {offset:x}"));
        if self.fail_flush_after_copy == Some(self.bar2_copy_calls) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(0)
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.bar2.push(format!("W {offset:x} {value:x}"));
        Ok(())
    }
    fn write_combine_flush(&mut self) {}
    fn timeout_start(&mut self, _: Wait) {}
    fn timeout_check(&mut self, _: Wait) -> NvStatus {
        bar2_setup::TIMEOUT
    }
    fn l2_invalidate_evict(&mut self, _: u32) -> Result<(), NvStatus> {
        panic!()
    }
}
impl Io for Recorder {
    fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus> {
        let call = self.bar2_copy_calls;
        self.bar2_copy_calls += 1;
        if self.fail_bar2_copy_at == Some(call) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        // Copies that follow each other are one extent in the extract.
        if let Some(last) = self.bar2.last_mut() {
            let fields: Vec<&str> = last.split(' ').collect();
            if fields[0] == "U" && hex(fields[1]) + hex(fields[2]) == u64::from(offset) {
                *last = format!("U {} {:x}", fields[1], hex(fields[2]) + bytes.len() as u64);
                return Ok(());
            }
        }
        self.bar2.push(format!("U {offset:x} {:x}", bytes.len()));
        Ok(())
    }
    fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus> {
        let call = self.bar2_fill_calls;
        self.bar2_fill_calls += 1;
        if self.fail_bar2_fill_at == Some(call) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        assert_eq!(value, 0);
        self.bar2.push(format!("Z {offset:x} {bytes:x}"));
        Ok(())
    }
    fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus> {
        self.bar2.push(format!("W {offset:x} {value:x}"));
        Ok(())
    }
    fn allocate_level(&mut self, _: LevelRequest) -> Result<Result<u64, NvStatus>, NvStatus> {
        let level = self.heap.allocate(placement::PAGE_LEVEL_REQUEST).unwrap();
        self.levels.push(level.address);
        Ok(Ok(level.address))
    }
    fn release_level(&mut self, address: u64) -> Result<(), NvStatus> {
        if self.fail_release_level {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        self.released.push(address);
        self.heap
            .release(placement::Allocation {
                address,
                bytes: 0x1000,
            })
            .unwrap();
        Ok(())
    }
    fn bar2_place(&mut self, _address: u64, bytes: u32) -> Result<u32, NvStatus> {
        if self.fail_bar2_place {
            return Err(crate::rmapi::status::NO_MEMORY);
        }
        let offset = self.next_bar2;
        self.next_bar2 += bytes;
        Ok(offset)
    }
    fn bar2_drop(&mut self, offset: u32, bytes: u32) -> Result<(), NvStatus> {
        let call = self.bar2_drop_calls;
        self.bar2_drop_calls += 1;
        self.bar2_drops.push((offset, bytes));
        if self.fail_bar2_drop
            || self.fail_bar2_drop_at == Some(call)
            || self.fail_bar2_drop_offset == Some(offset)
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(())
    }
    fn bind_timeout_start(&mut self) {}
    fn bind_timeout_check(&mut self) -> NvStatus {
        self.bind_timeout
    }
}
impl crate::gpu::registers::RegisterIo for Recorder {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        bar2_setup::Io::read32(self, offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        bar2_setup::Io::write32(self, offset, value)
    }
}

fn items(text: &str) -> Vec<String> {
    text.split(';').map(String::from).collect()
}

/// From the eight placement registers of the traced board to the register
/// and BAR2 accesses of its BAR1 bring-up and USERD mapping.
#[test]
fn traced_setup_is_reproduced() {
    let (plan, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: aperture_bytes(32 << 30, None),
        instance_block: plan.bar1_instance_block(),
        mailbox: mailbox_reserved(false, false, 0),
    });
    assert_eq!(plan.bar1_instance_block(), 0x7_fffa_0000);
    space.instance_block_zero(&mut io, &plan).unwrap();
    assert_eq!(io.bar2, ["U fae000 8", "R fa9000", "Z 0 1000", "R fa9000"]);
    io.next_bar2 = 0x25_0000;
    io.bar0.clear();
    io.bar2.clear();
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert_eq!(io.levels, [0x7_fdf7_7000, 0x7_fdf7_6000, 0x7_fdf7_5000]);
    assert_eq!(space.root(), Some(0x7_fdf7_7000));
    assert_eq!(io.bar0, items(TRACED_INIT));
    assert_eq!(io.bar2, items(TRACED_INIT_BAR2));
    assert_eq!(bind_word(plan.bar1_instance_block()), 0x807f_ffa0);
    // KernelFifo PostLoad: 4096 channels of 0x200 bytes, 4 KiB pages,
    // downward. The framebuffer address is not in the transcript.
    io.bar0.clear();
    let userd = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0x7_fd00_0000,
                bytes: 0x1000 * 0x200,
                page: PageSize::Small,
                downward: true,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(userd, 0x7_ffdf_0000);
    crate::fifo::load::set_bar1_userd_base(&mut io, 1, userd).unwrap();
    assert_eq!(io.bar0, items(TRACED_USERD));
    // A kernel channel's 64 KiB USERD object lands above the mailbox.
    let object = Mapping {
        address: 0x7_eee2_0000,
        bytes: 0x1_0000,
        page: PageSize::Big,
        downward: false,
        read_only: false,
    };
    assert_eq!(space.map(&mut io, &plan, object), Ok(Ok(0x8_0000)));
    // A client's 2 MiB object: the first 2 MiB slot.
    let client = Mapping {
        address: 0x7_e000_0000,
        bytes: 0x20_0000,
        page: PageSize::Huge,
        ..object
    };
    assert_eq!(space.map(&mut io, &plan, client), Ok(Ok(0x20_0000)));
    for va in [0x20_0000, 0x8_0000, userd] {
        assert_eq!(space.unmap(&mut io, &plan, va), Ok(NvStatus::OK));
    }
    io.bar0.clear();
    space.destroy(&mut io, &plan).unwrap();
    unbind(&mut io).unwrap();
    assert_eq!(io.bar0.last().unwrap(), "W 1704 7fffa0");
    // Every level went back to the heap.
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn inputs_and_refusals() {
    assert_eq!(aperture_bytes(32 << 30, None), 32 << 30);
    assert_eq!(aperture_bytes(32 << 30, Some(0)), 32 << 30);
    assert_eq!(aperture_bytes(32 << 30, Some(0x100)), 256 << 20);
    assert_eq!(aperture_bytes(1 << 30, Some(0x8000)), 1 << 30);
    assert!(mailbox_reserved(false, false, 0));
    assert!(mailbox_reserved(true, false, 0));
    assert!(!mailbox_reserved(true, true, 0));
    assert!(!mailbox_reserved(false, false, 1));
    assert_eq!(bind_word(0x7_fffa_0000), 0x807f_ffa0);
    let plan = v100_plan();
    let inputs = Inputs {
        aperture: 1 << 39,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    // An aperture beyond one page of 512 MiB entries.
    assert_eq!(
        Space::new(inputs).init(&mut io, &plan),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert!(io.bar0.is_empty() && io.bar2.is_empty());
    // Nothing can be mapped before the bring-up.
    let mut space = Space::new(Inputs {
        aperture: 32 << 30,
        ..inputs
    });
    let mapping = Mapping {
        address: 0x1000,
        bytes: 0x1000,
        page: PageSize::Small,
        downward: false,
        read_only: false,
    };
    assert_eq!(
        space.map(&mut io, &plan, mapping),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    // Memory not aligned to its page size; an unknown address.
    assert_eq!(
        space.map(
            &mut io,
            &plan,
            Mapping {
                page: PageSize::Big,
                ..mapping
            }
        ),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(
        space.unmap(&mut io, &plan, 0x8_0000),
        Err(NvStatus::INVALID_ARGUMENT)
    );
}

/// The kernel keeps the space in zeroed storage and starts from
/// `set_inputs`: that must behave as `Space::new` does.
#[test]
fn the_space_fits_kernel_storage() {
    assert!(
        core::mem::size_of::<Space>() <= 1536,
        "{}",
        core::mem::size_of::<Space>()
    );
    let plan = v100_plan();
    let inputs = Inputs {
        aperture: 32 << 30,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };
    let mut space = Space::new(Inputs {
        aperture: 0,
        instance_block: 0,
        mailbox: false,
    });
    space.set_inputs(inputs).unwrap();
    assert_eq!(format!("{space:?}"), format!("{:?}", Space::new(inputs)));
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert_eq!(space.set_inputs(inputs), Err(NvStatus::INVALID_ARGUMENT));
    let res = space.map(
        &mut io,
        &plan,
        Mapping {
            address: 0,
            bytes: 0x8000_0000,
            page: PageSize::Huge,
            downward: false,
            read_only: false,
        },
    );
    assert_eq!(
        res,
        Ok(Ok(0x20_0000)),
        "2 GiB huge-page BAR1 identity map: {res:?}"
    );
}

#[test]
fn quadro_gv100_256mib_bar1_partial_directory_lifecycle() {
    let plan = v100_plan();
    let inputs = Inputs {
        aperture: 256 << 20, // 0x1000_0000 (Quadro GV100 / TITAN V PCI BAR1)
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(inputs);
    space.instance_block_zero(&mut io, &plan).unwrap();
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert!(space.is_bound());
    assert!(space.root().is_some());

    // 4 KiB proof mapping (bringup_bar1 path)
    let small_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0x7_fdf6_0000,
                bytes: 0x1000,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(small_va, 0x8_0000);
    assert_eq!(space.unmap(&mut io, &plan, small_va), Ok(NvStatus::OK));

    // 252 MiB huge-page 1:1 identity map (run_runtime_hold path on 256 MiB BAR1)
    let huge_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: 0x0fc0_0000,
                page: PageSize::Huge,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(huge_va, 0x20_0000);
    assert_eq!(space.unmap(&mut io, &plan, huge_va), Ok(NvStatus::OK));

    // Clean teardown returns every allocated page-table level to the heap.
    space.destroy(&mut io, &plan).unwrap();
    unbind(&mut io).unwrap();
    space.unbound();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());

    // Sub-2MiB apertures are still refused cleanly before any register access.
    let mut bad_io = Recorder::new(untouched);
    assert_eq!(
        Space::new(Inputs {
            aperture: 0x10_0000,
            ..inputs
        })
        .init(&mut bad_io, &plan),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert!(bad_io.bar0.is_empty() && bad_io.bar2.is_empty());
}

#[test]
fn quadro_gv100_256mib_bar1_init_bar2_error_releases_all_levels() {
    struct FailBar2 {
        inner: Recorder,
        live_bar2: BTreeMap<u32, u32>,
        copy_calls: usize,
        fill_calls: usize,
        fail_copy_at: Option<usize>,
        fail_fill_at: Option<usize>,
    }
    impl bar2_setup::Io for FailBar2 {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.inner.read32(offset)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.inner.write32(offset, value)
        }
        fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.inner.bar2_read32(offset)
        }
        fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.inner.bar2_write32(offset, value)
        }
        fn write_combine_flush(&mut self) {
            self.inner.write_combine_flush();
        }
        fn timeout_start(&mut self, wait: Wait) {
            self.inner.timeout_start(wait);
        }
        fn timeout_check(&mut self, wait: Wait) -> NvStatus {
            self.inner.timeout_check(wait)
        }
        fn l2_invalidate_evict(&mut self, value: u32) -> Result<(), NvStatus> {
            self.inner.l2_invalidate_evict(value)
        }
    }
    impl Io for FailBar2 {
        fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus> {
            let call = self.copy_calls;
            self.copy_calls += 1;
            if self.fail_copy_at == Some(call) {
                return Err(NvStatus(0xffff));
            }
            self.inner.bar2_copy_to(offset, bytes)
        }
        fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus> {
            let call = self.fill_calls;
            self.fill_calls += 1;
            if self.fail_fill_at == Some(call) {
                return Err(NvStatus(0xffff));
            }
            self.inner.bar2_fill(offset, value, bytes)
        }
        fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus> {
            self.inner.bar2_write64(offset, value)
        }
        fn allocate_level(&mut self, req: LevelRequest) -> Result<Result<u64, NvStatus>, NvStatus> {
            self.inner.allocate_level(req)
        }
        fn release_level(&mut self, address: u64) -> Result<(), NvStatus> {
            self.inner.release_level(address)
        }
        fn bar2_place(&mut self, address: u64, bytes: u32) -> Result<u32, NvStatus> {
            let offset = self.inner.bar2_place(address, bytes)?;
            assert!(self.live_bar2.insert(offset, bytes).is_none());
            Ok(offset)
        }
        fn bar2_drop(&mut self, offset: u32, bytes: u32) -> Result<(), NvStatus> {
            assert_eq!(self.live_bar2.remove(&offset), Some(bytes));
            self.inner.bar2_drop(offset, bytes)
        }
        fn bind_timeout_start(&mut self) {
            self.inner.bind_timeout_start();
        }
        fn bind_timeout_check(&mut self) -> NvStatus {
            self.inner.bind_timeout_check()
        }
    }

    let plan = v100_plan();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };
    let (_, untouched) = heap_at_post_load();

    // Measure how many bar2_copy_to and bar2_fill calls occur during a successful 256 MiB init.
    let mut baseline = FailBar2 {
        inner: Recorder::new(untouched),
        live_bar2: BTreeMap::new(),
        copy_calls: 0,
        fill_calls: 0,
        fail_copy_at: None,
        fail_fill_at: None,
    };
    let mut base_space = Space::new(inputs);
    base_space
        .instance_block_zero(&mut baseline, &plan)
        .unwrap();
    let base_copy_before = baseline.copy_calls;
    let base_fill_before = baseline.fill_calls;
    let instance_bar2 = baseline.live_bar2.clone();
    assert_eq!(base_space.init(&mut baseline, &plan), Ok(NvStatus::OK));
    let total_init_copies = baseline.copy_calls - base_copy_before;
    let total_init_fills = baseline.fill_calls - base_fill_before;
    assert!(total_init_copies > 10, "expected partial-directory copies");
    assert_eq!(total_init_fills, 5, "expected 4 level clears + root clear");

    // Fail at EVERY bar2_copy_to inside init_levels (root/upper/partial-PDE0 map,
    // upper PDE pointers, partial PDE1 pointer, and partial PDE0 sparse entries).
    for fail_at in base_copy_before..(base_copy_before + total_init_copies) {
        let mut io = FailBar2 {
            inner: Recorder::new(untouched),
            live_bar2: BTreeMap::new(),
            copy_calls: 0,
            fill_calls: 0,
            fail_copy_at: Some(fail_at),
            fail_fill_at: None,
        };
        let mut space = Space::new(inputs);
        space.instance_block_zero(&mut io, &plan).unwrap();
        assert_eq!(
            space.init(&mut io, &plan),
            Err(NvStatus(0xffff)),
            "expected failure at copy call {fail_at}"
        );
        assert_eq!(
            io.inner.heap.free_ranges(),
            untouched.free_ranges(),
            "leaked page level on bar2_copy_to failure #{fail_at}"
        );
        assert_eq!(
            io.live_bar2, instance_bar2,
            "leaked BAR2 mapping on bar2_copy_to failure #{fail_at}"
        );
        assert!(space.root().is_none());
        assert!(!space.is_bound());
    }

    // Fail at EVERY bar2_fill inside init_levels (root/upper/partial-PDE0 zeroing + root clear).
    for fail_at in base_fill_before..(base_fill_before + total_init_fills) {
        let mut io = FailBar2 {
            inner: Recorder::new(untouched),
            live_bar2: BTreeMap::new(),
            copy_calls: 0,
            fill_calls: 0,
            fail_copy_at: None,
            fail_fill_at: Some(fail_at),
        };
        let mut space = Space::new(inputs);
        space.instance_block_zero(&mut io, &plan).unwrap();
        assert_eq!(
            space.init(&mut io, &plan),
            Err(NvStatus(0xffff)),
            "expected failure at fill call {fail_at}"
        );
        assert_eq!(
            io.inner.heap.free_ranges(),
            untouched.free_ranges(),
            "leaked page level on bar2_fill failure #{fail_at}"
        );
        assert_eq!(
            io.live_bar2, instance_bar2,
            "leaked BAR2 mapping on bar2_fill failure #{fail_at}"
        );
        assert!(space.root().is_none());
        assert!(!space.is_bound());
    }
}

#[test]
fn resolve_modeset_bar1_window_keeps_failed_runtime_map_distinct_from_legacy_aperture() {
    let pci_bar1 = 0x27cb_0000_0000u64;
    let bar1_256m = 256 * 1024 * 1024;
    let id_base = 2 * 1024 * 1024;
    let id_252m = 252 * 1024 * 1024;

    // Verified 256 MiB Quadro GV100 BAR1 identity map: exposes `[pci_bar1 + 2 MiB, +252 MiB)`.
    assert_eq!(
        resolve_modeset_bar1_window(
            pci_bar1,
            bar1_256m,
            RuntimeBar1Window::Mapped {
                base: id_base,
                bytes: id_252m,
            },
        ),
        (pci_bar1 + id_base, id_252m)
    );

    // Failed/unestablished runtime identity map on a 256 MiB BAR1 board must report 0 mapped
    // bytes so modeset refuses BAR1-mappable allocations instead of using raw PCI BAR1.
    assert_eq!(
        resolve_modeset_bar1_window(pci_bar1, bar1_256m, RuntimeBar1Window::Unmapped),
        (pci_bar1, 0)
    );

    // Zero-length or missing-BAR mapped descriptors also fail closed.
    assert_eq!(
        resolve_modeset_bar1_window(
            pci_bar1,
            bar1_256m,
            RuntimeBar1Window::Mapped {
                base: id_base,
                bytes: 0,
            },
        ),
        (pci_bar1, 0)
    );
    assert_eq!(
        resolve_modeset_bar1_window(
            0,
            bar1_256m,
            RuntimeBar1Window::Mapped {
                base: id_base,
                bytes: id_252m,
            },
        ),
        (0, 0)
    );
    assert_eq!(
        resolve_modeset_bar1_window(
            u64::MAX - 0x1000,
            bar1_256m,
            RuntimeBar1Window::Mapped {
                base: id_base,
                bytes: id_252m,
            },
        ),
        (0, 0)
    );

    // Valid legacy pre-Volta aperture retains raw PCI BAR1 base and size (or `(0, 0)` if absent).
    assert_eq!(
        resolve_modeset_bar1_window(pci_bar1, bar1_256m, RuntimeBar1Window::LegacyAperture),
        (pci_bar1, bar1_256m)
    );
    assert_eq!(
        resolve_modeset_bar1_window(0, bar1_256m, RuntimeBar1Window::LegacyAperture),
        (0, 0)
    );
}

#[test]
fn bar1_identity_offset_checked_enforces_mapped_extent_on_256mib_bar1() {
    let id_base = 2 * 1024 * 1024;
    let id_252m = 252 * 1024 * 1024;
    let mib = 1024 * 1024;

    // In-bounds requests inside `[0, 252 MiB)` translate to `[2 MiB, 254 MiB)`.
    assert_eq!(
        bar1_identity_offset_checked(0, 4096, id_base, id_252m),
        Some(id_base)
    );
    assert_eq!(
        bar1_identity_offset_checked(251 * mib, mib, id_base, id_252m),
        Some(253 * mib)
    );
    assert_eq!(
        bar1_identity_offset_checked(0, id_252m, id_base, id_252m),
        Some(id_base)
    );

    // Requests landing in the sparse top 2 MiB of a 256 MiB PCI BAR (e.g. VRAM 253 MiB ->
    // aperture 255 MiB, still < 256 MiB PCI BAR!) must be refused.
    assert_eq!(
        bar1_identity_offset_checked(253 * mib, mib, id_base, id_252m),
        None
    );
    assert_eq!(
        bar1_identity_offset_checked(id_252m, 4096, id_base, id_252m),
        None
    );
    assert_eq!(
        bar1_identity_offset_checked(251 * mib, 2 * mib, id_base, id_252m),
        None
    );
    assert_eq!(
        bar1_identity_offset_checked(u64::MAX - 0xfff, 0x2000, id_base, id_252m),
        None
    );

    // Legacy / ga10x paths (`identity_bytes == 0`) keep plain offset translation while
    // still guarding against arithmetic overflow.
    assert_eq!(
        bar1_identity_offset_checked(253 * mib, mib, 0, 0),
        Some(253 * mib)
    );
    assert_eq!(bar1_identity_offset_checked(u64::MAX, 1, 0, 0), None);
}

fn huge_space_fixture(io: &mut Recorder, plan: &Plan) -> (Space, Mapping) {
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero(io, plan).unwrap();
    assert_eq!(space.init(io, plan), Ok(NvStatus::OK));
    let mapping = Mapping {
        address: 0,
        bytes: 2 * SLOT,
        page: PageSize::Huge,
        downward: false,
        read_only: false,
    };
    (space, mapping)
}

#[test]
fn checked_bar1_teardown_waits_for_queue_and_ack() {
    for (mmu_control, submitted) in [(0x8000, false), (0x1_0000, true)] {
        let plan = v100_plan();
        let (_, heap) = heap_at_post_load();
        let mut io = Recorder::new(heap);
        let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
        let va = space.map(&mut io, &plan, mapping).unwrap().unwrap();
        let root = space.root();
        io.bar0.clear();
        io.mmu_control = mmu_control;

        assert_eq!(
            space.unmap_checked(&mut io, &plan, va),
            Err(bar2_setup::TIMEOUT)
        );
        assert!(space.in_use());
        assert_eq!(
            io.bar0.iter().any(|event| event == "W 100cbc 800000c5"),
            submitted
        );
        assert_eq!(
            space.destroy_checked(&mut io, &plan),
            Err(bar2_setup::TIMEOUT)
        );
        assert_eq!(space.root(), root);
        assert!(space.in_use());

        io.mmu_control = 0x20_8001;
        assert_eq!(space.unmap_checked(&mut io, &plan, va), Ok(NvStatus::OK));
        assert!(!space.in_use());
        space.destroy_checked(&mut io, &plan).unwrap();
        assert_eq!(space.root(), None);
    }
}

#[test]
fn destroy_clears_huge_entries_after_a_failed_map_commit() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
    io.fail_commit = true;
    assert_eq!(
        space.map(&mut io, &plan, mapping),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(!space.in_use());
    let directory = space.directory_at(0).unwrap();
    assert_eq!(space.slot(directory, 1), Slot::Huge);
    assert_eq!(space.slot(directory, 2), Slot::Huge);
    assert_eq!(
        space.unmap(&mut io, &plan, SLOT),
        Err(NvStatus::INVALID_ARGUMENT)
    );

    io.fail_commit = false;
    space.destroy(&mut io, &plan).unwrap();
    assert_eq!(space.root(), None);
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn checked_bar1_teardown_propagates_post_invalidate_flush_timeout() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
    let va = space.map(&mut io, &plan, mapping).unwrap().unwrap();
    let root = space.root();

    // Checked unmap/destroy propagate post-invalidate bus_flush timeouts; stock unmap still
    // preserves parity behavior and ignores the timeout.
    let second_flush = io.flush_commands + 2;
    io.flush_busy_at = Some(second_flush);
    assert_eq!(
        space.unmap_checked(&mut io, &plan, va),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(io.flush_commands, second_flush);
    assert!(space.in_use());
    io.flush_busy_at = Some(io.flush_commands + 2);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(space.root(), root);
    assert!(space.in_use());

    io.flush_busy_at = None;
    assert_eq!(space.unmap_checked(&mut io, &plan, va), Ok(NvStatus::OK));
    assert!(!space.in_use());
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(space.root(), None);

    // Stock unmap preserves timeout-ignoring behavior.
    let mut stock_io = Recorder::new(heap_at_post_load().1);
    let (mut stock_space, mapping) = huge_space_fixture(&mut stock_io, &plan);
    let va = stock_space
        .map(&mut stock_io, &plan, mapping)
        .unwrap()
        .unwrap();
    stock_io.flush_busy_at = Some(stock_io.flush_commands + 1);
    assert_eq!(
        stock_space.unmap(&mut stock_io, &plan, va),
        Ok(NvStatus::OK)
    );
    assert!(!stock_space.in_use());
    stock_io.flush_busy_at = None;
    stock_space.destroy(&mut stock_io, &plan).unwrap();
}

#[test]
fn destroy_checked_waits_for_mapping_invalidate_after_mailbox_commit() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
    let _va = space.map(&mut io, &plan, mapping).unwrap().unwrap();
    let root = space.root();
    io.bar0.clear();

    // Mailbox commit receives its ack, then mapping invalidate sees busy MMU_CONTROL.
    io.invalidate_ack_remaining = 1;
    io.mmu_control_after_invalidate = Some(0x1_0000);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(
        io.bar0
            .iter()
            .filter(|event| *event == "W 100cbc 800000c5")
            .count(),
        2,
        "expected both mailbox and mapping invalidate commands: {:?}",
        io.bar0
    );
    assert!(space.in_use());
    assert_eq!(space.root(), root);

    io.mmu_control = 0x20_8001;
    space.destroy_checked(&mut io, &plan).unwrap();
    assert!(!space.in_use());
    assert_eq!(space.root(), None);
}

#[test]
fn checked_unmap_retains_detached_small_page_table_until_invalidate_succeeds() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let big_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: GROUP,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    let small_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: GROUP,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(big_va, MAILBOX_BYTES);
    assert_eq!(small_va, MAILBOX_BYTES + GROUP);

    io.released.clear();
    io.mmu_control = 0x8000;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Err(bar2_setup::TIMEOUT)
    );
    assert!(
        io.released.is_empty(),
        "detached small-page table must stay allocated across invalidate timeout: {:?}",
        io.released
    );
    assert!(space.in_use());

    io.mmu_control = 0x20_8001;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Ok(NvStatus::OK)
    );
    assert_eq!(
        io.released.len(),
        1,
        "retry must release detached small-page table once: {:?}",
        io.released
    );
    let released_small = io.released[0];
    assert_eq!(
        space.unmap_checked(&mut io, &plan, big_va),
        Ok(NvStatus::OK)
    );
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(
        io.released
            .iter()
            .filter(|&&addr| addr == released_small)
            .count(),
        1,
        "small-page table must not be double-released across destroy: {:?}",
        io.released
    );
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn stock_destroy_rejects_pending_checked_detached_small_table() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let big_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: GROUP,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    let small_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: GROUP,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();

    io.released.clear();
    io.mmu_control = 0x8000;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(
        space.destroy(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        space.unmap(&mut io, &plan, big_va),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(io.released.is_empty());

    io.mmu_control = 0x20_8001;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Ok(NvStatus::OK)
    );
    assert_eq!(space.unmap(&mut io, &plan, big_va), Ok(NvStatus::OK));
    space.destroy(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn small_map_rejects_pending_detached_table_across_slots_without_partial_ptes() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let filler = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: SLOT - MAILBOX_BYTES,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    let big2 = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: GROUP,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    let small2 = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: GROUP,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(filler, MAILBOX_BYTES);
    assert_eq!(big2, SLOT);
    assert_eq!(small2, SLOT + GROUP);
    assert_eq!(
        space.unmap_checked(&mut io, &plan, filler),
        Ok(NvStatus::OK)
    );
    assert_eq!(space.unmap_checked(&mut io, &plan, big2), Ok(NvStatus::OK));

    io.mmu_control = 0x8000;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small2),
        Err(bar2_setup::TIMEOUT)
    );

    io.bar2.clear();
    let span_request = Mapping {
        address: 0,
        bytes: SLOT - MAILBOX_BYTES + GROUP,
        page: PageSize::Small,
        downward: false,
        read_only: false,
    };
    assert_eq!(
        space.map(&mut io, &plan, span_request),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(
        io.bar2.is_empty(),
        "detached-table conflict must reject before writing any PTEs: {:?}",
        io.bar2
    );

    io.mmu_control = 0x20_8001;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small2),
        Ok(NvStatus::OK)
    );
    let span_va = space.map(&mut io, &plan, span_request).unwrap().unwrap();
    assert_eq!(span_va, MAILBOX_BYTES);
    space.destroy_checked(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn small_map_rejects_pending_unmap_after_parent_posted_write_failure() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let big = Mapping {
        address: 0,
        bytes: GROUP,
        page: PageSize::Big,
        downward: false,
        read_only: false,
    };
    let small = Mapping {
        page: PageSize::Small,
        bytes: PAGE,
        ..big
    };
    space.map(&mut io, &plan, big).unwrap().unwrap();
    let va = space.map(&mut io, &plan, small).unwrap().unwrap();

    io.fail_flush_after_copy = Some(io.bar2_copy_calls + 2);
    assert_eq!(
        space.unmap_checked(&mut io, &plan, va),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(space
        .tables
        .iter()
        .all(|table| table.small_detached_by.is_none()));
    io.fail_flush_after_copy = None;
    let writes = io.bar2_copy_calls;
    assert_eq!(
        space.map(&mut io, &plan, small),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.bar2_copy_calls, writes);
    assert_eq!(space.unmap_checked(&mut io, &plan, va), Ok(NvStatus::OK));
    assert_eq!(space.map(&mut io, &plan, small), Ok(Ok(va)));
}

#[test]
fn detached_small_table_teardown_skips_completed_release_when_bar2_drop_fails() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, huge) = huge_space_fixture(&mut io, &plan);
    let big_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: GROUP,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    let small_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: GROUP,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();

    let huge_va = space.map(&mut io, &plan, huge).unwrap().unwrap();

    io.released.clear();
    io.bar2_drops.clear();
    io.fail_bar2_drop = true;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.released.len(), 1);
    assert_eq!(io.bar2_drops.len(), 1);
    let released_small = io.released[0];

    assert_eq!(
        space.unmap_checked(&mut io, &plan, huge_va),
        Ok(NvStatus::OK)
    );
    assert_eq!(
        space.unmap_checked(&mut io, &plan, huge_va),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.bar2_drops.len(), 1);
    assert_eq!(space.map(&mut io, &plan, huge), Ok(Ok(huge_va)));

    io.fail_bar2_drop = false;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Ok(NvStatus::OK)
    );
    assert_eq!(
        io.released
            .iter()
            .filter(|&&addr| addr == released_small)
            .count(),
        1,
        "retry must not release the already-freed small page level twice: {:?}",
        io.released
    );
    assert_eq!(io.bar2_drops.len(), 2);

    assert_eq!(
        space.unmap_checked(&mut io, &plan, big_va),
        Ok(NvStatus::OK)
    );
    space.destroy_checked(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn unlinked_directory_cannot_be_reused_after_failed_parent_pointer_write() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 1 << 30,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero(&mut io, &plan).unwrap();
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    // In `new_directory`, `Self::level` performs 1 BAR2 page-table copy (`bar2_map`) before
    // `Self::copy_run` writes the parent directory pointer into `lowest.bar2`.
    io.fail_bar2_copy_at = Some(io.bar2_copy_calls + 1);
    let request = Mapping {
        address: 0,
        bytes: SLOT,
        page: PageSize::Huge,
        downward: true,
        read_only: false,
    };
    assert_eq!(
        space.map(&mut io, &plan, request),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(space.directory_at(1).is_some());

    io.fail_bar2_copy_at = None;
    io.bar2.clear();
    assert_eq!(
        space.map(&mut io, &plan, request),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(
        io.bar2.is_empty(),
        "unlinked directory must not be reused: {:?}",
        io.bar2
    );

    space.destroy(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn checked_unmap_of_another_range_preserves_incomplete_unmap() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
    let first = space.map(&mut io, &plan, mapping).unwrap().unwrap();
    let second = space.map(&mut io, &plan, mapping).unwrap().unwrap();

    io.fail_bar2_copy_at = Some(io.bar2_copy_calls + 1);
    assert_eq!(
        space.unmap_checked(&mut io, &plan, first),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    io.fail_bar2_copy_at = None;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, second),
        Ok(NvStatus::OK)
    );

    io.mmu_control = 0x8000;
    let copies = io.bar2_copy_calls;
    assert_eq!(
        space.unmap(&mut io, &plan, first),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.bar2_copy_calls, copies);
    assert_eq!(
        space.unmap_checked(&mut io, &plan, first),
        Err(bar2_setup::TIMEOUT)
    );
    assert!(space.in_use());

    io.mmu_control = 0x20_8001;
    assert_eq!(space.unmap_checked(&mut io, &plan, first), Ok(NvStatus::OK));
    assert!(!space.in_use());
    space.destroy(&mut io, &plan).unwrap();
}

#[test]
fn stock_teardown_rejects_pending_huge_checked_invalidation() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, mapping) = huge_space_fixture(&mut io, &plan);
    let va = space.map(&mut io, &plan, mapping).unwrap().unwrap();
    let root = space.root();

    io.mmu_control = 0x8000;
    assert_eq!(
        space.unmap_checked(&mut io, &plan, va),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(
        space.unmap(&mut io, &plan, va),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        space.destroy(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(space.in_use());
    assert_eq!(space.root(), root);

    io.mmu_control = 0x20_8001;
    assert_eq!(space.unmap_checked(&mut io, &plan, va), Ok(NvStatus::OK));
    assert!(!space.in_use());
    space.destroy(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn destroy_checked_commits_parent_clears_before_releasing_directory_and_upper_pages() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let small_va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: PAGE,
                page: PageSize::Small,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        space.unmap_checked(&mut io, &plan, small_va),
        Ok(NvStatus::OK)
    );

    let dir_addr = space.directories[0].level.address;
    let small_addr = space
        .tables
        .iter()
        .find(|t| t.present && t.has_small)
        .unwrap()
        .small
        .address;
    let upper2_addr = space.upper[2].address;
    let upper1_addr = space.upper[1].address;
    let upper0_addr = space.upper[0].address;

    io.released.clear();
    // 1) Mailbox commit acks, then `clear_tables` parent clear times out before releasing small PT.
    io.invalidate_ack_remaining = 1;
    io.mmu_control_after_invalidate = Some(0x1_0000);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert!(io.released.is_empty());

    // 2) `clear_tables` commits and releases small PT (1), then `destroy_directories` parent clear
    // times out before releasing the lowest directory page.
    io.mmu_control = 0x20_8001;
    io.invalidate_ack_remaining = 1;
    io.mmu_control_after_invalidate = Some(0x1_0000);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(io.released, [small_addr]);

    // 3) `destroy_directories` commits and releases directory (2), then upper_count == 3 parent
    // clear times out before releasing `upper[2]`.
    io.mmu_control = 0x20_8001;
    io.invalidate_ack_remaining = 1;
    io.mmu_control_after_invalidate = Some(0x1_0000);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(io.released, [small_addr, dir_addr]);

    // New mappings must be rejected once checked destruction is incomplete, while checked destroy retry proceeds.
    io.mmu_control = 0x20_8001;
    assert_eq!(
        space.map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: SLOT,
                page: PageSize::Huge,
                downward: false,
                read_only: false,
            },
        ),
        Err(NvStatus::NOT_SUPPORTED)
    );

    // 4) Remaining upper parent clears commit and all levels (`small`, directory, 3 uppers) free.
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(
        io.released,
        [small_addr, dir_addr, upper2_addr, upper1_addr, upper0_addr]
    );
    assert_eq!(space.root(), None);
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());

    // Empty 256 MiB mailbox space: mailbox commit succeeds, directory clear commit times out.
    let (mut empty_space, _) = huge_space_fixture(&mut io, &plan);
    io.invalidate_ack_remaining = 1;
    io.mmu_control_after_invalidate = Some(0x1_0000);
    assert_eq!(
        empty_space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    io.mmu_control = 0x20_8001;
    assert_eq!(
        empty_space.map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: SLOT,
                page: PageSize::Huge,
                downward: false,
                read_only: false,
            },
        ),
        Err(NvStatus::NOT_SUPPORTED)
    );
    empty_space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn checked_instance_block_zero_waits_for_bar2_translation() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };

    for mmu_control in [0x8000, 0x1_0000] {
        let mut io = Recorder::new(heap);
        let mut space = Space::new(inputs);
        io.mmu_control = mmu_control;
        let original_offset = io.next_bar2;
        assert_eq!(
            space.instance_block_zero_checked(&mut io, &plan),
            Err(bar2_setup::TIMEOUT)
        );
        assert_eq!(io.bar2_fill_calls, 0);

        io.mmu_control = 0x20_8001;
        space.instance_block_zero_checked(&mut io, &plan).unwrap();
        assert_eq!(io.bar2_fill_calls, 1);
        assert_eq!(space.block, original_offset);
        assert_eq!(io.next_bar2, original_offset + PAGE as u32);

        let mut stock_io = Recorder::new(heap);
        stock_io.mmu_control = mmu_control;
        let mut stock_space = Space::new(inputs);
        stock_space
            .instance_block_zero(&mut stock_io, &plan)
            .unwrap();
        assert_eq!(stock_io.bar2_fill_calls, 1);
        let original_offset = stock_space.block;
        stock_io.mmu_control = 0x20_8001;
        let start = stock_io.bar2.len();
        assert_eq!(
            stock_space.init_checked(&mut stock_io, &plan),
            Ok(NvStatus::OK)
        );
        let writes = &stock_io.bar2[start..];
        let fill = writes
            .iter()
            .position(|write| *write == format!("Z {original_offset:x} {PAGE:x}"))
            .unwrap();
        let fields = writes
            .iter()
            .position(|write| {
                write.starts_with(&format!("W {:x} ", original_offset + VA_LIMIT_WORD))
            })
            .unwrap();
        assert!(fill < fields);
        assert_eq!(stock_space.block, original_offset);
    }
}

#[test]
fn checked_init_waits_for_bar2_translation_before_zeroing_a_level() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };

    for (mmu_control, submitted) in [(0x8000, false), (0x1_0000, true)] {
        let mut io = Recorder::new(heap);
        let mut space = Space::new(inputs);
        space.instance_block_zero_checked(&mut io, &plan).unwrap();
        let failed_slot = io.next_bar2;
        let fills = io.bar2_fill_calls;
        io.bar0.clear();
        io.mmu_control = mmu_control;

        assert_eq!(space.init_checked(&mut io, &plan), Err(bar2_setup::TIMEOUT));
        assert_eq!(io.bar2_fill_calls, fills);
        assert_eq!(io.levels.len(), 1);
        assert!(io.released.is_empty());
        assert!(io.bar2_drops.is_empty());
        assert_eq!(
            space.failed_init_level,
            Level {
                address: io.levels[0],
                bar2: failed_slot
            }
        );
        assert_eq!(space.root(), None);
        assert!(!space.needs_destroy());
        assert_eq!(
            io.bar0.iter().any(|event| event == "W 100cbc 80000005"),
            submitted
        );

        assert_eq!(space.init_checked(&mut io, &plan), Err(bar2_setup::TIMEOUT));
        assert_eq!(io.levels.len(), 1);
        assert!(io.released.is_empty());
        assert!(io.bar2_drops.is_empty());

        io.mmu_control = 0x20_8001;
        io.fail_release_level = true;
        assert_eq!(
            space.init_checked(&mut io, &plan),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(io.bar2_drops, [(failed_slot, PAGE as u32)]);
        let writes = io.bar2_copy_calls;
        io.fail_bar2_drop_offset = Some(failed_slot);
        assert_eq!(
            space.init_checked(&mut io, &plan),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(io.bar2_copy_calls, writes);
        assert_eq!(io.bar2_drops.len(), 1);
        io.fail_release_level = false;
        assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
        assert_eq!(io.released, [io.levels[0]]);
        assert_eq!(io.bar2_drops, [(failed_slot, PAGE as u32)]);
        space.destroy_checked(&mut io, &plan).unwrap();
        assert_eq!(io.heap.free_ranges(), heap.free_ranges());
    }

    let mut io = Recorder::new(heap);
    let mut space = Space::new(inputs);
    io.next_bar2 = 0x8000_0000;
    assert!(space.init_checked(&mut io, &plan).is_err());
    assert_eq!(io.levels.len(), 1);
    assert_eq!(io.released, io.levels);
    assert_eq!(space.failed_init_level_state, FailedInitLevel::None);
    assert_eq!(io.bar2_copy_calls, 0);

    let mut io = Recorder::new(heap);
    let mut space = Space::new(inputs);
    space.instance_block_zero(&mut io, &plan).unwrap();
    io.mmu_control = 0x8000;
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert!(io.bar2_fill_calls > 1);
    space.destroy(&mut io, &plan).unwrap();
    assert_eq!(io.heap.free_ranges(), heap.free_ranges());
}

#[test]
fn checked_init_releases_an_unplaced_level_without_touching_bar2() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    };

    for release_fails in [false, true] {
        let mut io = Recorder::new(heap);
        io.fail_bar2_place = true;
        io.fail_release_level = release_fails;
        let mut space = Space::new(inputs);
        assert_eq!(
            space.init_checked(&mut io, &plan),
            Err(crate::rmapi::status::NO_MEMORY)
        );
        assert_eq!(io.levels.len(), 1);
        assert_eq!(io.released.len(), usize::from(!release_fails));
        if release_fails {
            assert_eq!(
                space.init_checked(&mut io, &plan),
                Err(NvStatus::INVALID_ARGUMENT)
            );
            assert_eq!(io.levels.len(), 1);
        }

        io.fail_release_level = false;
        space
            .release_failed_init_levels_after_bar2_retirement(&mut io)
            .unwrap();
        assert_eq!(io.released, io.levels);
        assert!(io.bar2_drops.is_empty());
        assert!(io.bar0.is_empty());
        assert!(io.bar2.is_empty());
        assert_eq!(io.heap.free_ranges(), heap.free_ranges());
    }
}

#[test]
fn checked_destroy_waits_after_a_submitted_bind_write_errors() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    });
    io.fail_bar1_enable = true;
    assert_eq!(space.init_checked(&mut io, &plan), Err(INVALID_STATE));
    assert!(!space.is_bound());
    assert_ne!(io.bar1_block & BAR1_BLOCK_ENABLE, 0);
    let root = space.root().unwrap();

    io.bind_status = BAR1_BIND_BUSY;
    io.bind_timeout = bar2_setup::TIMEOUT;
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(io.bar1_block & BAR1_BLOCK_ENABLE, 0);
    assert!(!io.released.contains(&root));

    io.bind_status = 0;
    assert_eq!(space.destroy_checked(&mut io, &plan), Ok(()));
    assert!(io.released.contains(&root));
}

#[test]
fn checked_destroy_waits_after_an_unchecked_unbind_clears_the_claim() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    });
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
    let root = space.root().unwrap();

    unbind(&mut io).unwrap();
    space.unbound();
    io.bind_status = BAR1_BIND_BUSY;
    io.bind_timeout = bar2_setup::TIMEOUT;
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert!(!io.released.contains(&root));

    io.bind_status = 0;
    assert_eq!(space.destroy_checked(&mut io, &plan), Ok(()));
    assert!(io.released.contains(&root));
}

#[test]
fn checked_init_requires_bar1_enable_and_instance_readback() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    };
    let expected = bind_word(inputs.instance_block);
    for (readback, error) in [
        (Ok(expected & !BAR1_BLOCK_ENABLE), INVALID_STATE),
        (Ok(expected ^ 1), INVALID_STATE),
        (Ok(0xbadf_1230), INVALID_STATE),
        (Ok(u32::MAX), INVALID_STATE),
        (Err(NvStatus::INVALID_ARGUMENT), NvStatus::INVALID_ARGUMENT),
    ] {
        let mut io = Recorder::new(heap);
        io.bar1_block_read = Some(readback);
        let mut space = Space::new(inputs);
        space.instance_block_zero_checked(&mut io, &plan).unwrap();
        assert_eq!(space.init_checked(&mut io, &plan), Err(error));
        let root = space.root().unwrap();
        assert!(space.is_bound());
        assert!(!io.released.contains(&root));
        assert_eq!(
            space.init_checked(&mut io, &plan),
            Err(NvStatus::INVALID_ARGUMENT)
        );

        space.destroy_checked(&mut io, &plan).unwrap();
        assert!(io.released.contains(&root));
        assert!(!space.is_bound());
        assert_eq!(io.heap.free_ranges(), heap.free_ranges());
    }
}

#[test]
fn checked_init_retries_only_unfinished_cleanup_of_an_unpublished_level() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };
    let invalid_offset = 0x8000_0000;
    let invalid_slot = (invalid_offset, PAGE as u32);

    for (release_fails, drop_fails) in [(true, false), (false, true), (true, true)] {
        let retries = usize::from(drop_fails);
        let mut io = Recorder::new(heap);
        let mut space = Space::new(inputs);
        io.next_bar2 = invalid_offset;
        io.fail_release_level = release_fails;
        io.fail_bar2_drop_offset = drop_fails.then_some(invalid_offset);
        assert!(space.init_checked(&mut io, &plan).is_err());
        assert_eq!(io.released.len(), usize::from(!release_fails));
        assert_eq!(io.bar2_drops, [invalid_slot]);
        assert!(io.bar0.is_empty());
        assert_eq!(io.bar2_copy_calls, 0);

        assert!(space.init_checked(&mut io, &plan).is_err());
        assert_eq!(io.levels.len(), 1);
        assert_eq!(io.released.len(), usize::from(!release_fails));
        assert_eq!(io.bar2_drops, [invalid_slot; 2][..1 + retries]);
        assert!(io.bar0.is_empty());

        io.fail_release_level = false;
        io.fail_bar2_drop_offset = None;
        space
            .release_failed_init_levels_after_bar2_retirement(&mut io)
            .unwrap();
        assert_eq!(io.released, io.levels);
        assert_eq!(io.bar2_drops, [invalid_slot; 3][..1 + 2 * retries]);
        assert!(io.bar0.is_empty());
        assert_eq!(io.heap.free_ranges(), heap.free_ranges());
    }
}

#[test]
fn checked_init_retains_root_when_second_level_placement_stalls() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero_checked(&mut io, &plan).unwrap();
    let root_slot = io.next_bar2;
    io.stall_on_invalidate = Some(io.invalidate_commands + 1);
    assert_eq!(space.init_checked(&mut io, &plan), Err(bar2_setup::TIMEOUT));
    let (root, second) = (io.levels[0], io.levels[1]);
    assert_eq!(space.root(), Some(root));
    assert!(io.released.is_empty());

    io.mmu_control = 0x1_0000;
    assert_eq!(space.init_checked(&mut io, &plan), Err(bar2_setup::TIMEOUT));
    assert!(io.released.is_empty());
    assert!(io.bar2_drops.is_empty());

    io.mmu_control = 0x20_8001;
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
    assert_eq!(io.released, [second, root]);
    assert_eq!(
        io.bar2_drops,
        [
            (root_slot + PAGE as u32, PAGE as u32),
            (root_slot, PAGE as u32)
        ]
    );
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(io.heap.free_ranges(), heap.free_ranges());
}

#[test]
fn mailbox_invalidate_timeout_requires_checked_destroy() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero_checked(&mut io, &plan).unwrap();
    io.stall_on_invalidate = Some(io.invalidate_commands + 4);
    assert_eq!(space.init_checked(&mut io, &plan), Err(bar2_setup::TIMEOUT));
    assert!(space.needs_destroy());
    assert_eq!(
        space.destroy(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(io.released.is_empty());
    io.mmu_control = 0x20_8001;
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(io.heap.free_ranges(), heap.free_ranges());
}

#[test]
fn checked_destroy_validates_bar1_block_before_disabling() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    });
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
    let root = space.root().unwrap();

    for invalid in [0xbad0_0000, 0xbadf_1230, u32::MAX] {
        io.bar0.clear();
        io.bar1_block_read = Some(Ok(invalid));
        assert_eq!(space.destroy_checked(&mut io, &plan), Err(INVALID_STATE));
        assert!(!io.bar0.iter().any(|event| event.starts_with("W 1704 ")));
        assert!(space.is_bound());
        assert!(!io.released.contains(&root));
    }

    io.bar0.clear();
    io.bar1_block_read = Some(Ok(0xf123_4567));
    assert_eq!(space.destroy_checked(&mut io, &plan), Ok(()));
    assert!(io.bar0.iter().any(|event| event == "W 1704 41234567"));
    assert!(io.released.contains(&root));
}

#[test]
fn stock_init_uses_bind_busy_bits_for_pri_status() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    });
    io.bind_status = 0xbad0_0000;
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert!(space.is_bound());
    space.destroy(&mut io, &plan).unwrap();
    unbind(&mut io).unwrap();
}

#[test]
fn checked_bind_and_destroy_reject_pri_status_and_keep_the_root() {
    use crate::rmapi::status::INVALID_STATE;

    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: false,
    };
    for invalid in [0xbad0_0000, 0xbadf_1230, u32::MAX] {
        let mut io = Recorder::new(heap);
        let mut space = Space::new(inputs);
        space.instance_block_zero_checked(&mut io, &plan).unwrap();
        io.bind_status = invalid;
        assert_eq!(space.init_checked(&mut io, &plan), Err(INVALID_STATE));
        let root = space.root().unwrap();
        assert!(space.is_bound());

        assert_eq!(space.destroy_checked(&mut io, &plan), Err(INVALID_STATE));
        assert_eq!(space.root(), Some(root));
        assert!(space.is_bound());
        assert!(!io.released.contains(&root));

        io.bind_status = 0xc;
        assert_eq!(space.destroy_checked(&mut io, &plan), Ok(()));
        assert_eq!(space.root(), None);
        assert!(!space.is_bound());
        assert_eq!(io.heap.free_ranges(), heap.free_ranges());
    }
}

#[test]
fn init_checked_preserves_root_and_binding_on_bind_timeout_while_stock_init_destroys() {
    struct BindTimeoutIo {
        inner: Recorder,
        bound: bool,
        busy: bool,
    }
    impl bar2_setup::Io for BindTimeoutIo {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            match offset {
                BIND_STATUS => Ok(if self.busy { 3 } else { 0 }),
                BAR1_BLOCK => Ok(if self.bound { 0x8000_0100 } else { 0x100 }),
                _ => self.inner.read32(offset),
            }
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            if offset == BAR1_BLOCK {
                self.bound = value & 0x8000_0000 != 0;
            }
            self.inner.write32(offset, value)
        }
        fn bar2_read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.inner.bar2_read32(offset)
        }
        fn bar2_write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.inner.bar2_write32(offset, value)
        }
        fn write_combine_flush(&mut self) {
            self.inner.write_combine_flush();
        }
        fn timeout_start(&mut self, wait: Wait) {
            self.inner.timeout_start(wait);
        }
        fn timeout_check(&mut self, wait: Wait) -> NvStatus {
            self.inner.timeout_check(wait)
        }
        fn l2_invalidate_evict(&mut self, flags: u32) -> Result<(), NvStatus> {
            self.inner.l2_invalidate_evict(flags)
        }
    }
    impl Io for BindTimeoutIo {
        fn bar2_copy_to(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvStatus> {
            self.inner.bar2_copy_to(offset, bytes)
        }
        fn bar2_fill(&mut self, offset: u32, value: u8, bytes: u32) -> Result<(), NvStatus> {
            self.inner.bar2_fill(offset, value, bytes)
        }
        fn bar2_write64(&mut self, offset: u32, value: u64) -> Result<(), NvStatus> {
            self.inner.bar2_write64(offset, value)
        }
        fn allocate_level(
            &mut self,
            request: LevelRequest,
        ) -> Result<Result<u64, NvStatus>, NvStatus> {
            self.inner.allocate_level(request)
        }
        fn release_level(&mut self, address: u64) -> Result<(), NvStatus> {
            self.inner.release_level(address)
        }
        fn bar2_place(&mut self, address: u64, bytes: u32) -> Result<u32, NvStatus> {
            self.inner.bar2_place(address, bytes)
        }
        fn bar2_drop(&mut self, offset: u32, bytes: u32) -> Result<(), NvStatus> {
            self.inner.bar2_drop(offset, bytes)
        }
        fn bind_timeout_start(&mut self) {}
        fn bind_timeout_check(&mut self) -> NvStatus {
            bar2_setup::TIMEOUT
        }
    }

    let plan = v100_plan();
    let (_, untouched) = heap_at_post_load();
    let inputs = Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    };

    // Stock `init` keeps its parity behavior: calls stock `destroy` and clears `root` even if
    // the invalidate queue is stalled.
    let mut stock_io = BindTimeoutIo {
        inner: Recorder::new(untouched),
        bound: false,
        busy: true,
    };
    stock_io.inner.mmu_control = 0x1_0000;
    let mut stock_space = Space::new(inputs);
    stock_space
        .instance_block_zero(&mut stock_io, &plan)
        .unwrap();
    assert_eq!(
        stock_space.init(&mut stock_io, &plan),
        Ok(bar2_setup::TIMEOUT)
    );
    assert_eq!(stock_space.root(), None);
    assert_eq!(stock_io.inner.heap.free_ranges(), untouched.free_ranges());

    // Checked `init_checked` returns timeout on invalidate queue stall or bind timeout while
    // preserving root & binding so checked teardown can retry and confirm invalidation.
    let mut checked_io = BindTimeoutIo {
        inner: Recorder::new(untouched),
        bound: false,
        busy: true,
    };
    checked_io.inner.mmu_control = 0x20_8001;
    let mut checked_space = Space::new(inputs);
    checked_space
        .instance_block_zero(&mut checked_io, &plan)
        .unwrap();
    assert_eq!(
        checked_space.init_checked(&mut checked_io, &plan),
        Ok(bar2_setup::TIMEOUT)
    );
    assert!(checked_space.root().is_some());
    assert!(checked_space.is_bound());
    assert!(checked_io.bound);
    assert_eq!(
        checked_space.init_checked(&mut checked_io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        checked_space.map(
            &mut checked_io,
            &plan,
            Mapping {
                address: 0,
                bytes: SLOT,
                page: PageSize::Huge,
                downward: false,
                read_only: false,
            },
        ),
        Err(NvStatus::NOT_SUPPORTED)
    );
    let root = checked_space.root();
    checked_io.inner.mmu_control = 0x8000;
    assert_eq!(
        checked_space.destroy(&mut checked_io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        checked_space.destroy_checked(&mut checked_io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(checked_space.root(), root);
    assert!(checked_io.inner.released.is_empty());

    checked_io.inner.mmu_control = 0x20_8001;
    checked_io.inner.bar0.clear();
    assert_eq!(
        checked_space.destroy_checked(&mut checked_io, &plan),
        Err(bar2_setup::TIMEOUT)
    );
    assert_eq!(checked_space.root(), root);
    assert!(!checked_io.inner.released.contains(&root.unwrap()));
    assert!(!checked_io.bound);
    checked_io.busy = false;
    assert_eq!(
        checked_space.destroy_checked(&mut checked_io, &plan),
        Ok(())
    );
    assert!(checked_io
        .inner
        .bar0
        .iter()
        .any(|event| event == "W 100cbc 800000c5"));
    assert!(!checked_io.bound);
    assert_eq!(checked_space.root(), None);
    assert!(!checked_space.is_bound());
    assert_eq!(checked_io.inner.heap.free_ranges(), untouched.free_ranges());

    // Confirmed `init_checked` preserves the fast path and permits `map`.
    let mut ok_io = Recorder::new(untouched);
    let mut ok_space = Space::new(inputs);
    ok_space.instance_block_zero(&mut ok_io, &plan).unwrap();
    assert_eq!(ok_space.init_checked(&mut ok_io, &plan), Ok(NvStatus::OK));
    let levels_after_init = ok_io.levels.len();
    assert_eq!(ok_space.init_checked(&mut ok_io, &plan), Ok(NvStatus::OK));
    assert_eq!(ok_io.levels.len(), levels_after_init);
    assert!(ok_space
        .map(
            &mut ok_io,
            &plan,
            Mapping {
                address: 0,
                bytes: SLOT,
                page: PageSize::Huge,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .is_ok());
    ok_space.destroy_checked(&mut ok_io, &plan).unwrap();
    assert_eq!(ok_io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn stock_bar1_bind_does_not_satisfy_checked_initialization() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 256 << 20,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero(&mut io, &plan).unwrap();
    io.mmu_control = 0x1_0000;
    assert_eq!(space.init(&mut io, &plan), Ok(NvStatus::OK));
    assert_eq!(
        space.init_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );

    io.mmu_control = 0x20_8001;
    space.destroy_checked(&mut io, &plan).unwrap();
    unbind(&mut io).unwrap();
    space.unbound();
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
    let writes = (io.bar0.len(), io.bar2.len(), io.levels.len());
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));
    assert_eq!((io.bar0.len(), io.bar2.len(), io.levels.len()), writes);
}

#[test]
fn incomplete_directory_after_sparse_suffix_failure_is_not_reused_and_tears_down() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let mut space = Space::new(Inputs {
        aperture: 1 << 30,
        instance_block: plan.bar1_instance_block(),
        mailbox: true,
    });
    space.instance_block_zero(&mut io, &plan).unwrap();
    assert_eq!(space.init_checked(&mut io, &plan), Ok(NvStatus::OK));

    let prefix_slots = SLOTS - 2;
    io.fail_bar2_copy_at = Some(io.bar2_copy_calls + 2 + prefix_slots);
    let request = Mapping {
        address: 0,
        bytes: SLOT,
        page: PageSize::Huge,
        downward: true,
        read_only: false,
    };
    assert_eq!(
        space.map(&mut io, &plan, request),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    let dir_idx = space
        .directory_at(1)
        .expect("directory preserved for teardown");
    assert!(!space.directories[dir_idx].reusable);

    io.fail_bar2_copy_at = None;
    io.bar2.clear();
    assert_eq!(
        space.map(
            &mut io,
            &plan,
            Mapping {
                bytes: 2 * SLOT,
                ..request
            }
        ),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(
        io.bar2.is_empty(),
        "incomplete directory must not be reused: {:?}",
        io.bar2
    );

    space.destroy_checked(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn checked_teardown_latch_blocks_stock_destroy_after_parent_write_failure_post_mailbox_commit() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);

    // Let the mailbox commit succeed, then fail the directory's parent pointer clear.
    io.fail_bar2_fill_at = Some(io.bar2_fill_calls + 1);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    io.fail_bar2_fill_at = None;
    assert_eq!(
        space.destroy(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert!(space.root().is_some());

    space.destroy_checked(&mut io, &plan).unwrap();
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn destroy_directories_skips_slot_scan_and_bar2_writes_when_already_released() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let dir = space.directories[0].level;
    let lowest = space.upper[2];

    io.released.clear();
    io.bar2_drops.clear();
    io.fail_bar2_drop_at = Some(io.bar2_drop_calls);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.released, [dir.address]);
    assert!(space.directories[0].present && space.directories[0].released);

    io.bar2.clear();
    io.released.clear();
    io.bar2_drops.clear();
    io.fail_bar2_drop_at = None;
    space.destroy_checked(&mut io, &plan).unwrap();

    // Retry must go straight to `bar2_drop(dir.bar2)` without scanning slots or touching `dir.bar2`
    // or rewriting `lowest.bar2` for the already-released directory.
    assert!(
        !io.bar2
            .iter()
            .any(|op| op.starts_with(&format!("Z {:x} ", dir.bar2))),
        "released directory must not be zero-filled through BAR2 on retry: {:?}",
        io.bar2
    );
    assert!(
        !io.bar2
            .iter()
            .any(|op| op.starts_with(&format!("Z {:x} ", lowest.bar2))),
        "released directory must not re-clear parent slot in lowest.bar2 on retry: {:?}",
        io.bar2
    );
    assert_eq!(io.bar2_drops[0], (dir.bar2, PAGE as u32));
    assert!(!io.released.contains(&dir.address));
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn destroy_checked_records_upper_and_root_releases_before_retryable_bar2_drop() {
    let plan = v100_plan();
    let (_, heap) = heap_at_post_load();
    let mut io = Recorder::new(heap);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let dir_addr = space.directories[0].level.address;
    let upper2 = space.upper[2];
    let upper1 = space.upper[1];
    let upper0 = space.upper[0];

    io.released.clear();
    io.bar2_drops.clear();

    // 1) Directory drops cleanly; fail on `upper[2]`'s `bar2_drop` after `release_level(upper[2])`.
    io.fail_bar2_drop_at = Some(io.bar2_drop_calls + 1);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.released, [dir_addr, upper2.address]);
    assert_eq!(space.root(), Some(upper0.address));

    // 2) Retry `upper[2]` drop (no duplicate `release_level` and no re-running `destroy_directories`);
    //    then fail on `upper[1]`'s `bar2_drop` after `release_level(upper[1])`.
    io.bar2.clear();
    io.fail_bar2_drop_at = Some(io.bar2_drop_calls + 1);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(io.released, [dir_addr, upper2.address, upper1.address]);
    assert_eq!(space.root(), Some(upper0.address));
    assert!(
        !io.bar2
            .iter()
            .any(|op| op.starts_with(&format!("Z {:x} ", upper2.bar2))),
        "released upper[2] must not be accessed by destroy_directories on retry: {:?}",
        io.bar2
    );

    // 3) Retry `upper[1]` drop, then fail on root `upper[0]`'s `bar2_drop` after `release_level(upper[0])`.
    io.fail_bar2_drop_at = Some(io.bar2_drop_calls + 1);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(
        io.released,
        [dir_addr, upper2.address, upper1.address, upper0.address]
    );
    assert_eq!(space.root(), None);

    // 4) Final retry drops root cleanly without releasing `upper[0]` a second time.
    io.fail_bar2_drop_at = None;
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(
        io.released,
        [dir_addr, upper2.address, upper1.address, upper0.address]
    );
    assert_eq!(space.root(), None);
    let (_, untouched) = heap_at_post_load();
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}

#[test]
fn checked_teardown_keeps_ownership_until_piece_bar2_drop_succeeds() {
    let plan = v100_plan();
    let (_, untouched) = heap_at_post_load();
    let mut io = Recorder::new(untouched);
    let (mut space, _) = huge_space_fixture(&mut io, &plan);
    let va = space
        .map(
            &mut io,
            &plan,
            Mapping {
                address: 0,
                bytes: GROUP,
                page: PageSize::Big,
                downward: false,
                read_only: false,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(space.unmap_checked(&mut io, &plan, va), Ok(NvStatus::OK));
    assert_ne!(space.pieces.mapped, 0);
    let piece = space.pieces.mapped.trailing_zeros() as usize;
    let offset = space.pieces.bar2[piece];
    io.fail_bar2_drop_offset = Some(offset);
    assert_eq!(
        space.destroy_checked(&mut io, &plan),
        Err(NvStatus::INVALID_ARGUMENT)
    );
    assert_eq!(space.root(), None);
    assert!(space.needs_destroy());
    assert_eq!(io.bar2_drops.last(), Some(&(offset, PAGE as u32)));

    io.fail_bar2_drop_offset = None;
    io.bar2_drops.clear();
    space.destroy_checked(&mut io, &plan).unwrap();
    assert_eq!(io.bar2_drops, [(offset, PAGE as u32)]);
    assert!(!space.needs_destroy());
    assert_eq!(io.heap.free_ranges(), untouched.free_ranges());
}
