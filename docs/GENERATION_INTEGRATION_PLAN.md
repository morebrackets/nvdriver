# New GPU generation integration plan (epic #1034)

The deliverable is an extensible process, not automatic support for unknown silicon. The versioned JSON plan is an engineering handoff, deliberately separate from runtime admission and the generated original-driver tables.

## Start a generation

Use the current reviewed source commit and an already inventoried discrete BOOT42 tuple as a comparison reference. A target tuple is a prospective identifier, not proof of existence or support.

```sh
python3 tools/generation_integration.py init --base "$(git rev-parse HEAD)" \
  --reference 17:2 --target 3f:1 > generation-plan.json
python3 tools/generation_integration.py check generation-plan.json
```

The target above is a synthetic example. The initial plan exits nonzero on check because all eleven core domains are unknown. Keep it that way until evidence exists. Record one row per component kind/instance using the same domain concepts as Rust capability_contract.rs. Additional instances or an explicit extension namespace (extension:namespace:kind, nonzero u32 values) allow future engines. A decision is unknown, reuse, changed, new or absent; it is **not** a compatibility or activation state.

For each non-unknown decision provide a rationale in note and a list of evidence references {path, sha256} to reviewed repository-relative material. Use exact [major, minor] interface versions for reuse/changed/new; reuse also requires the matching reference_interface. Each dependency identifies the provider kind, instance and exact interface. Unknown/absent entries cannot supply an interface or dependencies. The checker validates hashes, complete core-domain inventory, duplicate identities, exact version matching and acyclic dependency order. It cannot independently establish that the evidence is correct or that a caller-assigned interface version really matches.

## Keep old generations intact

The plan pins its baseline commit and hashes of canonical hardware fixtures and existing release class databases. The check compares the original ordered table rows with the current files, allowing appended rows with new identities but flagging removal, replacement, reordering and appended rows overlapping historical IDs (including newly specific PCI product rows that could change a generic match); it also flags changes to historical class databases. This conservative additive rule protects the baseline identity/admission metadata and precedence. Corrective changes to old hardware are legitimate, but require explicit separate review, not an automatic exception. The existing hardware generator remains authoritative and may require reviewed provenance/count updates; the plan does not rewrite its pinned input fixtures or Rust dispatch tables.

## Implement the deltas

Use chip_interface_delta, driver_profile.py and the source-backed profile/engine extractors to compare known interfaces. Once the plan passes, produce a reviewable Rust contract scaffold:

```sh
python3 tools/generation_integration.py render generation-plan.json > contracts.rs
```

This emits the existing Rust Contract/Requirement types and an ordered requirement array (ORDER), plus the prospective TARGET_BOOT42 identity, in deterministic dependency order, omits absent domains, and refuses incomplete or baseline-changing plans. The output is a scaffold, not compiled into production automatically. Review it and translate the evidenced decisions into actual Manifest and EngineSet/Dispatcher bindings as applicable; reuse only verified interfaces, add implementations for changed/new functions, and leave unknown or absent functions disabled. No new PCI ID, register mapping, class or firmware route is enabled by this tool.

Run the existing generators, original-driver oracles, host/kernel and physical qualification gates. Keep all existing architecture regressions green. A planning_complete report only means every declared decision has a rationale and hash-matched material and the additive baseline guard passed. It is not a silicon support claim. For a real release, record elapsed integration effort, changed modules, reused components, measured regressions and unresolved new behavior. Retain earlier generation plans and their source commits so later generations can use them as comparison references.

## Connect extraction and compilation

Retain the source-extracted class database JSON inside the repository, including
explicit chip IDs and the source hashes. Attach a comparison to a plan without
turning observations into reuse decisions:

```sh
python3 tools/generation_integration.py observe generation-plan.json \
  --database analysis/generation-review/class-db.json > observed-plan.json
python3 tools/generation_integration.py check observed-plan.json
```

The comparison retains ordered metadata equality, added and removed rows and
unknown engine kinds. The checker revalidates the source hash and comparison.
It still refuses incomplete decisions.

After completing the evidence-backed plan, run:

```sh
python3 tools/generation_integration.py verify observed-plan.json
```

The command compiles generated contracts against the actual Rust core in an
ephemeral offline Cargo project, validates the order through Manifest, and
tests rejection of stale device identity and physical qualification in a
synthetic context. No tracked source is overwritten. The default validation
gates run a synthetic compiler regression as well. Actual providers, original
behavior and physical compatibility remain distinct qualification work.
