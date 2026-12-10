# Read-only stock board reference (epic #1034)

On a stock-bound NVIDIA GPU, run:

```sh
python3 tools/capture_board_reference.py --pci 0000:0d:00.0 > board-reference.json
```

The exact BDF, PCI product/subsystem/revision and stock driver binding are
checked before and after the read-only NVIDIA-SMI query. The tool extracts
reported configurable min/default/max power limits, current cap, and
reported slowdown, shutdown, operating maximum and target temperatures.
Missing fields are explicit nulls; incomplete captures return nonzero.
The current cap is excluded from the canonical reference fingerprint.
The target temperature and other reported limits may depend on firmware,
driver and configuration, so a changed reference needs review.

The output is deliberately sanitized: it excludes UUID, serial number,
process list and raw XML. Its input hash identifies the queried bytes but
the raw XML is not retained by this tool, so independent verification of
those bytes needs a separately retained private capture. Do not publish
raw NVIDIA-SMI XML without reviewing it for private data.

The comparison helper checks an exact PCI identity and observed candidate
thermal thresholds and active power cap against the stock reference. It
does not establish candidate min/default/max power, physical electrical
limits, exact VBIOS equivalence, host identity or complete board scope.
Use a caller-reviewed, digest-pinned record with documented host/session
provenance. Nothing changes settings, performs writes or authorizes
activation. No replacement driver is loaded by this tool.
