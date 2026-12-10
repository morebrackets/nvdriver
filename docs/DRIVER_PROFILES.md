# Driver profiles (GMCAPI-generation GSP-RM: 615.71.09 and later)

nvdriver is written for two generations of GSP-RM on the GA10x path:

- **580.178.04** (default): the classic queue framing with checksums, `GET_GSP_STATIC_INFO`, the 580 RM API.
- **The GMCAPI generation** (615.71.09 and later): MCTP/NVDM queue elements with register-held counters, GMCAPI
  `GSP_INIT` carrying NVKV system and static info, `EXEC_HS_BINARY`, and the release's own RM API and UVM
  interface.

The GMCAPI procedure is written once (`gpu/gsp_gmc.rs`, `gpu/msgq_gmc.rs`, `gpu/nvkv.rs`, `gpu/class_list_gmc.rs`,
`gpu/fb_heap_gmc.rs`, `rmapi/abi.rs` with `Abi::Gmc`, the kernel's GA10x path). What one release differs in while
that procedure stays the same is a **driver profile** (`src/nvidia/src/profile.rs`, `DriverProfile`).

580.178.04 stays the default. The kernel's GA10x path (`ga10x_gsp=1`) boots the GMCAPI generation on AD10x when
`ga10x_gsp_rm` selects a profile ([Selecting a profile](#selecting-a-profile)).


| Part | Source in the release |
|---|---|
| version, build identity, changelists | `version.mk`, `nvBldVer.h` (open-kernel build: `changelistNumber` 0) |
| firmware names | `nvidia/<release>/gsp_ga10x.bin`, `ucodes_ga10x.bin` |
| layouts: queue parameters, `GSP_ARGUMENTS_CACHED`, GMCAPI limits and errors, `GspLoadExecHsBinaryParams`, RM blocks the kernel side fills (`NV_CHANNEL_ALLOC_PARAMS`, KGR info, device info table, `GR_GET_INFO_V2`) | headers compiled with the tree's own Makefile flags (`tools/gmc_facts.py`) |
| NVKV keys, engine map, GMCAPI command table | `interface/gmcapi/*.h`, `gpu_engine_type.c`, `gmcapi_table.h` (`tools/gmc_keys.py`) |
| RM API tables (methods, NVOC ancestry, resources) | the open-kernel `nv-kernel.o_binary` (`tools/decode_rmapi_tables.py`) |
| CPU-RM class database per AD10x chip | `generated/g_gpu_class_list.c` (`tools/gmc_class_db.py`) |
| UVM routes that differ from 580, removed ioctls | `uvm_ioctl.h`, `uvm.c` |
| RUSD sizes, commands, poll intervals; registry defaults | `cl00de.h`, `ctrl2080*.h`, `nvrm_registry.h`, `nv-reg.h` |
| oracle vectors | NVIDIA's own functions compiled from the tree (`tools/oracle_gmc_*.py`) |

Profiles live side by side: `src/nvidia/src/profile/v<release>.rs` with `v<release>/{tables,class_db,keys}.rs` and
`v<release>/vectors/*.rs`, all generated; `profile/gmc_keys.rs` (the key struct, the union of every profile's keys;
a key a release lacks is a never-matching sentinel) and the `PROFILES` registry in `profile.rs` are generated too.
The extracted facts are kept in `analysis/driver-profiles/<release>/` (JSON), so `generate` needs no source tree.
Where the checkout has no `src/nvidia/src/profile.rs` yet, `add` publishes the extracted facts and leaves the
Rust step out (it says so); `generate` refuses to run there.

## Selecting a profile

Module parameter `ga10x_gsp_rm` (string; it needs `ga10x_gsp=1`, without which the module warns and keeps 580):

- `580` (default): the 580.178.04 path, no profile.
- `<release>`, e.g. `615.71.09`: that profile.
- `<major>`, e.g. `615`: the newest compiled-in profile of that major.
- `auto`: the newest compiled-in profile whose `nvidia/<release>/gsp_ga10x.bin` and `ucodes_ga10x.bin` are
  installed (looked up in `/lib/firmware/updates`, `/lib/firmware`, `/usr/lib/firmware`; the files are not loaded).

A release without a profile keeps the 580 path and logs the pipeline command. The selected profile is logged at
load (`nvidia_rs: ga10x_gsp_rm=...: driver profile <release>`), with a warning when its report still has open items
and, for an explicit `<release>` / `<major>`, when its firmware is not installed (the profile is selected anyway: the
firmware is loaded at the first open).

The profile sets the RM API interface of the whole module, as a stock driver serves one release: every GPU it runs
is then booted with that release's GSP-RM, which nvdriver's GMCAPI path does on AD10x only. A machine with other GPUs
keeps `ga10x_gsp_rm=580`.
With a profile, `rmapi::abi::current()` is `Gmc`, and `/proc/driver/nvidia/version`, the `auto` driver version,
the firmware names and the RM API all follow it.

## Adding a release

On a machine that has the release's `.run` and network access to GitHub, with `gcc`, `gdb` (UVM struct layouts),
`rustfmt` and, unless the tables are given with `--rmapi-tables`, the Python module `pyelftools` installed (`add`
checks them first and names what is missing):

```sh
git clone --branch <release> https://github.com/NVIDIA/open-gpu-kernel-modules /path/to/ogkm-<release>
python3 tools/driver_profile.py add --ogkm /path/to/ogkm-<release> --run NVIDIA-Linux-x86_64-<release>.run \
    --run-sha256 <NVIDIA's published sha256 of the .run>
```

(`--nv-kernel <.run>/kernel-open/nvidia/nv-kernel.o_binary` or `--rmapi-tables <json>` instead of `--run`.)
`--run` unpacks the installer with its own `--extract-only`, which executes the installer's shell code as the
calling user: use only a `.run` downloaded from NVIDIA. `--run` therefore needs `--run-sha256`: `add` copies the
file, hashes the copy, refuses it before execution when the digest differs, runs only the copy it hashed, and
records the digest in `sources.json`. (`--nv-kernel` and `--rmapi-tables` run nothing from the release.)
With none of the three, `add` re-extracts a release that is already there from its tree on the RM API tables it
published, and keeps the `.run` and firmware records of `sources.json` when they name the same RM object (use this
after nvdriver's code changed what it cites or uses, e.g. to refresh `references.json`). Both are reused only when
they are those of a completed `add` (the digests its `facts.json` generation record gives them); after an
interrupted one the inputs are needed again.
`add` extracts every fact, runs the oracle tools into the profile's `vectors/`, renders the Rust (where the
checkout has `src/nvidia/src/profile.rs`; otherwise it says that this step was left out), and writes the report
`reports/driver-profiles/<release>.md` against the previous profile. A re-`add` whose publication fails part way
puts the release's previous files back; concurrent `add` runs publish one at a time (a lock on
`analysis/driver-profiles`), so a rollback never undoes another run's files. It stops with `MISSING ...` when the
release changed a structure or a function a profile value is read from: that is code to port first.

The tree passed to `--ogkm` is trusted input: `add` compiles and runs probes and NVIDIA's reference functions
from it as they are, so use a clean clone of NVIDIA's tag for the release (`git status` empty), not a working
tree with local changes. `add` checks the exported control methods of the RM API tables against the NVOC exports
compiled from the tree: every class the tables carry methods for has exactly the tree's, and every class they
name (resource list, class definitions, ancestors) that exports methods in the tree carries them. The resource
list and the class ancestry themselves are taken from the binary as decoded (they depend on its build
configuration, e.g. debug-only classes) and are not compared with the tree.

`facts.json` carries a generation record: the sha256 of every data file and oracle vector one `add` wrote. It is
written last, and `releases()` (so `generate` and `report`) refuses a release whose files do not match it, as an
interrupted or overlapping `add` leaves them; run `add` for that release again.
In a checkout without the Rust profile module the vectors may be absent; the report then lists each one as
not compared, and a key or control change whose use in nvdriver's code cannot be looked up there as blocking.

The report lists, per section, what changed:

1. **Data carried by the profile**: nothing to do.
2. **Invariants**: constants the GMCAPI code is written against (MCTP/NVDM framing, RPC function and event numbers,
   GMCAPI command IDs, the shared 620 constants) changed: code needed.
3. **Oracle vectors**: NVIDIA's reference code behaves differently on the scripted inputs (msgq, element framing,
   NVKV, static info, system info, GMCAPI dispatch, HS binary handler): compare, REA, port.
4. **GMCAPI keys and commands**: keys nvdriver uses that were dropped or changed, new system-info keys (does stock
   send them?), changed GMCAPI commands.
5. **RM controls nvdriver answers itself** whose table entry changed.
6. **UVM ioctls** added or removed, or whose number, parameter layout or dispatch (needs a VA space, heap
   parameters) changed (the routes are in the profile; the handlers are not).
7. **Reference functions** nvdriver cites (`kgsp*_IMPL`, `_kgsp*`, ...) whose body changed (`body_sha256` in
   `references.json`: comments removed and whitespace collapsed outside string and character literals, which stay
   as written; a release extracted before that field compares its older digest).

Every item of sections 2 to 7 is ported REA-first (AGENTS.md section 1) or found not to matter, then closed by
adding its id to `analysis/driver-profiles/<release>/reviewed.json`
(`{"<id>": {"evidence": "<digest from the report>", "note": "what was done, commit"}}`) and running
`python3 tools/driver_profile.py generate`. The digest covers the data the item was raised on: when a re-extraction
or another base changes that data, the decision no longer closes the item and it is open again. Until then the profile's `open_items` is non-zero and the
driver warns when it is selected.

A report compares a release with its base only. What is still open in the base's report (and, in turn, its base's)
is open in the release as well: `open_items` adds those items, each id once, and they are closed in the
`reviewed.json` of the release whose report raised them (for 621.73.03's inherited items, 620.85.02's), not in the
release's own. 621.73.03 against 620.85.02 lists no item of its own, but carries the 24 still open in 620.85.02.

