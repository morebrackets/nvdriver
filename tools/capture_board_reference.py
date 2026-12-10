#!/usr/bin/env python3
"""Read-only stock-driver board reference; never authorizes driver activation."""
import argparse
from decimal import Decimal, InvalidOperation
import hashlib
import json
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

from gpu_binding import normalize_bdf

SYSFS = Path("/sys/bus/pci/devices")
POWER = {"min_mw": "min_power_limit", "default_mw": "default_power_limit",
         "max_mw": "max_power_limit", "active_mw": "current_power_limit"}
THERMAL = {"slowdown_c": "gpu_temp_slow_threshold", "shutdown_c": "gpu_temp_max_threshold",
           "operating_max_c": "gpu_temp_max_gpu_threshold", "target_c": "gpu_target_temperature"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def bdf(value):
    result = normalize_bdf(value)
    require(result is not None and len(result) == 12 and int(result[8:10], 16) < 32,
            "invalid PCI BDF")
    return result


def number(text, unit, scale):
    if text is None or text.strip() in ("N/A", "[N/A]", "Not Supported"):
        return None
    m = re.fullmatch(r"([0-9]+(?:\.[0-9]+)?) " + unit, text.strip())
    require(m is not None, f"invalid {unit} observation")
    n = Decimal(m.group(1)) * scale
    require(n == n.to_integral_value() and 0 < n <= (2_000_000 if unit == "W" else 150),
            f"out-of-range {unit} observation")
    return int(n)


def pci_word(value):
    require(isinstance(value, str) and re.fullmatch(r"(?:0x)?[0-9a-fA-F]{8}", value),
            "invalid PCI identity")
    word = int(value, 16)
    return ((word & 0xffff) << 16) | (word >> 16)


def parse(raw, identity):
    """Extract only named facts. Never output serial, UUID or process list."""
    require(len(raw) <= 16 * 1024 * 1024, "oversized XML")
    root = ET.fromstring(raw)
    require(root.tag == "nvidia_smi_log", "unexpected XML root")
    gpus = root.findall("gpu")
    require(len(gpus) == 1, "exactly one selected GPU required")
    g = gpus[0]
    require(bdf(g.get("id", "")) == identity["bdf"] and
            bdf(g.findtext("pci/pci_bus_id", "")) == identity["bdf"], "PCI BDF mismatch")
    require(pci_word(g.findtext("pci/pci_device_id")) == identity["product"] and
            pci_word(g.findtext("pci/pci_sub_system_id")) == identity["subsystem"], "PCI identity mismatch")
    require(identity["driver"] == "nvidia", "stock NVIDIA binding required")
    version = root.findtext("driver_version", "").strip()
    vbios = g.findtext("vbios_version", "").strip()
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", version), "missing driver version")
    require(re.fullmatch(r"[0-9A-Fa-f]+(?:\.[0-9A-Fa-f]+)+", vbios), "missing VBIOS version")
    p = g.find("gpu_power_readings")
    if p is None:
        p = g.find("power_readings")
    power = {k: number(None if p is None else p.findtext(v), "W", 1000) for k,v in POWER.items()}
    thermal = {k: number(g.findtext("temperature/" + v), "C", 1) for k,v in THERMAL.items()}
    lo, default, hi = (power[k] for k in ("min_mw", "default_mw", "max_mw"))
    if None not in (lo, default, hi):
        require(lo <= default <= hi, "inconsistent reported power envelope")
    slow, shutdown = thermal["slowdown_c"], thermal["shutdown_c"]
    if slow is not None and shutdown is not None:
        require(slow <= shutdown, "inconsistent reported thermal thresholds")
    stable = {"identity": identity, "driver_version": version, "vbios_version": vbios,
              "power": {k: v for k,v in power.items() if k != "active_mw"}, "thermal": thermal}
    missing = [k for k,v in {**power, **thermal}.items() if v is None]
    return {"schema": 1, **stable, "active_power_mw": power["active_mw"],
            "reported_reference_complete": not missing, "missing": missing,
            "reference_sha256": hashlib.sha256(json.dumps(stable,sort_keys=True,separators=(",",":")).encode()).hexdigest(),
            "input_sha256": hashlib.sha256(raw).hexdigest(), "activation_allowed": False,
            "scope": "Stock-driver reported reference, not authoritative electrical limits or replacement-driver qualification"}


def sysfs_identity(device):
    p = SYSFS / bdf(device)
    values = {k: int((p / k).read_text().strip(), 16) for k in
              ("vendor","device","subsystem_vendor","subsystem_device","revision")}
    require(values["vendor"] == 0x10de, "not an NVIDIA device")
    require(all(0 <= x <= 0xffff for x in values.values()) and values["revision"] <= 0xff,
            "invalid PCI identity")
    return {"bdf": p.name, "product": values["vendor"] << 16 | values["device"],
            "subsystem": values["subsystem_vendor"] << 16 | values["subsystem_device"],
            "revision": values["revision"], "driver": (p / "driver").resolve(strict=True).name}


def capture(device):
    before = sysfs_identity(device)
    require(before["driver"] == "nvidia", "stock NVIDIA binding required")
    run = subprocess.run(["nvidia-smi", "-q", "-x", "-i", before["bdf"]],
                         capture_output=True, timeout=30, check=True)
    require(before == sysfs_identity(device), "PCI binding or identity changed during capture")
    return parse(run.stdout, before)


def validate_reference(reference):
    """Validate the normalized fields and their content digest; reviewer pin
    and capture-owner attestation are still required for provenance."""
    require(type(reference.get("schema")) is int and reference["schema"] == 1,
            "unsupported board reference schema")
    identity = reference["identity"]
    require(identity["driver"] == "nvidia" and bdf(identity["bdf"]) == identity["bdf"],
            "invalid stock identity")
    for key, maximum in (("product", 0xffffffff), ("subsystem", 0xffffffff), ("revision", 255)):
        require(type(identity[key]) is int and 0 <= identity[key] <= maximum,
                "invalid stock PCI field")
    require(identity["product"] >> 16 == 0x10de, "not an NVIDIA reference")
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", reference["driver_version"]) is not None,
            "invalid reference driver version")
    require(re.fullmatch(r"[0-9A-Fa-f]+(?:\.[0-9A-Fa-f]+)+", reference["vbios_version"]) is not None,
            "invalid reference VBIOS version")
    power, thermal = reference["power"], reference["thermal"]
    require(set(power) == {"min_mw","default_mw","max_mw"} and set(thermal) == set(THERMAL),
            "unexpected reference fields")
    require(reference["reported_reference_complete"] is True and reference["missing"] == [],
            "incomplete stock reference")
    for limits, maximum in ((power, 2_000_000), (thermal, 150)):
        require(all(type(v) is int and 0 < v <= maximum for v in limits.values()),
                "invalid stock limit")
    require(power["min_mw"] <= power["default_mw"] <= power["max_mw"],
            "inconsistent reported power envelope")
    require(thermal["slowdown_c"] <= thermal["shutdown_c"], "inconsistent thermal thresholds")
    stable = {k: reference[k] for k in ("identity","driver_version","vbios_version","power","thermal")}
    digest = hashlib.sha256(json.dumps(stable, sort_keys=True, separators=(",",":")).encode()).hexdigest()
    require(digest == reference["reference_sha256"], "board reference digest mismatch")
    require(re.fullmatch(r"[0-9a-f]{64}", reference["input_sha256"]) is not None,
            "invalid input digest")
    require(type(reference["active_power_mw"]) is int and 0 < reference["active_power_mw"] <= 2_000_000,
            "missing or invalid stock active cap")
    require(reference["activation_allowed"] is False, "invalid activation claim")


