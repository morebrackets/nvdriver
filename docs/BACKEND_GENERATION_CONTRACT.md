# Internal backend generation admission contract (RFC foundation)

This allocation-free `nv_rs_core::backend_generation` module is an internal
engineering foundation, not a supported live-upgrade feature. It does not
change any production dispatch path or add an ioctl, module switch, sysfs
control, firmware protocol or hardware operation.

## Source boundaries

Audit base: `980e54540fb93b260509f80df221a3d3898c59bd`.

- `kernel-open/nvidia/rmapi_node.c`: existing RMAPI file operations own the
  module and opened-file context, including associated control-file references.
  Keep those lifetimes and the mapping ledger in a persistent frontend.
  Existing GPU-node generation checks protect against minor reuse; the new
  generation counter must remain separate.
- `kernel-open/nvidia/uvm_node.c` and `src/nvidia/kernel/uvm_node.rs`: file,
  ioctl, mmap, VMA-close and release callbacks can outlive submissions.
  Resource ownership must survive any later implementation replacement.
- `kernel-open/nvidia-drm/nvidia_rs_drm.c`: DRM/GEM file operations, GEM
  free/mmap callbacks, PRIME and syncobj objects require stable lifetime.
  A DRM descriptor or session observation is not proof of DRM mastership.

## Contract and invariants

An exact internal ABI revision and required feature bits are checked before
closing admission. The packed atomic word holds a frontend-local epoch,
closed-admission bit and outstanding logical holds. AcqRel read-modify-write
operations serialize closure and admission. A successful admitted operation
owns a unique non-cloneable lease. Deferred work transfers that count to a
completion token without a release/admission gap; losing a completion does
not release the hold. The adapter must establish actual completion before
calling the logical completion API.

Only one transition authority can close an epoch. Commit requires the closed
epoch to have zero holds and advances the epoch without wrap. Abort reopens
the original epoch while preserving all holds; abandoning the transition
leaves the gate closed. Exhaustion and incompatibility fail closed.

This counts logical holds, **not hardware quiescence**. It does not pin
backend code or own backend pointers. The eventual Linux adapter must cover
all entry points, callbacks, mappings, IRQs and deferred work, keep real
module/object references alive, and publish a verified immutable generation
binding before reopening admission. A snapshot is not an admission permit.
Abort is valid only if the active external binding has not changed.

The tests exercise competing transitions, deferred cross-thread completion,
retirement, non-wrapping counters, publication visibility and repeated
concurrent admission. They are not a formal memory model proof or a real
kernel unload/reload demonstration. No stock RM/UVM or HAL protocol is
changed; this is new internal infrastructure rather than a reverse-engineered
stock behaviour claim.

## Next integration gate

Introduce a narrow, source-reviewed Linux adapter owning the generation
binding and real backend references. Qualify all affected callbacks and
retirement paths with offline module checks and a disposable guest before
any production routing is considered. Physical GPU state migration and
display continuity require independent dedicated hardware qualification.
