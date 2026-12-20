import tempfile
from pathlib import Path
import unittest

from blind_review import join, prepare, rows, write


class ReviewTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.review = self.root / "review"
        self.paths = [self.root / f"backend-{i}.jsonl" for i in range(2)]
        for i, path in enumerate(self.paths):
            write(path, [dict(task=1, answer="shared", report=dict(markdown=str(i)), calls=[]),
                         dict(task=2, failure="failed", calls=[])])

    def test_mask_ties_and_separate_grades(self):
        prepare(self.review, self.paths)
        for stage, count in [("raw", 2), ("report", 3)]:
            sheet = rows(self.review / f"{stage}.jsonl")
            self.assertEqual(len(sheet), count)
            self.assertTrue(all(set(r) == {"id", "task", "output"} for r in sheet))
            write(self.review / f"{stage}-grades.jsonl",
                  ({"id": r["id"], "pass": r["output"] in ("shared", "1")} for r in sheet))
        join(self.review)
        scores = (self.review / "scores.tsv").read_text().splitlines()
        self.assertEqual([line.split("\t")[2:4] for line in scores[1:]],
                         [["1", "0"], ["0", "0"], ["1", "1"], ["0", "0"]])

    def test_missing_grades_are_not_silently_counted(self):
        prepare(self.review, self.paths)
        write(self.review / "raw-grades.jsonl", [])
        with self.assertRaisesRegex(ValueError, "Missing grades"):
            join(self.review)

    def test_mismatched_tasks_rejected(self):
        other = self.root / "other.jsonl"
        write(other, [dict(task=3)])
        with self.assertRaisesRegex(ValueError, "Mismatched"):
            prepare(self.review, [self.paths[0], other])
