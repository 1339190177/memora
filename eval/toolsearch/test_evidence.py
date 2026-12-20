import json
import unittest

from evidence import project


class EvidenceTest(unittest.TestCase):
    def test_direction_and_line_anchors(self):
        root = dict(path="src/a", qualified="A", start=10)
        other = dict(path="src/b", qualified="B", start=20)
        edge = dict(symbol=other, line=42, confidence=0.8, resolution="explicit_import")
        raw = json.dumps(dict(definitions=[root], callers=[edge], callees=[edge]))
        result = json.loads(project("tool.search", {"call": "code.explain"}, raw, False))
        self.assertEqual(result["location"], "src/a:10")
        self.assertEqual(result["direct_call_sites"], [dict(
            caller="B", file="src/b", call_line=42, confidence=0.8, resolution="explicit_import")])
        self.assertEqual(result["outgoing_calls"], [dict(
            callee="B", destination="src/b", call_line=42, confidence=0.8, resolution="explicit_import")])

    def test_search_call_line_always_belongs_to_caller(self):
        neighbor = dict(path="b.rs", name="B", call_line=70)
        hit = dict(path="a.rs", name="A", start=6, callers=[neighbor], callees=[neighbor])
        result = json.loads(project("code.search", {}, json.dumps(dict(hits=[hit])), False))
        self.assertEqual(result["hits"][0]["callers"][0]["call_site"], "b.rs:70")
        self.assertEqual(result["hits"][0]["callees"][0]["call_site"], "a.rs:70")

    def test_read_offsets(self):
        page = dict(text="一\n二", start=12, offset=0, next_offset=7)
        result = json.loads(project("code.read", {}, json.dumps(page), False))
        self.assertEqual(result["text"], "12 一\n13 二")
        self.assertEqual(result["next_offset"], 7)
        page["offset"] = 7
        raw = json.dumps(page)
        self.assertEqual(project("code.read", {}, raw, False), raw)

    def test_preserve_authorization_and_disambiguation(self):
        for args, text, error in [
            ({"call": "code.explain"}, "denied", True),
            ({"query": "code.def"}, '{"callable":["code.def"]}', False),
            ({"call": "code.def"}, '{"ambiguous":true,"files":["a","b"]}', False),
            ({"call": "code.explain"}, '{"definitions":[]}', False),
        ]:
            self.assertEqual(project("tool.search", args, text, error), text)

    def test_bounded_pages_keep_handles_and_report_omissions(self):
        entry = dict(path="src/a", start=7, end=10, handle="version-bound")
        raw = json.dumps(dict(entries=[entry] * 6, omitted=2, text_scan_limited=True))
        result = json.loads(project("code.context", {}, raw, False))
        self.assertEqual(result["entries"][0]["handle"], entry["handle"])
        self.assertEqual(len(result["entries"]), 3)
        self.assertEqual(result["hidden_entries"], 3)
        self.assertEqual(result["omitted"], 2)
        self.assertTrue(result["text_scan_limited"])
        hit = dict(entry, name="x", snippet="foo\nbar", snippet_start=8)
        result = json.loads(project("code.search", {}, json.dumps(dict(hits=[hit] * 7)), False))
        self.assertEqual(result["hidden_hits"], 3)
        self.assertEqual(result["hits"][0]["source"], "8 foo\n9 bar")
