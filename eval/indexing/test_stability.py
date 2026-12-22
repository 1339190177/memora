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

    def test_separate_new_embeddings_and_measure_rank_changes_only_on_hits(self):
        masks = {
            name: [{"id": 1, "embedded": int(i >= 2), "symbol": rank, "file": rank}]
            for i, (name, rank) in enumerate(
                zip(("3s", "15s", "40s", "80s", "110s"), (1, 0, 7, 5, 0), strict=True)
            )
        }
        baseline = {k: [v[0].copy()] for k, v in masks.items()}
        baseline["80s"][0]["symbol"] = 2
        baseline["110s"][0]["symbol"] = 1
        groups = {r["state"]: r for r in stability.stages(masks, "ms", baseline)}
        self.assertEqual(groups["pending"]["losses"], 1)
        self.assertEqual(groups["added"]["gains"], 1)
        self.assertEqual(groups["visible"]["pairs"], 2)
        self.assertEqual(groups["visible"]["losses"], 1)
        self.assertEqual(groups["all"]["common"], 1)
        self.assertEqual(groups["all"]["trial_movement"], 2)
        self.assertEqual(groups["all"]["base_movement"], 5)
        self.assertEqual(groups["all"]["pairs"], 4)

    def test_boundary_losses_are_separate_from_partial_budget_pairs(self):
        masks = {
            name: [
                {
                    "arm": name,
                    "id": 1,
                    "embedded": 1,
                    "symbol": int(name != "F"),
                    "file": 2,
                }
            ]
            for name in ("tail-start", "3s", "15s", "40s", "80s", "110s", "F")
        }
        groups = {
            r["state"]: r for r in stability.stages(masks, "ms", masks, boundaries=True)
        }
        self.assertEqual(groups["start"]["pairs"], 1)
        self.assertEqual(groups["all"]["pairs"], 4)
        self.assertEqual(groups["all"]["losses"], 0)
        self.assertEqual(groups["finish"]["losses"], 1)
        self.assertEqual(groups["finish"]["common"], 0)
        self.assertEqual(groups["finish"]["symbol_drops"], "1@F")
        self.assertEqual(groups["finish"]["file5_drops"], "-")
        masks["F"][0]["embedded"] = 0
        with self.assertRaises(ValueError):
            list(stability.stages(masks, "ms", masks, boundaries=True))

    def test_file_order_preserves_membership_and_head(self):
        row = {"shortlist": 7, "symbol": 7, "file": 6}
        stability.check_file_order(row, row | {"symbol": 5, "file": 5})
        for change in (
            {"shortlist": 6},
            {"file": 0},
            {"symbol": 0},
            {"file": 8},
            {"file": 4},
        ):
            with self.assertRaises(ValueError):
                stability.check_file_order(row, row | change)
        with self.assertRaises(ValueError):
            stability.check_file_order(row | {"file": 4}, row | {"file": 5})

    def test_frozen_file_suite(self):
        cases = stability.file_questions()
        self.assertEqual(len(cases), 112)
        self.assertEqual(len({q["query"] for q in cases[88:]}), 24)
        self.assertFalse(
            {q["path"] for q in cases[:88]} & {q["path"] for q in cases[88:]}
        )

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
        stability.validate([row], [row | {"symbol": 0}], shortlist_only=True)
        with self.assertRaises(ValueError):
            stability.validate([row], [row | {"symbol_pre": 2}], shortlist_only=True)
        for change in ({"id": 2}, {"embedded": 0}, {"dense": 1}, {"symbol": 0}):
            with self.assertRaises(ValueError):
                stability.validate([row], [row | change])


if __name__ == "__main__":
    unittest.main()
