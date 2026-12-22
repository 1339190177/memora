"""Offline checks for the P1.1 experiment. No weights or working tree needed."""

import json
import tempfile
import unittest
from pathlib import Path

import priority


class TestPriority(unittest.TestCase):
    def test_never_interpolate_in_flight_batches(self):
        trace = [
            {"ms": 41, "tokens": 110, "inputs": [3, 4]},
            {"ms": 79, "tokens": 200, "inputs": [5]},
        ]
        self.assertEqual(priority.cut(trace, "ms", 40), [])
        self.assertEqual(priority.cut(trace, "ms", 41), trace[:1])
        self.assertEqual(priority.cut(trace, "tokens", 199), trace[:1])
        self.assertEqual(priority.cut(trace, "tokens", 200), trace)
        with self.assertRaises(ValueError):
            priority.cut(trace, "tokens", 201)
        self.assertEqual(priority.cut(trace, "tokens", 201, full=True), trace)

    def test_hybrid_switches_sources_and_skips_shared_ids(self):
        orders = {
            "graph": list(range(16)),
            "file": list(reversed(range(16))),
            "hybrid": [*range(8), 15, 14, 13, 8, 12, 11, 10, 9],
        }
        priority.validate_hybrid(orders)
        with self.assertRaises(ValueError):
            priority.validate_hybrid(orders | {"hybrid": orders["graph"]})
        with self.assertRaises(ValueError):
            priority.validate_hybrid(orders | {"hybrid": orders["hybrid"][:-1]})

    def test_complete_order_and_monotone_measurements_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trace"
            files = {1: {1, 3}, 2: {2}}
            first = {"inputs": [1], "tokens": 30, "ms": 5}

            def read(second, full=True):
                path.write_text(json.dumps(first) + "\n" + json.dumps(second))
                return priority.read_batches(path, files, full)

            self.assertEqual(read({"inputs": [2]}, full=False), [first])
            with self.assertRaises(ValueError):
                read({"inputs": [2]})
            for change in [{"tokens": 30}, {"ms": 4}, {"inputs": [1, 2]}]:
                with self.assertRaises(ValueError):
                    read({"inputs": [2], "tokens": 40, "ms": 6} | change)


if __name__ == "__main__":
    unittest.main()
