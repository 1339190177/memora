import json
import unittest
from unittest.mock import Mock

from ground import Turn, candidates, query


class GroundTest(unittest.TestCase):
    def test_anchors(self):
        self.assertEqual(query("Trace Queue::flush to disk."), "Queue::flush")
        self.assertEqual(query("Inspect Queue.flush here."), "Queue::flush")
        self.assertEqual(query("Check src/network/parseURI.ts."), "parseURI")
        self.assertEqual(query("Where does flush_now run?"), "flush_now")
        self.assertEqual(query("Where are caches cleared? Include lines."), "Where are caches cleared")

    def test_candidates_keep_co_located_methods(self):
        hits = [dict(name=name, path=file, snippet="x\ny", start=3, snippet_start=7)
                for name, file in [("Queue::flush", "a"), ("Store::flush", "b"),
                                   ("queue", "a"), ("Cache::flush", "a")]]
        rows = candidates(hits, "flush")
        self.assertEqual([row["symbol"] for row in rows], ["Queue::flush", "Cache::flush"])
        self.assertEqual([r["symbol"] for r in candidates(hits, "Store::flush")], ["Store::flush"])
        self.assertEqual(rows[0]["source"], ["7 x", "8 y"])

    def test_host_budget_and_permissions(self):
        grant = dict(name="tool.search", arguments={"query": "code.explain"},
                     error=False, callable=["code.explain"], result_bytes=2)
        rpc = Mock(return_value={"content": [{"text": '{"hits":[]}'}]})
        for event, count in [(dict(grant, error=True), 1), (dict(grant, callable=[]), 1),
                             (grant, 8)]:
            self.assertEqual(Turn("Queue.flush").observe(rpc, [event]*count, event, "{}"), "{}")
        rpc.assert_not_called()
        state = Turn("Queue.flush")
        calls = [grant] * 7
        state.observe(rpc, calls, grant, "{}")
        rpc.assert_called_once_with("tools/call", {"name": "code.search", "arguments": {"query": "Queue::flush"}})
        self.assertEqual(len(calls), 8)
        self.assertEqual(calls[-1]["origin"], "host")
        self.assertTrue(state.repeat("code.search", {"query": "Queue::flush"}))
        self.assertIsNone(state.repeat("code.search", {"query": "Queue::flush", "limit": 3}))

    def test_no_host_lookup_for_explicit_identifiers_after_discovery(self):
        rpc = Mock()
        event = dict(name="tool.search", arguments={"query": "code.impact"},
                     error=False, callable=["code.impact"])
        for task in ("Find callers of runJob", "Find callers of run_job"):
            self.assertEqual(Turn(task).observe(rpc, [event], event, "{}"), "{}")
        rpc.assert_not_called()

    def test_one_lookup_even_after_more_model_queries(self):
        rpc = Mock(return_value={"content": [{"text": json.dumps({"hits": [
            dict(name="Queue::flush", path="queue.rs", start=15, snippet_start=16,
                 snippet="clear()")
        ]})}]})
        state = Turn("Queue.flush")
        event = dict(name="code.context", arguments={"query": "wrong"}, error=False)
        calls = [event]
        result = json.loads(state.observe(rpc, calls, event, "{}"))
        self.assertEqual(result["question_matches"][0]["source"], ["16 clear()"])
        self.assertEqual(calls[-1]["symbols"], ["Queue::flush"])
        other = dict(event, arguments={"query": "next"})
        calls.append(other)
        self.assertEqual(state.observe(rpc, calls, other, "{}"), "{}")
        rpc.assert_called_once()

    def test_repeat_never_replays_a_grant_or_blocks_disambiguation(self):
        turn = Turn("Why?")
        params = {"call": "code.explain", "arguments": {"symbol": "key"}}
        event = dict(name="tool.search", arguments=params, error=False)
        turn.observe(None, [event], event, "{}")
        scoped = dict(params, arguments={"symbol": "key", "file": "a"})
        self.assertIsNone(turn.repeat("tool.search", scoped))
        self.assertIsNone(turn.repeat("code.read", params))
        self.assertEqual(json.loads(turn.repeat("tool.search", dict(reversed(list(params.items()))))),
                         {"duplicate_of_request": 1})
        self.assertTrue(turn.finish)
        self.assertIsNone(Turn("Why?").repeat("tool.search", params))

    def test_denials_remain_retryable_and_handle_refresh_resets_reads(self):
        turn = Turn("Queue.flush")
        denied = dict(name="tool.search", arguments={"call": "code.def"}, error=True)
        turn.observe(None, [denied], denied, "not authorized")
        self.assertIsNone(turn.repeat(denied["name"], denied["arguments"]))
        read = dict(name="code.read", arguments={"handle": "abc"}, error=True)
        turn.observe(None, [read], read, "unknown or expired context handle")
        context = dict(name="code.context", arguments={"query": "Queue::flush"}, error=False)
        turn.observe(None, [read, context], context, "{}")
        self.assertIsNone(turn.repeat("code.read", read["arguments"]))
