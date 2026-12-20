import json
import unittest

from client_report import ReportEvidence, cell, explanation, wanted


def node(name):
    return dict(id=name, path=f"src/{name}.rs", qualified=name, start=3)


def link(name, depth, via):
    return dict(symbol=node(name), depth=depth, via_id=via, line=8,
                resolution="local_scope", confidence=0.9)


def graph(direction):
    r = ReportEvidence()
    data = dict(definitions=[node("doWork")], callers=[], callees=[])
    data[direction] = [link("leaf", 2, "middle"), link("middle", 1, None),
                       link("orphan", 2, "missing")]
    r.observe("tool.search", {"call": "code.impact"}, json.dumps(
        dict(symbol="doWork", definition="src/doWork.rs:3", call_edges=[])))
    r.resolved("code.impact", data)
    return r


class ReportTest(unittest.TestCase):
    def test_incoming_paths_do_not_depend_on_model_claims(self):
        r = graph("callers")
        task = "Trace upstream callers for doWork."
        report = r.render(task, "fake.rs:15 -> fake")
        self.assertEqual(report, r.render(task, "Another answer."))
        self.assertEqual([e["depth"] for e in report["calls"]], [1, 2])
        self.assertEqual(report["calls"][1]["chain"], ["leaf", "middle", "doWork"])
        self.assertEqual(report["calls"][1]["site"], "src/leaf.rs:8")
        self.assertNotIn("fake", report["markdown"])
        self.assertEqual(len(r.render("Direct callers of doWork", "")["calls"]), 1)

    def test_outgoing_site_belongs_to_parent(self):
        edges = graph("callees").render("List outgoing calls of doWork.", "")["calls"]
        self.assertEqual(edges[1]["chain"], ["doWork", "middle", "leaf"])
        self.assertEqual(edges[1]["site"], "src/middle.rs:8")
        self.assertEqual(edges[1]["destination"], "src/leaf.rs")

    def test_never_resolve_ambiguous_or_missing_definitions(self):
        defs = {"doWork": {"src/doWork.rs:1", "build/doWork.rs:8"}}
        self.assertEqual(wanted("Who calls doWork?", defs), [])
        self.assertEqual(wanted("Who calls src/doWork.rs?", defs), [("doWork", "src/doWork.rs:1")])
        r = ReportEvidence()
        r.observe("tool.search", {"query": "code.impact"}, '{"callable":["code.impact"]}')
        self.assertFalse(r.render("Who calls doWork?", "x -> doWork")["calls"])

    def test_hit_conflict_and_stale_search(self):
        r = ReportEvidence()
        for value in ["one", "two"]:
            hit = dict(symbol="doWork", definition="a.rs:9", source=[f"a.rs:9  {value}"])
            r.observe("code.search", {}, json.dumps(dict(hits=[hit])))
        r.observe("code.search", {}, json.dumps(dict(hits=[dict(
            symbol="oldName", definition="old.rs:10")], stale=["old.rs"])))
        self.assertFalse(r.render("Find oldName", "")["citations"])
        self.assertEqual(r.render("Find doWork", "")["citations"][0]["evidence"], "definition")

    def test_read_requires_same_handle_and_range(self):
        r = ReportEvidence()
        page = dict(path="a.rs", start=4, end=6, page_start=5, text="a.rs:5  return x")
        entry = dict(location="a.rs:4", end=6, symbols=["doWork:4"], handle="bound")
        r.observe("code.context", {}, json.dumps(dict(entries=[entry])))
        r.observe("code.read", dict(handle="other"), json.dumps(page))
        self.assertFalse(r.render("Find doWork", "")["citations"])
        r.observe("code.read", dict(handle="bound"), json.dumps(page))
        report = r.render("Find doWork", "Returns x. Defined in invented.rs:40.")
        self.assertEqual(report["citations"][1]["site"], "a.rs:5")
        self.assertEqual(report["behavior"], "Returns x.")
        self.assertNotIn("invented", report["markdown"])

    def test_direct_search_evidence_does_not_invent_second_hop(self):
        r = ReportEvidence()
        hit = dict(symbol="doWork", definition="main.rs:1", callers=[
            dict(symbol="start", call_site="run.rs:2", file="run.rs", confidence=0.8,
                 resolution="local_scope")])
        r.observe("code.search", {}, json.dumps(dict(hits=[hit])))
        report = r.render("Trace upstream callers of doWork through two hops.", "bogus")
        self.assertEqual(report["calls"][0]["chain"], ["start", "doWork"])
        self.assertIn("No second hop", report["markdown"])
        self.assertNotIn("bogus", report["markdown"])

    def test_other_owner_or_generated_bundle_is_not_production_evidence(self):
        r = ReportEvidence()
        r.hit(dict(symbol="Other::doWork", definition="lib.rs:3"))
        self.assertFalse(r.render("In MyClass, find doWork.", "")["citations"])
        r = ReportEvidence()
        r.hit(dict(symbol="doWork", definition="dist/main.js:3"))
        self.assertFalse(r.render("Who calls doWork in production?", "")["citations"])

    def test_filter_does_not_promote_model_prose_to_a_citation(self):
        r = ReportEvidence()
        report = r.render("What does doWork return?", "It returns true from src/wrong.rs file, line 1.")
        self.assertFalse(report["citations"])
        self.assertEqual(report["behavior"], "It returns true.")

    def test_escape_and_remove_code_blocks(self):
        self.assertNotIn("<", cell("<a href='x'>|\n"))
        self.assertNotIn("\n", cell("a\nb"))
        self.assertEqual(explanation("It returns false.\n```\nx.rs:5\n```"), "It returns false.")
