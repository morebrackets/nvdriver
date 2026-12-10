"""Negative controls for ambiguous qualification evidence."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from evidence_json import loads


class EvidenceJsonTests(unittest.TestCase):
    def test_valid_nested_and_distinct_keys(self):
        self.assertEqual(loads(b'{"a":1,"b":[{"a":2}],"c":1.25}'),
                         {"a":1,"b":[{"a":2}],"c":1.25})

    def test_duplicate_keys_rejected_even_if_equal(self):
        for raw in ('{"x":1,"x":1}', '{"x":{"y":1,"y":2}}',
                    r'{"a":1,"\u0061":2}'):
            with self.subTest(raw=raw), self.assertRaisesRegex(ValueError,"duplicate"):
                loads(raw)

    def test_nonfinite_values_refused_even_in_unused_fields(self):
        for raw in ('NaN','Infinity','-Infinity','1e999','-1e999'):
            with self.subTest(raw=raw), self.assertRaisesRegex(ValueError,"nonfinite"):
                loads('{"unused":'+raw+'}')


if __name__ == "__main__":
    unittest.main()
