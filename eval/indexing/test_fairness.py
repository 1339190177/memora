import unittest

from fairness import ARMS, coverage, cuts, decision, summarize


class FairnessTest(unittest.TestCase):
    def test_alias_and_unreached_file(self):
        files = {1: {2, 3}, 2: {3, 4}}
        rows = [{"inputs": [1], "ms": 12}]
        first = coverage(rows, files, {2, 3, 4})
        self.assertEqual(first["low"], 2)
        self.assertEqual(first["max_low_ms"], "-")
        rows.append({"inputs": [2], "ms": 25})
        self.assertEqual(coverage(rows, files, {2, 3})["max_low_ms"], 12)

    def test_paired_swaps_keep_both_ids(self):
        rows = [
            {
                "arm": f"tail-{arm}-{label}",
                "id": i,
                "file": 1 if i == (2 if arm == "public" else 1) else 0,
                "symbol": 0,
            }
            for arm in ARMS
            for label in cuts("memora", arm)
            for i in range(1, 21)
        ]
        pairs = summarize("memora", rows)
        change = next(
            p for p in pairs if p["arm"] == "public" and p["baseline"] == "changed"
        )
        self.assertEqual((change["file_gain"], change["file_loss"]), ("2", "1"))
        with self.assertRaises(ValueError):
            summarize("memora", rows[:-1])

    def test_gate_does_not_average_away_a_loss(self):
        pairs, costs, runs = {}, {}, {}
        for arm in ("file", "graph"):
            runs[arm] = {"per_s": 100, "p95_ms": 50, "max_low_ms": 200}
            for label in cuts("memora", arm):
                pairs[arm, label] = {"file": 10, "symbol": 8}
                costs[arm, label] = {"low": 10, "total_low": 20}

        def blockers():
            return decision("memora", pairs, costs, runs, "graph")

        self.assertEqual(blockers(), ["no gain"])
        pairs["graph", "1s"]["file"] = 11
        costs["graph", "1s"]["low"] = 9
        runs["graph"]["per_s"] = 90
        self.assertEqual(blockers(), [])
        pairs["graph", "150k"]["symbol"] = 7
        costs["graph", "1s"]["low"] = 8
        runs["graph"]["p95_ms"] = 61
        self.assertEqual(blockers(), ["low@1s", "p95_ms", "symbol@150k"])


if __name__ == "__main__":
    unittest.main()
