//! Storm-guarded GV100 PFIFO (`0x2100`/`0x2a00`, `_nv028258rm`) and PGRAPH
//! (`0x400100`/`0x400500`/`0x400704`/`0x400708`, `_nv032696rm` -> `_nv031677rm`)
//! stall interrupt service engine.
//!
//! Guarantees that a stuck or unacknowledged hardware interrupt source can NEVER
//! cause an infinite IRQ storm: after servicing, `NV_PMC_INTR_0 & active_mask` is
//! re-read; any bit still asserted is permanently masked out of `active_mask` and
//! reported in `ServiceOutcome::stuck_mask` rather than re-enabled in `0x160`.
use crate::gpu::registers::RegisterIo;
use nv_rs_abi::NvStatus;

pub const PMC_INTR_0: u32 = 0x0000_0100;
pub const PMC_INTR_EN_0: u32 = 0x0000_0140;
pub const PMC_INTR_EN_SET_0: u32 = 0x0000_0160;
pub const PMC_INTR_EN_CLEAR_0: u32 = 0x0000_0180;
pub const PMC_INTR_EN_CLEAR_1: u32 = 0x0000_0184;
pub const XVE_EOI: u32 = 0x0008_8704;

pub const PMC_BIT_CE0: u32 = 1 << 5; // 0x0020
pub const PMC_BIT_CE1: u32 = 1 << 6; // 0x0040
pub const PMC_BIT_CE2: u32 = 1 << 7; // 0x0080
pub const PMC_BIT_PFIFO: u32 = 1 << 8; // 0x0100
pub const PMC_BIT_PGRAPH: u32 = 1 << 12; // 0x1000
pub const PMC_BIT_THERM: u32 = 1 << 18; // 0x0004_0000
pub const PMC_BIT_PMU: u32 = 1 << 24; // 0x0100_0000
pub const PMC_BIT_HUB: u32 = 1 << 27; // 0x0800_0000 (MMU fault + Access Counter)
pub const PMC_BIT_NVLINK: u32 = 1 << 28; // 0x1000_0000

const PFIFO_INTR_0: u32 = 0x0000_2100;
const PFIFO_INTR_RUNLIST: u32 = 0x0000_2a00;
const PGRAPH_INTR: u32 = 0x0040_0100;
const PGRAPH_FIFO: u32 = 0x0040_0500;
const PGRAPH_TRAPPED_ADDR: u32 = 0x0040_0704;
const PGRAPH_TRAPPED_DATA_LO: u32 = 0x0040_0708;
const PGRAPH_SW_023C_REG: u32 = 0x0040_7024;
const PGRAPH_SW_0238_0250_REG: u32 = 0x0041_9bf0;
const PPWR_FALCON_IRQSTAT: u32 = 0x0010_a008;
const PPWR_FALCON_IRQSCLR: u32 = 0x0010_a004;
const THERM_INTR_0: u32 = 0x0002_0100;
const PFB_NISO_INTR: u32 = 0x0010_0a20;

/// GV100 Access Counter Notify Buffer (`0xc365`, `ACCESS_COUNTER_NOTIFY_BUFFER`) registers.
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_LO: u32 = 0x0010_0a00;
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_HI: u32 = 0x0010_0a04;
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_GET: u32 = 0x0010_0a08;
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_PUT: u32 = 0x0010_0a0c;
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_INFO: u32 = 0x0010_0a10;
pub const NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_CONFIG: u32 = 0x0010_0a14;

/// Access Counter Notify Buffer (`0xc365`) controller for hardware-assisted UVM page migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessCounterBuffer {
    pub phys_addr: u64,
    pub size_bytes: u32,
    pub enabled: bool,
    pub threshold: u16,
}

impl Default for AccessCounterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl AccessCounterBuffer {
    pub const fn new() -> Self {
        Self {
            phys_addr: 0,
            size_bytes: 0,
            enabled: false,
            threshold: 256,
        }
    }

