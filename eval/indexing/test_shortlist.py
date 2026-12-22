import unittest

import shortlist


class TestShortlist(unittest.TestCase):
    def test_file_loss_stages_are_disjoint(self):
        rows = [
            {
                "file_pre": pre,
                "file_shortlist": slot,
                "file": file,
                "symbol": 0,
                "ms": 1,
            }
            for pre, slot, file in [
                (0, 0, 0),
                (7, 13, 0),
                (7, 12, 0),
                (9, 10, 6),
                (3, 3, 5),
            ]
        ]
        totals = shortlist.measure(rows)
        for field in ("missing", "cutoff", "omitted", "below5", "file5"):
            self.assertEqual(totals[field], 1)

    def test_missing_budgets_must_not_compare_equal(self):
        with self.assertRaisesRegex(ValueError, "budget"):
            list(shortlist.report([[], []]))