def compare(reference, observation):
    """Compare parsed startup facts to a reviewed stock reference, no authorization."""
    validate_reference(reference)
    identity = reference["identity"]
    facts = observation["facts"]
    ext = observation.get("extended", {})
    require(reference["reported_reference_complete"] is True, "incomplete stock reference")
    require(observation["capture_complete"] is True, "incomplete startup observation")
    require(observation["bdf"] == identity["bdf"] and facts["identity"][1:] ==
            [identity["product"], identity["subsystem"]] and facts["revisions"][1] == identity["revision"],
            "candidate PCI identity differs from reference")
    thermal = ext.get("telemetry")
    power = ext.get("power_limit")
    require(thermal is not None and power is not None, "candidate power or thermal observation unavailable")
    require(thermal[1:] == [reference["thermal"]["slowdown_c"], reference["thermal"]["shutdown_c"]],
            "candidate thermal thresholds differ")
    limits = reference["power"]
    require(limits["min_mw"] <= power[1] <= limits["max_mw"], "candidate active cap outside reported reference")
    return {"reported_limits_consistent": True, "activation_allowed": False,
            "scope": "Partial candidate observations checked against stock reported limits; not proof of candidate min/default/max or electrical safety"}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pci", required=True, help="exact stock-bound PCI BDF")
    args = p.parse_args()
    try:
        result = capture(args.pci)
    except (OSError, subprocess.SubprocessError, ET.ParseError, ValueError, InvalidOperation) as exc:
        p.error(str(exc))
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["reported_reference_complete"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
