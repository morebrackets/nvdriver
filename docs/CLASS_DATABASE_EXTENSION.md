# Source-defined class database extension

The existing driver_profile generator defaults to its historical Ada coverage.
Future discrete GPU definitions can be identified using the release's generated
HAL architecture/implementation table and published BOOT42 macros, without
guessing from chip names or editing a second chip-ID list.

```sh
python3 tools/gmc_class_db.py --root /path/to/open-gpu-kernel-modules --discover
python3 tools/gmc_class_db.py --root /path/to/open-gpu-kernel-modules --chip GA102
python3 tools/gmc_class_db.py --root /path/to/open-gpu-kernel-modules --chip GB202 --review-only
```

The discovery list describes source-defined discrete identities, not support.
Disabled and SoC rows are excluded. Ambiguous or unresolved matched tuples fail.
An unrecognized source layout requires engineering review; discovery is not a
claim of exhaustive future header parsing. Requested additional chips require
a unique source-defined identity. Their compiled class IDs and existing engine
type metadata use the same extraction path as the original Ada data. The
extended JSON includes exact chip IDs and hashes of the identity/class sources.

Review-only mode retains new engine kinds for investigation, even if the current
driver cannot classify them. It cannot be rendered as production class metadata.
The normal extractor remains strict. Determine the actual report/dispatch
semantics before implementing new engine kinds; never guess a presence rule.

Once the source-defined class database is understood, use the existing
`driver_profile.py add` command with its normal required source inputs plus
`--class-chip GA102` (repeat for additional chips). Existing additional chips
are retained on re-extraction of that release, even when unrelated RM table provenance is interrupted, provided the class database still matches its recorded digest. If that record is lost, restore the verified file or explicitly supply the intended selection. Concurrent publication rejects a stale extraction before replacing any files. The generator validates rendering
before publishing, and the release report flags changes in explicit chip
identities as blocking review items. Existing stored profiles use their legacy
mapping and regenerate byte-for-byte.

This is metadata integration only. It does not extend the existing kernel
admission gate or establish hardware support. Use the epic #1034 component
contracts, generation plan, original-oracle and physical qualification workflow
before adding a new runtime path.
