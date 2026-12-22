import unittest

import stability


class TestStability(unittest.TestCase):
    def test_preexisting_embeddings_only_and_separate_budget_axes(self):
        masks = {
            name: [
                {
                    "id": 1,
                    "embedded": int(i > 0),
                    "symbol": int(i in (0, 2)),
                    "file": 5 if i == 2 else 6,
                }
            ]
            for i, name in enumerate(("3s", "15s", "40s", "80s", "110s"))
        }
        self.assertEqual(
            stability.transitions(masks, "ms"),
            {"pairs": 3, "losses": 1, "gains": 1, "file5_losses": 1, "file5_gains": 1},
        )
        masks["80s"][0]["embedded"] = 0
        with self.assertRaises(ValueError):
            stability.transitions(masks, "ms")

    def test_reject_unpaired_vectors_or_full_control_changes(self):
        row = {
            "arm": "F",
            "id": 1,
            "inputs": 2,
            "embedded": 1,
            "dense": 2,
            "candidates": 3,
            "symbol_pre": 1,
            "shortlist": 1,
            "symbol": 1,
        }
        stability.validate([row], [row])
        for change in ({"id": 2}, {"embedded": 0}, {"dense": 1}, {"symbol": 0}):
            with self.assertRaises(ValueError):
                stability.validate([row], [row | change])


if __name__ == "__main__":
    unittest.main()
