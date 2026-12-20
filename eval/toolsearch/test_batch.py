"""Exercise a parallel response despite parallel_tool_calls=False."""
from io import StringIO
import json
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from code_probe import run
from staged import CORE
from test_source_view import function


class BatchTests(unittest.TestCase):
    def probe(self, isolate=True, stale=False, tail="tool.search", selective=False):
        tools = [dict(name=n, inputSchema={}, description=n) for n in sorted(CORE)]
        hits = dict(hits=[function()], stale=stale)
        results = [{}, dict(tools=tools), dict(content=[dict(text='{"hits":[]}')]),
                   dict(content=[dict(text=json.dumps(hits))]),
                   dict(isError=True, content=[dict(text="permission denied")])]
        if selective and tail == "code.search":
            more = {"hits": [function(), function("competingFunction")]}
            results[-1] = dict(content=[dict(text=json.dumps(more))])
        stdout = "".join(json.dumps(dict(id=i, result=r))+"\n" for i, r in enumerate(results, 1))
        proc = SimpleNamespace(stdin=StringIO(), stdout=StringIO(stdout))
        batch = [dict(id=str(i), type="function",
                      function=dict(name=name, arguments=json.dumps(args)))
                 for i, (name, args) in enumerate([
                     ("code.search", dict(query="nearby")),
                     (tail, dict(query="related") if tail == "code.search" else dict(call="memory.store", arguments={}))])]
        requests = []

        def generate(req, **kwargs):
            requests.append(json.loads(req.data))
            message = dict(role="assistant", content="done")
            if len(requests) == 1:
                message = dict(role="assistant", tool_calls=batch)
            return StringIO(json.dumps(dict(choices=[dict(message=message)])))

        opts = SimpleNamespace(port=1, staged=True, citations=True, grounded=True,
                               verify_citations=True, render_evidence=True,
                               focus_evidence=True, source_view=True, isolate_batch=isolate,
                               select_evidence=selective)
        with patch("code_probe.urlopen", generate):
            record = run(proc, opts, "What does lookupValue return?")
        sent = [json.loads(line) for line in proc.stdin.getvalue().splitlines()]
        self.assertEqual(len([x for x in sent if x["method"] == "tools/call"]), len(record["calls"]))
        self.assertEqual(len(requests), 2)
        self.assertEqual(len(requests[0]["tools"]), 4)
        self.assertFalse(requests[0]["parallel_tool_calls"])
        replies = [m for m in requests[1]["messages"] if m["role"] == "tool"]
        self.assertEqual([r["tool_call_id"] for r in replies], ["0", "1"])
        return record, replies, requests[1]

    def test_cancel_without_dispatch_or_fabricated_evidence(self):
        record, replies, final = self.probe()
        self.assertEqual(len(record["calls"]), 2)
        self.assertEqual(record["skipped"], [dict(id="1", name="tool.search")])
        self.assertIn("return x", replies[0]["content"])
        self.assertEqual(json.loads(replies[1]["content"]), dict(status="not_executed"))
        self.assertNotIn("tools", final)

    def test_default_and_stale_keep_server_denials(self):
        for isolate, stale in [(False, False), (True, True)]:
            record, replies, _ = self.probe(isolate, stale)
            self.assertFalse(record.get("skipped"))
            self.assertTrue(record["calls"][-1]["error"])
            self.assertEqual(replies[1]["content"], "permission denied")

    def test_selective_search_runs_but_only_target_reaches_model_and_review(self):
        record, replies, _ = self.probe(False, tail="code.search", selective=True)
        self.assertEqual(len(record["calls"]), 3)
        self.assertTrue(record["calls"][-1]["selected"])
        self.assertEqual(json.loads(replies[-1]["content"])["hidden_hits"], 1)
        self.assertNotIn("competingFunction", replies[-1]["content"])
        self.assertNotIn("competingFunction", json.dumps(record["review"]))

    def test_selective_preserves_permission_denial(self):
        record, replies, _ = self.probe(False, selective=True)
        self.assertTrue(record["calls"][-1]["error"])
        self.assertEqual(replies[-1]["content"], "permission denied")

    def test_unknown_tool_is_still_rejected(self):
        with self.assertRaisesRegex(ValueError, "unexpected tool"):
            self.probe(tail="unknown")
