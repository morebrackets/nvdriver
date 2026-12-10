//! Internal, allocation-free admission and generation contract for a future
//! persistent frontend. This is not a live-upgrade entry point.
//!
//! A generation is a frontend-local epoch, not a module address, firmware
//! version, GPU-node generation, or proof of hardware quiescence. The Linux
//! adapter must retain actual backend code/object references and use this
//! gate at *every* path that can execute or queue backend work. In particular,
//! IRQs, callbacks, VM operations, teardown and deferred work cannot bypass it.
//! A separate, serialized publisher must stage/validate backend state and
//! publish its immutable generation binding before committing the epoch.
//! No backend pointer or kernel module lifetime is managed by this module.
use core::sync::atomic::{AtomicU64, Ordering};

// Count and admission phase share the generation's atomic word. Closing
// admission and incrementing the reader count cannot race through a gap.
const CLOSED: u64 = 1 << 31;
const COUNT: u64 = CLOSED - 1;
const SHIFT: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contract {
    /// Internal interface revision. Only exact matches are supported.
    pub revision: u32,
    /// Bits for features that the frontend actually requires.
    pub capabilities: u64,
}

impl Contract {
    const fn supports(self, required: Self) -> bool {
        required.revision != 0
            && self.revision == required.revision
            && self.capabilities & required.capabilities == required.capabilities
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateError {
    Incompatible,
    Closed,
    Busy,
    Exhausted,
    Finished,
}

/// Observational only; callers must acquire a lease to execute work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub epoch: u32,
    pub outstanding: u32,
    pub closed: bool,
}

pub struct GenerationGate {
    word: AtomicU64,
    required: Contract,
}

impl GenerationGate {
    pub fn new(required: Contract, initial: Contract) -> Result<Self, GateError> {
        if !initial.supports(required) {
            return Err(GateError::Incompatible);
        }
        Ok(Self {
            word: AtomicU64::new(1 << SHIFT),
            required,
        })
    }

    pub fn observe(&self) -> Observation {
        let word = self.word.load(Ordering::Acquire);
        Observation {
            epoch: (word >> SHIFT) as u32,
            outstanding: (word & COUNT) as u32,
            closed: word & CLOSED != 0,
        }
    }

    /// Admit one synchronous operation. Retain its lease until all backend
    /// references are gone, or transfer it into a deferred completion.
    pub fn admit(&self) -> Result<Lease<'_>, GateError> {
        let mut word = self.word.load(Ordering::Acquire);
        loop {
            if word & CLOSED != 0 {
                return Err(GateError::Closed);
            }
            if word & COUNT == COUNT {
                return Err(GateError::Exhausted);
            }
            match self.word.compare_exchange_weak(
                word,
                word + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(Lease {
                        gate: self,
                        epoch: (word >> SHIFT) as u32,
                    });
                }
                Err(current) => word = current,
            }
        }
    }

    /// Acquire exclusive transition authority and stop new admission.
    /// Compatibility is a necessary internal ABI check, not authorization.
    pub fn begin(&self, candidate: Contract) -> Result<Drain<'_>, GateError> {
        if !candidate.supports(self.required) {
            return Err(GateError::Incompatible);
        }
        let mut word = self.word.load(Ordering::Acquire);
        loop {
            if word & CLOSED != 0 {
                return Err(GateError::Closed);
            }
            let epoch = (word >> SHIFT) as u32;
            let next = epoch.checked_add(1).ok_or(GateError::Exhausted)?;
            match self.word.compare_exchange_weak(
                word,
                word | CLOSED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(Drain {
                        gate: self,
                        epoch,
                        next,
                        finished: false,
                    });
                }
                Err(current) => word = current,
            }
        }
    }

    fn release(&self) {
        // Only a unique admitted lease or its unique completion can release.
        // Commit requires count zero, so a valid lease cannot cross an epoch.
        // AcqRel RMWs form a synchronization chain to the zero-count reader.
        self.word.fetch_sub(1, Ordering::AcqRel);
    }
}

#[must_use = "hold this lease for the entire backend operation"]
pub struct Lease<'a> {
    gate: &'a GenerationGate,
    epoch: u32,
}

impl<'a> Lease<'a> {
    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Transfer the existing count (no release/re-admission gap). This must
    /// happen before an operation can outlive its synchronous submission.
    pub fn defer(self) -> Completion<'a> {
        let completion = Completion {
            gate: self.gate,
            epoch: self.epoch,
        };
        core::mem::forget(self);
        completion
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.gate.release();
    }
}

/// A pending operation. Losing the token does NOT decrement the count:
/// an unknown completion must keep the gate blocked. An adapter must retain
/// this in its real work ownership ledger and release only on actual drain.
#[must_use = "lost deferred completion deliberately blocks retirement"]
pub struct Completion<'a> {
    gate: &'a GenerationGate,
    epoch: u32,
}