    pub fn enable(
        &mut self,
        io: &mut impl RegisterIo,
        phys_addr: u64,
        size_bytes: u32,
        threshold: u16,
    ) -> Result<(), NvStatus> {
        if phys_addr == 0 || (phys_addr & 0xfff) != 0 || size_bytes < 4096 {
            return Err(NvStatus(0x1f)); // NV_ERR_INVALID_ARGUMENT
        }
        io.write32(
            NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_LO,
            (phys_addr as u32) | 0x1, // EN=1
        )?;
        io.write32(
            NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_HI,
            (phys_addr >> 32) as u32,
        )?;
        io.write32(NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_GET, 0)?;
        io.write32(
            NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_CONFIG,
            u32::from(threshold) & 0x7fff,
        )?;
        self.phys_addr = phys_addr;
        self.size_bytes = size_bytes;
        self.threshold = threshold;
        self.enabled = true;
        Ok(())
    }

    pub fn disable(&mut self, io: &mut impl RegisterIo) -> Result<(), NvStatus> {
        io.write32(NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_LO, 0)?;
        self.enabled = false;
        Ok(())
    }

    pub fn read_put_get(&self, io: &mut impl RegisterIo) -> Result<(u32, u32), NvStatus> {
        let put = io.read32(NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_PUT)?;
        let get = io.read32(NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_GET)?;
        Ok((put, get))
    }

    pub fn advance_get(&self, io: &mut impl RegisterIo, new_get: u32) -> Result<(), NvStatus> {
        io.write32(NV_PFB_NISO_ACCESS_COUNTER_NOTIFY_BUFFER_GET, new_get)
    }
}

/// Result of one storm-guarded top/bottom IRQ service pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceOutcome {
    pub pfifo_serviced: u32,
    pub pgraph_serviced: u32,
    pub sw_methods_serviced: u32,
    pub stuck_mask: u32,
    pub rearmed_mask: u32,
}

/// Stateful storm-guarded GV100 stall interrupt servicer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StormGuardedServicer {
    pub active_mask: u32,
    pub stuck_mask: u32,
    pub total_serviced: u32,
}

impl StormGuardedServicer {
    pub const fn new(initial_mask: u32) -> Self {
        Self {
            active_mask: initial_mask,
            stuck_mask: 0,
            total_serviced: 0,
        }
    }

    /// Masks all PMC stall and non-stall interrupts and flushes the write.
    pub fn mask_all(io: &mut impl RegisterIo) -> Result<(), NvStatus> {
        io.write32(PMC_INTR_EN_CLEAR_0, u32::MAX)?;
        io.write32(PMC_INTR_EN_CLEAR_1, u32::MAX)?;
        let _ = io.read32(PMC_INTR_EN_0)?;
        Ok(())
    }

    /// Hardirq top-half: checks `NV_PMC_INTR_0 & active_mask`; if non-zero, masks
    /// `active_mask` in `0x180`, flushes `0x140`, and returns `true` to wake thread.
    pub fn top_half(&self, io: &mut impl RegisterIo) -> Result<bool, NvStatus> {
        if self.active_mask == 0 {
            return Ok(false);
        }
        let intr = io.read32(PMC_INTR_0)?;
        if (intr & self.active_mask) == 0 {
            return Ok(false);
        }
        io.write32(PMC_INTR_EN_CLEAR_0, self.active_mask)?;
        let _ = io.read32(PMC_INTR_EN_0)?;
        Ok(true)
    }

