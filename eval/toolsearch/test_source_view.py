import json
import unittest

from citations import cited_hit
from client_report import ReportEvidence
from source_view import SourceTurn, without_attributions


def function(name="lookupValue"):
    return dict(name=name, path="lib/reader.ext", kind="function",
                snippet_start=10, start=10, snippet_end=14, end=14,
                snippet="lookupValue(x) {\n  if (x) { emit(x) }\n\n  return x\n}")


class SourceViewTests(unittest.TestCase):
    def setUp(self):
        self.turn = SourceTurn("What does lookupValue return?", cited_hit)
        self.hit = function()

    def test_only_complete_source_in_order_and_in_ledger(self):
        self.hit["opening_lines"] = ["conflicting opening"]
        event = dict(name="tool.search", arguments={"query": "code.def"},
                     callable=["code.def"], error=False)
        calls = [event]

        def search(method, request):
            self.assertEqual((method, request["name"]), ("tools/call", "code.search"))
            hits = [function("distractor"), self.hit]
            return {"content": [{"text": json.dumps(dict(hits=hits))}]}

        data = self.turn.observe(search, calls, event, "{}")
        ledger = ReportEvidence()
        text = self.turn.take_view(ledger, json.loads(data)["question_matches"])
        self.assertEqual(text.splitlines()[:2], ["lib/reader.ext", "lookupValue"])
        self.assertEqual([line.split(" | ", 1)[1] for line in text.splitlines()[2:]],
                         self.hit["snippet"].splitlines())
        self.assertEqual(list(ledger.definitions), ["lookupValue"])
        self.assertEqual(ledger.bodies["lib/reader.ext:13"], {"return x"})
        self.assertEqual(len(calls), 2)
        self.assertTrue(self.turn.finish)
        self.assertIsNone(self.turn.pending)

    def test_ambiguous_stale_truncated_or_oversized_source_never_reframed(self):
        for result in [dict(hits=[self.hit, self.hit]), dict(hits=[self.hit], stale=["old"]),
                       dict(hits=[dict(self.hit, end=20)]),
                       dict(hits=[dict(self.hit, snippet="a\nb\nc\nd\n"+"x"*201)]),
                       dict(hits=[dict(self.hit, path="a\nb.ext")])]:
            turn = SourceTurn(self.turn.task, cited_hit)
            turn.matches(result, False)
            self.assertIsNone(turn.pending)

    def test_no_projection_after_denial_or_at_budget(self):
        event = dict(name="tool.search", arguments={"query": "code.def"}, error=False)
        for request, count in [(event, 1), (dict(event, error=True), 1),
                               (dict(event, callable=["code.def"]), 8)]:
            turn = SourceTurn(self.turn.task, cited_hit)
            turn.observe(self.fail, [request]*count, request, "{}")
            self.assertIsNone(turn.pending)

    def test_graph_and_incomplete_comparison_keep_original_view(self):
        for task in ("Who directly calls lookupValue?", "Compare both lookupValue methods."):
            turn = SourceTurn(task, cited_hit)
            turn.matches(dict(hits=[self.hit]), True)
            self.assertIsNone(turn.pending)

    def test_strip_only_observed_path_and_never_rewrite_predicate(self):
        refs = [{"site": "lib/reader.ext:10"}]
        text = "The method in `lib/reader.ext:999` returns false unless the option is set."
        self.assertEqual(without_attributions(text, refs),
                         "The method returns false unless the option is set.")
        self.assertEqual(without_attributions(text, []), text)
        self.assertEqual(without_attributions("This method in the lib/reader.ext file returns x.", refs),
                         "This method returns x.")