impl Completion<'_> {
    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Record externally established completion. This is a logical accounting
    /// operation, not a GPU fence wait or hardware quiescence proof.
    pub fn complete(self) {
        self.gate.release();
    }
}

/// Sole authority to reopen this drain. Dropping without explicit commit or
/// abort leaves admission closed, never silently reopens an uncertain state.
#[must_use = "abandoned transitions leave admission closed"]
pub struct Drain<'a> {
    gate: &'a GenerationGate,
    epoch: u32,
    next: u32,
    finished: bool,
}

impl Drain<'_> {
    pub const fn old_epoch(&self) -> u32 {
        self.epoch
    }

    pub const fn next_epoch(&self) -> u32 {
        self.next
    }

    /// True only while this authority still owns a closed, zero-count epoch.
    /// New readers cannot enter until this authority reopens the gate.
    pub fn ready(&self) -> bool {
        !self.finished
            && self.gate.word.load(Ordering::Acquire) == (u64::from(self.epoch) << SHIFT | CLOSED)
    }

    /// Publish the next logical epoch only after every admitted hold retires.
    /// External adapters must have independently validated state and
    /// installed the new generation binding before reopening admission.
    pub fn try_commit(&mut self) -> Result<u32, GateError> {
        if self.finished {
            return Err(GateError::Finished);
        }
        let expected = u64::from(self.epoch) << SHIFT | CLOSED;
        let next = u64::from(self.next) << SHIFT;
        self.gate
            .word
            .compare_exchange(expected, next, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| GateError::Busy)?;
        self.finished = true;
        Ok(self.next)
    }

    /// Reopen the original epoch without discarding any outstanding holds.
    /// Allowed only if the external publisher has not changed the active
    /// backend binding. This module never performs external publication.
    pub fn abort(self) -> Result<(), GateError> {
        if self.finished {
            return Err(GateError::Finished);
        }
        self.gate.word.fetch_and(!CLOSED, Ordering::AcqRel);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use self::std::{sync::Barrier, thread};
    use super::*;
    use core::sync::atomic::AtomicU32;

    const REQUIRED: Contract = Contract {
        revision: 1,
        capabilities: 0b011,
    };
    const CANDIDATE: Contract = Contract {
        revision: 1,
        capabilities: 0b111,
    };

    fn gate() -> GenerationGate {
        GenerationGate::new(REQUIRED, REQUIRED).unwrap()
    }

    #[test]
    fn incompatible_contracts_never_close_admission() {
        let g = gate();
        for c in [
            Contract {
                revision: 0,
                capabilities: 7,
            },
            Contract {
                revision: 2,
                capabilities: 7,
            },
            Contract {
                revision: 1,
                capabilities: 1,
            },
        ] {
            assert!(matches!(
                GenerationGate::new(REQUIRED, c),
                Err(GateError::Incompatible)
            ));
            assert!(matches!(g.begin(c), Err(GateError::Incompatible)));
            assert_eq!(g.admit().unwrap().epoch(), 1);
        }
    }

    #[test]
    fn no_retirement_until_readers_and_completions_finish() {
        let g = gate();
        let reader = g.admit().unwrap();
        let pending = g.admit().unwrap().defer();
        assert_eq!(pending.epoch(), 1);
        let mut drain = g.begin(CANDIDATE).unwrap();
        assert_eq!(drain.old_epoch(), 1);
        assert_eq!(drain.next_epoch(), 2);
        assert!(matches!(g.begin(CANDIDATE), Err(GateError::Closed)));
        assert!(matches!(g.admit(), Err(GateError::Closed)));
        assert_eq!(drain.try_commit(), Err(GateError::Busy));
        drop(reader);
        assert!(!drain.ready());
        assert_eq!(drain.try_commit(), Err(GateError::Busy));
        pending.complete();
        assert!(drain.ready());
        assert_eq!(drain.try_commit(), Ok(2));
        assert_eq!(drain.try_commit(), Err(GateError::Finished));
        assert_eq!(drain.abort(), Err(GateError::Finished));
        assert_eq!(g.admit().unwrap().epoch(), 2);
    }

    #[test]
    fn abort_keeps_all_old_holds_and_reopens_original_epoch() {
        let g = gate();
        let p = g.admit().unwrap().defer();
        let d = g.begin(CANDIDATE).unwrap();
        d.abort().unwrap();
        let r = g.admit().unwrap();
        assert_eq!(r.epoch(), 1);
        assert_eq!(g.observe().outstanding, 2);
        drop(r);
        p.complete();
        let mut d = g.begin(CANDIDATE).unwrap();
        assert_eq!(d.try_commit(), Ok(2));
    }

    #[test]
    fn abandoned_completion_or_transition_remains_closed() {
        let g = gate();
        {
            // Losing a completion is intentionally different from dropping a lease.
            let _lost = g.admit().unwrap().defer();
        }
        {
            let mut d = g.begin(CANDIDATE).unwrap();
            assert_eq!(d.try_commit(), Err(GateError::Busy));
        }
        assert!(g.observe().closed);
        assert_eq!(g.observe().outstanding, 1);
        assert!(matches!(g.admit(), Err(GateError::Closed)));
        assert!(matches!(g.begin(CANDIDATE), Err(GateError::Closed)));
    }

    #[test]
    fn abandoned_empty_transition_does_not_reopen() {
        let g = gate();
        {
            let d = g.begin(CANDIDATE).unwrap();
            assert!(d.ready());
        }
        assert!(g.observe().closed);
        assert_eq!(g.observe().outstanding, 0);
        assert!(matches!(g.admit(), Err(GateError::Closed)));
        assert!(matches!(g.begin(CANDIDATE), Err(GateError::Closed)));
    }

    #[test]
    fn deferred_completion_can_retire_on_another_thread() {
        let g = gate();
        let pending = g.admit().unwrap().defer();
        let mut d = g.begin(CANDIDATE).unwrap();
        let completed = AtomicU32::new(0);
        assert_eq!(d.try_commit(), Err(GateError::Busy));
        thread::scope(|s| {
            let result = &completed;
            s.spawn(move || {
                result.store(7, Ordering::Relaxed);
                pending.complete();
            });
            while !d.ready() {
                thread::yield_now();
            }
            assert_eq!(completed.load(Ordering::Relaxed), 7);
            assert_eq!(d.try_commit(), Ok(2));
        });
        assert_eq!(g.observe().outstanding, 0);
    }

    #[test]
    fn count_and_epoch_exhaustion_do_not_wrap() {
        let g = gate();
        g.word.store(1 << SHIFT | COUNT, Ordering::Release);
        assert!(matches!(g.admit(), Err(GateError::Exhausted)));
        assert_eq!(g.observe().outstanding, COUNT as u32);
        g.word
            .store(u64::from(u32::MAX) << SHIFT, Ordering::Release);
        assert!(matches!(g.begin(CANDIDATE), Err(GateError::Exhausted)));
        assert_eq!(g.admit().unwrap().epoch(), u32::MAX);
        assert_eq!(g.observe().epoch, u32::MAX);
    }

    #[test]
    fn concurrent_old_reader_retires_before_next_epoch_admission() {
        let g = gate();
        let entered = Barrier::new(2);
        let release = Barrier::new(2);
        let published = AtomicU32::new(0);
        let finished = AtomicU32::new(0);
        let observer_started = Barrier::new(2);
        thread::scope(|s| {
            // Start this observer before publishing. The gate's acquire,
            // not thread creation after commit, establishes visibility.
            s.spawn(|| {
                observer_started.wait();
                loop {
                    if let Ok(lease) = g.admit()
                        && lease.epoch() == 2
                    {
                        assert_eq!(published.load(Ordering::Relaxed), 2);
                        break;
                    }
                    thread::yield_now();
                }
            });
            observer_started.wait();
            s.spawn(|| {
                let lease = g.admit().unwrap();
                assert_eq!(lease.epoch(), 1);
                entered.wait();
                release.wait();
                finished.store(1, Ordering::Relaxed);
                drop(lease);
            });
            entered.wait();
            let mut d = g.begin(CANDIDATE).unwrap();
            assert_eq!(d.try_commit(), Err(GateError::Busy));
            release.wait();
            while !d.ready() {
                thread::yield_now();
            }
            assert_eq!(finished.load(Ordering::Relaxed), 1);
            published.store(2, Ordering::Relaxed);
            assert_eq!(d.try_commit(), Ok(2));
        });
    }

    #[test]
    fn two_transition_contenders_only_one_wins() {
        let g = gate();
        let ready = Barrier::new(2);
        let attempted = Barrier::new(2);
        let winners = AtomicU32::new(0);
        thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    ready.wait();
                    let result = g.begin(CANDIDATE);
                    if result.is_ok() {
                        winners.fetch_add(1, Ordering::Relaxed);
                    }
                    attempted.wait();
                    if let Ok(mut d) = result {
                        assert_eq!(d.try_commit(), Ok(2));
                    }
                });
            }
        });
        assert_eq!(winners.load(Ordering::Relaxed), 1);
        assert_eq!(g.observe().epoch, 2);
    }

    #[test]
    fn repeated_racing_admission_and_epoch_changes() {
        let g = gate();
        let go = Barrier::new(3);
        thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    go.wait();
                    for _ in 0..2000 {
                        if let Ok(lease) = g.admit() {
                            assert_eq!(g.observe().epoch, lease.epoch());
                            thread::yield_now();
                            assert_eq!(g.observe().epoch, lease.epoch());
                        }
                    }
                });
            }
            go.wait();
            for epoch in 2..=129 {
                let mut d = g.begin(CANDIDATE).unwrap();
                while !d.ready() {
                    thread::yield_now();
                }
                assert_eq!(d.try_commit(), Ok(epoch));
            }
        });
        assert_eq!(
            g.observe(),
            Observation {
                epoch: 129,
                outstanding: 0,
                closed: false
            }
        );
    }
}
