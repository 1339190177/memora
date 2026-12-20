import json
import unittest

from citations import cited_hit
from client_report import wanted
from focused import FocusedTurn, identifier


class FocusTests(unittest.TestCase):
    def setUp(self):
        self.task = "In BufferReader, what does reset return?"
        self.turn = FocusedTurn(self.task, cited_hit)
        self.hit = dict(name="BufferReader::reset", kind="function", path="reader.rs",
                        start=2, end=4, snippet_start=2, snippet_end=4,
                        snippet="fn reset() {\n    true\n}")

    def test_owner_and_report_agree(self):
        key = identifier(self.task)
        self.assertEqual(key, "BufferReader::reset")
        definitions = {key: {"reader.rs:2"}, "Wrong::reset": {"other.rs:3"}}
        self.assertEqual(wanted(self.task, definitions, key), [(key, "reader.rs:2")])
        definitions[key].add("alt.rs:1")
        self.assertFalse(wanted(self.task, definitions, key))
        self.assertEqual(identifier("Who directly calls Parse?"), "Parse")
        self.assertNotEqual(identifier("When does it strip the suffix?"), "it")

    def test_discovery_only_adds_one_core_search(self):
        event = dict(name="tool.search", arguments={"query": "code.def"},
                     callable=["code.def"], error=False)
        calls = [event]

        def rpc(method, args):
            self.assertEqual(method, "tools/call")
            self.assertEqual(args, dict(name="code.search", arguments={"query": "BufferReader::reset"}))
            return {"content": [{"text": json.dumps(dict(hits=[self.hit]))}]}

        text = self.turn.observe(rpc, calls, event, "{}")
        self.assertTrue(self.turn.finish)
        self.assertEqual(json.loads(text)["question_matches"][0]["source"][1], "reader.rs:3  true")
        self.turn.observe(self.fail, calls, event, "{}")
        self.assertEqual(len(calls), 2)

    def test_no_lookup_for_failure_unavailable_or_budget(self):
        event = dict(name="tool.search", arguments={"query": "code.def"}, error=False)
        for change, count in [({"error": True}, 1), ({"callable": []}, 1),
                              ({"callable": ["code.def"]}, 8)]:
            turn = FocusedTurn(self.task, cited_hit)
            self.assertEqual(turn.observe(self.fail, [event]*count, event | change, "{}"), "{}")

    def test_incomplete_or_ambiguous(self):
        for result in [dict(stale=True, hits=[self.hit]), dict(hits=[self.hit]*2),
                       dict(hits=[dict(self.hit, name="Wrong::reset")])]:
            self.assertFalse(self.turn.matches(result, False))
        for change in [dict(end=8), dict(snippet="a\nb"), dict(snippet="a\nb\n"+"c"*201)]:
            self.turn.matches(dict(hits=[self.hit | change]), False)
            self.assertFalse(self.turn.finish)

    def test_no_stop_on_graph_or_comparison(self):
        for task in ["Compare BufferReader.reset and Other.reset",
                     "Who directly calls BufferReader.reset?"]:
            turn = FocusedTurn(task, cited_hit)
            turn.matches(dict(hits=[self.hit]), True)
            self.assertFalse(turn.finish)
