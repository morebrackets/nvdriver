"""Synthetic XML fixtures; no device writes."""
import copy
import sys
from pathlib import Path
import unittest
sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"tools"))
from capture_board_reference import parse, compare

IDENTITY = {"bdf":"0000:0d:00.0","product":0x10de2705,"subsystem":0x10de0000,"revision":0xa1,"driver":"nvidia"}
XML = b"""<nvidia_smi_log><driver_version>620.85.02</driver_version>
<gpu id="00000000:0D:00.0"><serial>PRIVATE</serial><uuid>PRIVATE</uuid><vbios_version>01.02.03.04.05</vbios_version>
<pci><pci_bus_id>00000000:0D:00.0</pci_bus_id><pci_device_id>270510DE</pci_device_id><pci_sub_system_id>000010DE</pci_sub_system_id></pci>
<gpu_power_readings><min_power_limit>120.00 W</min_power_limit><default_power_limit>250.00 W</default_power_limit><max_power_limit>350.00 W</max_power_limit><current_power_limit>275.00 W</current_power_limit></gpu_power_readings>
<temperature><gpu_temp_slow_threshold>92 C</gpu_temp_slow_threshold><gpu_temp_max_threshold>97 C</gpu_temp_max_threshold><gpu_temp_max_gpu_threshold>90 C</gpu_temp_max_gpu_threshold><gpu_target_temperature>84 C</gpu_target_temperature></temperature>
</gpu></nvidia_smi_log>"""

class BoardTests(unittest.TestCase):
    def test_exact_units_and_privacy(self):
        r = parse(XML, IDENTITY)
        self.assertTrue(r["reported_reference_complete"])
        self.assertEqual(r["power"], {"min_mw":120000,"default_mw":250000,"max_mw":350000})
        self.assertEqual(r["active_power_mw"],275000)
        self.assertNotIn("PRIVATE",str(r))
        self.assertFalse(r["activation_allowed"])
        changed = parse(XML.replace(b"275.00 W",b"250.00 W"), IDENTITY)
        self.assertEqual(r["reference_sha256"],changed["reference_sha256"])
        self.assertNotEqual(r["input_sha256"],changed["input_sha256"])

    def test_older_field_and_unknown(self):
        r = parse(XML.replace(b"gpu_power_readings",b"power_readings").replace(b"84 C",b"N/A"),IDENTITY)
        self.assertFalse(r["reported_reference_complete"])
        self.assertEqual(r["missing"],["target_c"])

    def test_identity_and_ranges_fail_closed(self):
        for raw in (XML.replace(b"000010DE",b"000110DE"), XML.replace(b"350.00 W",b"200.00 W"),
                    XML.replace(b"97 C",b"80 C"), XML.replace(b"120.00 W",b"120.0011 W"),
                    XML.replace(b"0D:00.0",b"0E:00.0")):
            with self.assertRaises(ValueError):
                parse(raw,IDENTITY)
        with self.assertRaises(ValueError):
            parse(XML,dict(IDENTITY,driver="nvidia_rs"))

    def test_missing_active_cap_is_incomplete_but_digest_unchanged(self):
        from capture_board_reference import validate_reference
        full = parse(XML, IDENTITY)
        missing = parse(XML.replace(b"275.00 W",b"N/A"), IDENTITY)
        self.assertFalse(missing["reported_reference_complete"])
        self.assertEqual(missing["missing"], ["active_mw"])
        self.assertIsNone(missing["active_power_mw"])
        self.assertEqual(missing["reference_sha256"], full["reference_sha256"])
        with self.assertRaises(ValueError):
            validate_reference(missing)
        full["active_power_mw"] = None
        with self.assertRaisesRegex(ValueError, "active cap"):
            validate_reference(full)

    def test_altered_reference_rejected(self):
        r = parse(XML, IDENTITY)
        from capture_board_reference import validate_reference
        validate_reference(r)
        r["power"]["max_mw"] += 1
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            validate_reference(r)

    def test_partial_candidate_check(self):
        r = parse(XML, IDENTITY)
        obs = {"bdf":IDENTITY["bdf"],"capture_complete":True,
               "facts":{"identity":[0x193,IDENTITY["product"],IDENTITY["subsystem"]],"revisions":[0x101,0xa1,1]},
               "extended":{"telemetry":[3,92,97],"power_limit":[8,275000,0]}}
        self.assertFalse(compare(r,obs)["activation_allowed"])
        for key,value in (("telemetry",[3,90,97]),("power_limit",[8,400000,0]),("power_limit",None)):
            bad = copy.deepcopy(obs)
            bad["extended"][key] = value
            with self.assertRaises(ValueError):
                compare(r,bad)
        with self.assertRaises(ValueError):
            compare(r,dict(obs,capture_complete=False))

if __name__ == "__main__":
    unittest.main()
