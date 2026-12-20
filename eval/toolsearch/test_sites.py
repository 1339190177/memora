import json
import unittest

from citations import cite, cited_hit
from client_report import ReportEvidence, explanation, wanted
from focused import FocusedTurn
from test_client_report import link, node


class SourceSelection(unittest.TestCase):
    def setUp(self):
        self.hit = dict(name="readValue", path="src/lib.js", start=4, end=4, kind="function",
                        snippet_start=4, snippet_end=4, snippet="function readValue() { return 1 }")
        self.bundle = dict(self.hit, path="dist/lib.js")
        self.turn = FocusedTurn("What does readValue return?", cited_hit)

    def test_prefer_unique_source_over_copies_in_either_order(self):
        for hits in [[self.hit, self.bundle], [self.bundle, self.hit]]:
            rows = self.turn.matches(dict(hits=hits), False)
            self.assertEqual([r["definition"] for r in rows], ["src/lib.js:4"])
            self.assertFalse(self.turn.finish)
        defs = {"readValue": {"dist/lib.js:4", "src/lib.js:4"}}
        self.assertEqual(wanted(self.turn.task, defs, self.turn.key), [("readValue", "src/lib.js:4")])
        self.assertFalse(wanted(self.turn.task, defs))

    def test_two_real_sources_require_a_path(self):
        other = dict(self.hit, path="src/other.js")
        hits = dict(hits=[other, self.bundle, self.hit])
        self.assertFalse(self.turn.matches(hits, False))
        for path in ("src/other.js", "dist/lib.js"):
            turn = FocusedTurn(f"In {path}, what does readValue return?", cited_hit)
            self.assertEqual(turn.lookup(), path+" readValue")
            self.assertEqual(turn.matches(hits, False)[0]["definition"], path+":4")
        absent = FocusedTurn("In src/Missing.java, what does readValue return?", cited_hit)
        self.assertFalse(absent.matches(hits, False))

    def test_comparison_keeps_intentional_siblings(self):
        turn = FocusedTurn("Compare both readValue methods.", cited_hit)
        names = ["Left::readValue", "Right::readValue"]
        rows = turn.matches(dict(hits=[dict(self.hit, name=n) for n in names]), False)
        self.assertEqual([r["symbol"] for r in rows], names)
        self.assertFalse(turn.finish)

    def test_location_filter_keeps_return_but_never_makes_a_citation(self):
        text = "It is defined in `src/lib.js:999` and returns the builder."
        self.assertEqual(explanation(text), "It returns the builder.")
        self.assertFalse(ReportEvidence().render(self.turn.task, text)["citations"])


class RepeatedSites(unittest.TestCase):
    sites = [dict(line=line, col=col, confidence=score, resolution=res)
             for line, col, score, res in [(8, 1, .9, "local_scope"), (8, 12, .8, "heuristic"),
                                           (12, 1, .7, "heuristic")]]

    def assert_edges(self, rows):
        self.assertEqual([(r["site"], r["col"], r["resolution"], r["confidence"]) for r in rows],
                         [(f"src/outer.rs:{s['line']}", s["col"], s["resolution"], s["confidence"])
                          for s in self.sites])

    def test_search_both_directions_and_idempotent_observation(self):
        for field, root, neighbor in [("callers", "doWork", "outer"), ("callees", "outer", "doWork")]:
            item = dict(path=f"src/{neighbor}.rs", name=neighbor, call_line=8,
                        call_sites=self.sites, resolution="local_scope", confidence=.9)
            hit = cited_hit(dict(name=root, path=f"src/{root}.rs", start=3, **{field: [item]}))
            r = ReportEvidence()
            r.hit(hit)
            r.hit(hit)
            report = r.render(f"Direct {field} of {root}", "", root)
            self.assert_edges(report["calls"])
            self.assertIn("|col|", report["markdown"])

    def test_one_chain_many_sites(self):
        for tool in ("code.explain", "code.impact"):
            r = ReportEvidence()
            row = dict(link("outer", 1, None), call_sites=self.sites)
            data = dict(definitions=[node("doWork")], callers=[row], callees=[])
            args = dict(call=tool)
            text = cite("tool.search", args, json.dumps(data), False)
            r.observe("tool.search", args, text)
            r.resolved(tool, data)
            report = r.render("Direct callers of doWork", "other.rs:42")
            self.assert_edges(report["calls"])
            self.assertTrue(all(e["chain"] == ["outer", "doWork"] for e in report["calls"]))
            self.assertNotIn("other.rs", report["markdown"])