Then: `python3 tools/driver_profile.py generate --check` (also run by `make check`; it reports a profile whose
Rust files do not match its data and report, e.g. after a `report` or `add` that stopped before `generate` ended),
`cargo test --workspace`, `make modules`, and the full gate `sh tools/validate_all.sh` (every step, the `live` one
included: AGENTS.md section 1.4). The offline gate `prepare` runs (`validate_all.sh --offline`) does not replace it.
The offline gate includes EDU guest boots. Before running `prepare`, install BusyBox
(the initramfs builder prefers `busybox.static` when available) and ensure
`qemu-system-x86_64`, `flock` (util-linux or BusyBox), `ldd`, `cpio`, and `gzip` are on PATH.
Package names depend on the distribution. The initramfs builder requires `ldd`
even when BusyBox is static.

The guest boots use KVM by default. The current user needs read/write access to
`/dev/kvm` (for example, via the `kvm` group), or authorization to run QEMU
non-interactively via the existing `sudo -n -u <user> -g kvm` fallback.
For software emulation without KVM, set `NV_RS_VM_ACCEL=tcg` when running `prepare`.
Both acceleration modes also need a non-empty kernel image matching the guest module build.
The initramfs builder tries `/usr/lib/modules/$(uname -r)/vmlinuz`, then
`/boot/vmlinuz-$(uname -r)` if readable, and otherwise uses `sudo -n cat` for the latter.
If those paths are unavailable or unreadable, set `NV_RS_VMLINUZ` to a readable matching image.

