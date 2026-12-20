import json
import unittest

from verify_citations import Evidence


def source(text, path="a.rs", start=9):
    e = Evidence()
    page = dict(path=path, page_start=start, start=1, offset=25,
                text="\n".join(f"{path}:{n}  {row}" for n, row in enumerate(text, start)))
    e.observe("code.read", {}, json.dumps(page))
    return e


def graph():
    e = Evidence()
    e.observe("tool.search", {"call": "code.impact"}, json.dumps(dict(
        symbol="end", definition="end.rs:4", call_edges=[
            "depth 1 | src/mid.rs:8 | middle -> end | local_scope | confidence 0.9",
            "depth 2 | main.rs:12 | entry -> middle | explicit_import | confidence 1.0"])))
    return e


class VerifyTest(unittest.TestCase):
    def test_page_and_quote(self):
        e = source(["send(data);", "}"])
        raw = "Return at `a.rs:10`:\n\n```lang\nsend(data);\n```"
        r = e.review(raw)
        self.assertEqual(r["text"], raw.replace("a.rs:10", "a.rs:9"))
        self.assertEqual(r["quotations"], {"send(data);": "a.rs:9"})
        self.assertEqual(e.review(r["text"])["changes"], [])

    def test_repeated_or_unseen_statement(self):
        for lines in [["go(data);", "}", "go(data);"], ["go(data);"]]:
            e = source(lines)
            self.assertFalse(e.review("`a.rs:10`: `go(data);`")["changes"])
        e = source(["go(data);", "return;"])
        self.assertFalse(e.review("`a.rs:10`: `go(data);` and `return;`")["changes"])

    def test_separate_sentences_and_unsafe_paths(self):
        e = graph()
        self.assertFalse(e.review("entry -> middle. An unrelated site is other.rs:3")["changes"])
        e.observe("tool.search", {"call": "code.def"}, json.dumps({
            "definitions": [dict(qualified="jump", path="a/../b.rs", start=2)]}))
        self.assertFalse(e.review("The definition of `jump` is at x.rs:1")["changes"])

    def test_no_rewrites_in_code_or_multiple_sites(self):
        e = graph()
        for raw in ["```\nentry -> middle a.rs:5\n```",
                    "entry -> middle a.rs:5 and a.rs:6"]:
            self.assertEqual(e.review(raw)["text"], raw)

    def test_exact_edge_and_reversed_edge(self):
        e = graph()
        r = e.review("entry -> middle at other.rs:3")
        self.assertEqual(r["text"], "entry -> middle at main.rs:12")
        self.assertEqual(r["graph"][0]["site"], "main.rs:12")
        for raw in ["middle -> entry", "`middle` calls `entry`",
                    "The caller of `entry` is `middle`", "`entry` is called by `middle`"]:
            self.assertEqual(e.review(raw)["unresolved"][0]["reason"], "unsupported edge")
        self.assertFalse(e.review("These calls are direct.")["unresolved"])

    def test_depth_resolution_confidence_and_site(self):
        r = graph().review("src/mid.rs:8 -> end\nmain.rs:12 -> middle depth 1 "
                           "confidence 0.5 resolution local_scope\nAll callers are at depth two")
        self.assertEqual([edge["depth"] for edge in r["graph"]], [1, 2])
        self.assertEqual(len(r["unresolved"]), 4)
        self.assertEqual(graph().review("main.rs:12 -> end")["unresolved"][0]["reason"],
                         "unsupported call site")

    def test_unique_definition_and_session_isolation(self):
        raw = "The definition of `end` is in `wrong.rs:7`."
        e = graph()
        self.assertIn("end.rs:4", e.review(raw)["text"])
        self.assertEqual(Evidence().review(raw)["text"], raw)
        e.observe("tool.search", {"call": "code.def"}, json.dumps({
            "definitions": [dict(qualified="end", path="other.rs", start=1)]}))
        self.assertEqual(e.review(raw)["text"], raw)

    def test_grounded_matches_and_stale_search(self):
        hit = dict(symbol="work", file="lib.rs", line=3, source=["3 fn work() {}"])
        e = Evidence()
        e.observe("tool.search", {"query": "code.def"}, json.dumps(
            dict(result={"callable": ["code.def"]}, question_matches=[hit])))
        self.assertEqual(e.review("`work`")["definitions"], {"work": "lib.rs:3"})
        e = Evidence()
        e.observe("code.search", {}, json.dumps(dict(hits=[hit], stale=["lib.rs"])))
        self.assertFalse(e.review("`work`")["definitions"])

    def test_destination_is_not_call_site(self):
        e = Evidence()
        e.observe("tool.search", {"call": "code.explain"}, json.dumps(dict(
            definition="a", location="a.rs:1", direct_call_sites=[], outgoing_calls=[
                dict(callee="b", destination="b.rs", call_line=5,
                     resolution="explicit_import", confidence=1.0)])))
        self.assertFalse(e.review("`b` in `b.rs` at line 5")["unresolved"])
        self.assertEqual(e.review("a -> b at b.rs:5")["text"], "a -> b at a.rs:5")