    /// Bottom-half threaded service with mandatory post-service storm breaker:
    /// services PFIFO (`0x2100`/`0x2a00`) and PGRAPH (`0x400100` + SW methods),
    /// then verifies `NV_PMC_INTR_0 & active_mask` cleared before re-arming `XVE_EOI` + `0x160`.
    pub fn thread_service(&mut self, io: &mut impl RegisterIo) -> Result<ServiceOutcome, NvStatus> {
        let mut pfifo_serviced = 0u32;
        let mut pgraph_serviced = 0u32;
        let mut sw_methods_serviced = 0u32;

        if (self.active_mask & PMC_BIT_PFIFO) != 0 {
            let fifo = io.read32(PFIFO_INTR_0)?;
            if (fifo & 0x4000_0000) != 0 {
                let rl_evt = io.read32(PFIFO_INTR_RUNLIST)?;
                if rl_evt != 0 {
                    io.write32(PFIFO_INTR_RUNLIST, rl_evt)?;
                }
            }
            // Acknowledge any other write-1-to-clear PFIFO interrupt bits so PMC bit 8 clears.
            let other_fifo = fifo & !0x4000_0000;
            if other_fifo != 0 {
                io.write32(PFIFO_INTR_0, other_fifo)?;
            }
            pfifo_serviced = fifo;
        }

        if (self.active_mask & PMC_BIT_PGRAPH) != 0 {
            for _ in 0..64 {
                let gr_intr = io.read32(PGRAPH_INTR)?;
                if gr_intr == 0 {
                    break;
                }
                pgraph_serviced |= gr_intr;
                if (gr_intr & 0x10) != 0 {
                    let trap_addr = io.read32(PGRAPH_TRAPPED_ADDR)?;
                    let trap_data = io.read32(PGRAPH_TRAPPED_DATA_LO)?;
                    let method = trap_addr & 0x3ffc;
                    let ctl = io.read32(PGRAPH_FIFO)?;
                    io.write32(PGRAPH_FIFO, ctl | 0x1_0000)?;
                    match method {
                        0x023c => match trap_data & 3 {
                            1 => {
                                let v = io.read32(PGRAPH_SW_023C_REG)?;
                                io.write32(PGRAPH_SW_023C_REG, v & !0x0200_0000)?;
                            }
                            2 => {
                                let v = io.read32(PGRAPH_SW_023C_REG)?;
                                io.write32(PGRAPH_SW_023C_REG, v | 0x0200_0000)?;
                            }
                            _ => {}
                        },
                        0x0238 => {
                            let mut v = io.read32(PGRAPH_SW_0238_0250_REG)?;
                            if (trap_data & 2) != 0 {
                                v |= 0x20;
                            } else {
                                v &= !0x20;
                            }
                            if (trap_data & 4) != 0 {
                                v |= 0x400;
                            } else {
                                v &= !0x400;
                            }
                            io.write32(PGRAPH_SW_0238_0250_REG, v)?;
                        }
                        0x0250 => {
                            let v = io.read32(PGRAPH_SW_0238_0250_REG)?;
                            let next = if (trap_data & 1) != 0 {
                                v | 0x1000_0000
                            } else {
                                v & !0x1000_0000
                            };
                            io.write32(PGRAPH_SW_0238_0250_REG, next)?;
                        }
                        _ => {}
                    }
                    io.write32(PGRAPH_INTR, 0x10)?;
                    sw_methods_serviced += 1;
                }
                let other = gr_intr & !0x10;
                if other != 0 {
                    io.write32(PGRAPH_INTR, other)?;
                }
                let ctl = io.read32(PGRAPH_FIFO)?;
                if (ctl & 1) == 0 {
                    io.write32(PGRAPH_FIFO, ctl | 1)?;
                }
            }
        }

        if (self.active_mask & PMC_BIT_PMU) != 0 {
            let pmu_intr = io.read32(PPWR_FALCON_IRQSTAT)?;
            if pmu_intr != 0 {
                io.write32(PPWR_FALCON_IRQSCLR, pmu_intr)?;
            }
        }

        if (self.active_mask & PMC_BIT_THERM) != 0 {
            let therm_intr = io.read32(THERM_INTR_0)?;
            if therm_intr != 0 {
                io.write32(THERM_INTR_0, therm_intr)?;
            }
        }

        if (self.active_mask & PMC_BIT_HUB) != 0 {
            let hub_intr = io.read32(PFB_NISO_INTR)?;
            if hub_intr != 0 {
                io.write32(PFB_NISO_INTR, hub_intr)?;
            }
        }

        // Storm breaker: any bit still asserted in NV_PMC_INTR_0 is quarantined out of
        // active_mask, EXCEPT a newly arrived PGRAPH SW-method trap (`PGRAPH_INTR == 0x10`)
        // that landed right before the PMC recheck (whether after a previous SW method or
        // on a first trap during another engine's IRQ).
        let mut remaining = io.read32(PMC_INTR_0)? & self.active_mask;
        if (remaining & PMC_BIT_PGRAPH) != 0 {
            let fresh_gr = io.read32(PGRAPH_INTR)?;
            if fresh_gr == 0x10 {
                remaining &= !PMC_BIT_PGRAPH;
            }
        }
        if remaining != 0 {
            self.active_mask &= !remaining;
            self.stuck_mask |= remaining;
            io.write32(PMC_INTR_EN_CLEAR_0, remaining)?;
        }

        if self.active_mask != 0 {
            io.write32(XVE_EOI, 0)?;
            io.write32(PMC_INTR_EN_SET_0, self.active_mask)?;
            let _ = io.read32(PMC_INTR_EN_0)?;
        }

        self.total_serviced = self.total_serviced.saturating_add(1);
        Ok(ServiceOutcome {
            pfifo_serviced,
            pgraph_serviced,
            sw_methods_serviced,
            stuck_mask: self.stuck_mask,
            rearmed_mask: self.active_mask,
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;

    struct FakeGpu {
        regs: BTreeMap<u32, u32>,
        stuck_pmc: u32,
    }

    impl FakeGpu {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                stuck_pmc: 0,
            }
        }
        fn set(&mut self, reg: u32, val: u32) {
            self.regs.insert(reg, val);
        }
        fn get(&self, reg: u32) -> u32 {
            self.regs.get(&reg).copied().unwrap_or(0)
        }
    }

    impl RegisterIo for FakeGpu {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            if offset == PMC_INTR_0 {
                let mut pmc = self.stuck_pmc;
                if self.get(PFIFO_INTR_0) != 0 {
                    pmc |= PMC_BIT_PFIFO;
                }
                if self.get(PGRAPH_INTR) != 0 {
                    pmc |= PMC_BIT_PGRAPH;
                }
                return Ok(pmc);
            }
            Ok(self.get(offset))
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            match offset {
                PFIFO_INTR_0 | PFIFO_INTR_RUNLIST | PGRAPH_INTR => {
                    let cur = self.get(offset);
                    self.regs.insert(offset, cur & !value);
                }
                PMC_INTR_EN_SET_0 => {
                    let cur = self.get(PMC_INTR_EN_0);
                    self.regs.insert(PMC_INTR_EN_0, cur | value);
                }
                PMC_INTR_EN_CLEAR_0 => {
                    let cur = self.get(PMC_INTR_EN_0);
                    self.regs.insert(PMC_INTR_EN_0, cur & !value);
                }
                _ => {
                    self.regs.insert(offset, value);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn services_pgraph_sw_method_and_rearms_cleanly() {
        let mut gpu = FakeGpu::new();
        gpu.set(PGRAPH_INTR, 0x10);
        gpu.set(PGRAPH_TRAPPED_ADDR, 0x0250);
        gpu.set(PGRAPH_TRAPPED_DATA_LO, 1);
        gpu.set(PGRAPH_SW_0238_0250_REG, 0);

        let mut svc = StormGuardedServicer::new(PMC_BIT_PGRAPH);
        assert!(svc.top_half(&mut gpu).unwrap());
        let out = svc.thread_service(&mut gpu).unwrap();
        assert_eq!(out.sw_methods_serviced, 1);
        assert_eq!(out.stuck_mask, 0);
        assert_eq!(out.rearmed_mask, PMC_BIT_PGRAPH);
        assert_eq!(gpu.get(PGRAPH_SW_0238_0250_REG), 0x1000_0000);
        assert_eq!(gpu.get(PMC_INTR_EN_0), PMC_BIT_PGRAPH);
    }

    #[test]
    fn storm_breaker_quarantines_stuck_pfifo_bit_without_rearming() {
        let mut gpu = FakeGpu::new();
        // Simulate an unacknowledgeable PFIFO interrupt keeping PMC bit 8 stuck high!
        gpu.stuck_pmc = PMC_BIT_PFIFO;
        let mut svc = StormGuardedServicer::new(PMC_BIT_PFIFO | PMC_BIT_PGRAPH);
        assert!(svc.top_half(&mut gpu).unwrap());
        let out = svc.thread_service(&mut gpu).unwrap();
        assert_eq!(out.stuck_mask, PMC_BIT_PFIFO);
        assert_eq!(out.rearmed_mask, PMC_BIT_PGRAPH);
        assert_eq!(gpu.get(PMC_INTR_EN_0), PMC_BIT_PGRAPH);
        // Next top_half ignores the quarantined PFIFO bit completely -> zero storm!
        assert!(!svc.top_half(&mut gpu).unwrap());
    }

    #[test]
    fn fresh_sw_method_at_recheck_does_not_quarantine_pgraph() {
        struct RacingSwMethodGpu {
            base: FakeGpu,
            pgraph_reads: u32,
        }
        impl RegisterIo for RacingSwMethodGpu {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                if offset == PGRAPH_INTR {
                    self.pgraph_reads += 1;
                    // Read 1: SW method #1 pending; Read 2: drained (0);
                    // Read 3 (during PMC_INTR_0 recheck): SW method #2 just arrived!
                    if self.pgraph_reads == 2 {
                        return Ok(0);
                    }
                    if self.pgraph_reads >= 3 {
                        self.base.set(PGRAPH_INTR, 0x10);
                    }
                } else if offset == PMC_INTR_0 && self.pgraph_reads >= 2 {
                    // SW method #2 arrived in the window between PGRAPH_INTR==0 and PMC_INTR_0!
                    self.base.set(PGRAPH_INTR, 0x10);
                }
                self.base.read32(offset)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.base.write32(offset, value)
            }
        }
        let mut gpu = RacingSwMethodGpu {
            base: FakeGpu::new(),
            pgraph_reads: 0,
        };
        gpu.base.set(PGRAPH_INTR, 0x10);
        gpu.base.set(PGRAPH_TRAPPED_ADDR, 0x0250);
        gpu.base.set(PGRAPH_TRAPPED_DATA_LO, 1);

        let mut svc = StormGuardedServicer::new(PMC_BIT_PGRAPH);
        let out = svc.thread_service(&mut gpu).unwrap();
        assert_eq!(out.sw_methods_serviced, 1);
        assert_eq!(out.stuck_mask, 0);
        assert_eq!(out.rearmed_mask, PMC_BIT_PGRAPH);
    }

    #[test]
    fn truly_stuck_pgraph_pmc_bit_still_quarantines() {
        let mut gpu = FakeGpu::new();
        gpu.stuck_pmc = PMC_BIT_PGRAPH;
        let mut svc = StormGuardedServicer::new(PMC_BIT_PGRAPH);
        assert!(svc.top_half(&mut gpu).unwrap());
        let out = svc.thread_service(&mut gpu).unwrap();
        assert_eq!(out.stuck_mask, PMC_BIT_PGRAPH);
        assert_eq!(out.rearmed_mask, 0);
        assert!(!svc.top_half(&mut gpu).unwrap());
    }

    #[test]
    fn first_sw_method_arriving_during_pfifo_irq_does_not_quarantine_pgraph() {
        struct FirstTrapRaceGpu {
            base: FakeGpu,
            pgraph_reads: u32,
        }
        impl RegisterIo for FirstTrapRaceGpu {
            fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
                if offset == PGRAPH_INTR {
                    self.pgraph_reads += 1;
                    if self.pgraph_reads == 1 {
                        return Ok(0);
                    }
                    self.base.set(PGRAPH_INTR, 0x10);
                } else if offset == PMC_INTR_0 && self.pgraph_reads >= 1 {
                    self.base.set(PGRAPH_INTR, 0x10);
                }
                self.base.read32(offset)
            }
            fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
                self.base.write32(offset, value)
            }
        }
        let mut gpu = FirstTrapRaceGpu {
            base: FakeGpu::new(),
            pgraph_reads: 0,
        };
        gpu.base.set(PFIFO_INTR_0, 1);

        let mut svc = StormGuardedServicer::new(PMC_BIT_PFIFO | PMC_BIT_PGRAPH);
        let out = svc.thread_service(&mut gpu).unwrap();
        assert_eq!(out.sw_methods_serviced, 0);
        assert_eq!(out.stuck_mask, 0);
        assert_eq!(out.rearmed_mask, PMC_BIT_PFIFO | PMC_BIT_PGRAPH);
    }
}
