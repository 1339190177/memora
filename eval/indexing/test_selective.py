import unittest

from selective import ARMS, p95, rank, score


class SelectiveTest(unittest.TestCase):
    def test_rank_matches_file_name_and_line(self):
        case = {"path": "b", "symbol": "f", "line": 5}
        hits = [("a", "f", 5), ("a", "g", 5), ("b", "f", 1), ("b", "X::f", 5)]
        self.assertEqual(rank(hits, case), (2, 4))
        self.assertEqual(rank(hits[:-1], case), (2, 0))
        self.assertEqual(p95(list(range(1, 21))), 19)

    def test_cost_and_stratum_gates(self):
        stages = [
            {"inputs": n, "rows": n, "tokens": 10 * n, "ms": n, "infer_ms": n / 2}
            for n in [90, 10]
        ]
        rows = [
            {
                "arm": arm,
                "id": i,
                "tier": "deferred" if i == 1 else "kept",
                "refs": "low" if i == 1 else "other",
                "file": 1,
                "symbol": int(i == 1),
                "ms": 10,
                "demand_inputs": 0,
                "query_inputs": 1,
                "query_tokens": 5,
                "query_infer_ms": 1,
                "demand_infer_ms": 0,
                "wait_ms": 0,
                "setup_ms": 0,
                "demand_tokens": 0,
                "reused": 0,
            }
            for arm in ARMS
            for i in [1, 2]
        ]
        rows[2]["symbol"] = 0
        rows[3]["symbol"] = 1
        rows[4].update(
            demand_inputs=1,
            demand_tokens=12,
            setup_ms=2,
            demand_infer_ms=2,
            wait_ms=3,
            ms=13,
        )
        rows[5]["reused"] = 1
        summary, _ = score(rows, stages, 2)
        self.assertEqual(summary[1]["blockers"], "symbol@deferred,symbol@low")
        self.assertEqual(summary[2]["blockers"], "p95")
        self.assertEqual(summary[2]["tokens"], 922)
        self.assertEqual(summary[2]["total_ms"], 115)
        rows[4]["reused"] = 1
        with self.assertRaises(ValueError):
            score(rows, stages, 2)


if __name__ == "__main__":
    unittest.main()
