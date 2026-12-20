import json
import unittest

from client_report import explanation
from select_evidence import select_search
from test_source_view import function


class SelectTests(unittest.TestCase):
    def setUp(self):
        self.primary = function("Store::fetch")
        self.roots = {("Store::fetch", "lib/reader.ext"): (10, 14)}

    def project(self, hits):
        return json.loads(select_search(json.dumps(dict(hits=hits)), self.roots))

    def test_prioritize_exact_site_before_display_limit(self):
        siblings = [dict(self.primary, path="lib/other.ext"),
                    dict(self.primary, start=11), function("Other::fetch")]
        result = self.project(siblings + [self.primary])
        self.assertEqual(result["hidden_hits"], 3)
        self.assertEqual([h["symbol"] for h in result["hits"]], ["Store::fetch"])
        self.assertEqual(result["hits"][0]["source"][-2], "lib/reader.ext:13  return x")

    def test_preserve_multiple_call_sites_without_peer_body(self):
        sites = [dict(line=n, col=4, resolution="local_scope", confidence=1) for n in (11, 13)]
        edge = dict(name="Store::fetch", path="lib/reader.ext", call_sites=sites)
        caller = dict(function("Consumer"), path="lib/client.ext",
                      snippet="consume() {\n  fetch()\n\n  return fetch()\n}",
                      callees=[edge, dict(edge, path="lib/other.ext")])
        helper = dict(function("Helper"), path="lib/help.ext", callers=[edge])
        result = self.project([caller, helper, function("Random")])
        first, second = result["hits"]
        self.assertEqual(len(first["callees"]), 2)
        self.assertEqual(first["source"], ["lib/client.ext:11  fetch()",
                                           "lib/client.ext:13  return fetch()"])
        self.assertEqual(len(second["callers"]), 2)
        self.assertEqual(second["source"], [])

    def test_no_stale_projection_or_out_of_range_edge(self):
        self.assertIsNone(select_search('{"stale":["old"]}', self.roots))
        edge = dict(name="Store::fetch", path="lib/reader.ext", call_line=99)
        self.assertEqual(self.project([dict(function("Other"), callers=[edge])])["hits"], [])

    def test_keep_requested_outcome_with_same_budget_and_order(self):
        filler = " ".join(f"Step {n} returns a new instance." for n in range(12))
        answer = filler + " The final status is unchanged."
        self.assertNotIn("unchanged", explanation(answer))
        result = explanation(answer, "Which status does this produce?")
        self.assertTrue(result.endswith("The final status is unchanged."))
        self.assertTrue(result.startswith("Step 0"))
        self.assertLessEqual(len(result.split()), 64)

    def test_drop_location_only_and_keep_negative_condition(self):
        answer = "It is defined on line 72 and returns false unless ready. See src/a.ext:8."
        self.assertEqual(explanation(answer, "What does it return?"),
                         "It returns false unless ready.")
