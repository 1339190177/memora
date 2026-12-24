import unittest

from completion_preserve import coordinates, nonblank_rows, pack
from completion_usage import assemble


class PackTest(unittest.TestCase):
    def setUp(self):
        self.prefix = ("a.py", 1, "setup()")
        self.call = [
            ("a.py", 2, "call("),
            ("a.py", 3, "    '汉字',"),
            ("a.py", 4, ")"),
        ]
        self.complete_statement = ("b.py", 8, "mark_complete()")
        self.unprotected_tail = ("a.py", 7, "# " + "x" * 80)
        self.baseline = [self.prefix, self.call[0], self.complete_statement, self.unprotected_tail]
        self.protected = {self.complete_statement[:2]}

    def assert_pack(self, base, expected, cap, evict, count):
        body, points, accepted = pack(base, self.protected, [self.call], cap, evict)
        self.assertEqual(accepted, count)
        self.assertEqual(body, assemble([], expected, cap)[0])
        self.assertEqual(points, set(coordinates(expected)))
        self.assertLessEqual(len(body.encode()), cap)

    def test_inserted_rows_match_native_trailing_whitespace_convention(self):
        padded = [(path, line, text + "  ") for path, line, text in self.call]
        self.assertEqual(nonblank_rows([*padded, ("a.py", 5, "  ")]), self.call)

    def test_slack_requires_all_missing_lines_to_fit(self):
        full = [self.prefix, *self.call, self.complete_statement, self.unprotected_tail]
        cap = len(assemble([], full, 4096)[0].encode())
        self.assert_pack(self.baseline, full, cap, False, 1)
        self.assert_pack(self.baseline, self.baseline, cap - 1, False, 0)

    def test_evicts_only_unprotected_tail(self):
        base = [self.prefix, self.call[0], self.unprotected_tail, self.complete_statement]
        full = [self.prefix, *self.call, self.complete_statement]
        cap = len(assemble([], base, 4096)[0].encode())
        self.assert_pack(base, full, cap, True, 1)

    def test_skips_statement_split_by_other_evidence(self):
        base = [self.prefix, self.call[0], self.complete_statement, self.call[2]]
        self.assert_pack(base, base, 4096, True, 0)

    def test_completes_before_retained_call_line(self):
        base = [self.prefix, self.call[1], self.complete_statement]
        full = [self.prefix, *self.call, self.complete_statement]
        self.assert_pack(base, full, 4096, False, 1)

    def test_leaves_original_tail_when_eviction_cannot_make_room(self):
        base = [self.prefix, self.call[0], ("a.py", 5, "#"), self.complete_statement]
        cap = len(assemble([], base, 4096)[0].encode())
        self.assert_pack(base, base, cap, True, 0)


if __name__ == "__main__":
    unittest.main()