Only then a trial on the card: `bash tools/ada_single_gpu_trial.sh prepare` on the stock driver of the release, then
`sudo GSP_RM=<release> bash tools/ada_single_gpu_trial.sh run` (one AD10x GPU; the script's header says what it does
and needs before it touches the card). With the default `NO_REBOOT=0` the script restarts the machine through sysrq
(sync, read-only remount, restart) when the trial finishes, and its watchdog does the same when the run overruns.
For a run watched over SSH, use `sudo NO_REBOOT=1 GSP_RM=<release> bash tools/ada_single_gpu_trial.sh run` (after
`sudo`, which does not pass the caller's environment on): neither the script nor its watchdog restarts the machine, and
the operator restarts with `sudo bash tools/ada_single_gpu_trial.sh reboot`. `NO_REBOOT=1` covers those two restarts
only: a kernel panic still restarts the host after 30 seconds, through the `panic=30` the script requires on the
kernel command line. The script knows `GSP_RM=580` and `615` (615.71.09) only: its
firmware and userspace checks are per release, so a new release needs them added first.

## Regenerating

```sh
python3 tools/driver_profile.py generate            # re-render every profile from analysis/driver-profiles/*
python3 tools/driver_profile.py generate --check    # fail when a rendered file is stale (also run by make check)
python3 tools/driver_profile.py report <release> [--base <release>]
```
