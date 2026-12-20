import json
import unittest

from efficiency import contains, permitted, score, tasks


def call(name, args, data, error=False):
    return (dict(method="tools/call", params=dict(name=name, arguments=args)),
            dict(result=dict(isError=error, content=[dict(text=json.dumps(data))])))


class EfficiencyTest(unittest.TestCase):
    def test_frozen(self):
        rows = tasks()
        self.assertEqual(len(rows), 100)
        self.assertEqual(len({r["query"] for r in rows}), 100)
        self.assertEqual(sum(r["group"] == "cross" for r in rows), 20)
        for row in rows:
            self.assertLessEqual(len(row["query"].encode()), 256)
            self.assertTrue(all(row["anchors"].split("|")))

    def test_read_only(self):
        self.assertTrue(permitted(dict(name="checkpoint.show")))
        self.assertFalse(permitted(dict(name="memory.store")))
        self.assertFalse(permitted(dict(name="tool.search", arguments={"call": "memory.list"})))

    def test_trace_diagnostics(self):
        trace = [
            (dict(method="tools/list"), dict(result=dict(tools=[dict(name="checkpoint.show")]))),
            call("tool.search", dict(query="foo"), {"tools": []}),
            call("tool.search", dict(query="checkpoint.show"), {"tools": [dict(name="checkpoint.show")]}),
            call("checkpoint.list", {}, [{"id": "good"}]),
            call("checkpoint.list", {}, [{"id": "good"}]),
            call("checkpoint.show", {"id": "bad"}, "guessed", True),
            call("checkpoint.show", {"id": "good"}, {"status": "found"}),
        ]
        result = score(dict(anchors="good|found"), trace, "good found")
        for key in ("repeats", "empty", "redundant", "errors", "unmatched_ids", "passed"):
            self.assertEqual(result[key], 1, key)
        self.assertFalse(score(dict(anchors="guessed"), trace, "guessed")["passed"])
        self.assertFalse(score(dict(anchors="found"), trace, "missing")["passed"])
        self.assertFalse(contains("14 times", "4 times"))
        self.assertFalse(contains("memory:21", "memory:2"))

    def test_evidence_contracts(self):
        rows = tasks("evidence")
        self.assertEqual(len({row["query"] for row in rows}), 12)
        for row in rows:
            self.assertLessEqual(len(row["query"].encode()), 256)
            self.assertEqual(len(row["anchors"].split("|")), len(row["fields"].split("|")))
        row = dict(anchors="memory:7|8 days|author", fields="7.aliases|7.summary|9.agents")
        node = dict(memory_id=7, aliases=["memory:7"], summary="Hold for 8 days.")
        detail = dict(memory=dict(id=9), agents=["author"])
        answer = "memory:7 8 days author"

        def check(n, d):
            trace = [call("knowledge.query", {}, [n]), call("memory.explain", {}, d)]
            return score(row, trace, answer)["passed"]

        self.assertTrue(check(node, detail))
        self.assertFalse(check(dict(node, memory_id=8), detail))
        self.assertFalse(check(dict(node, aliases=[], source="memory:7"), detail))
        self.assertFalse(check(node, dict(detail, memory=dict(id=7))))
        self.assertFalse(check(node, dict(detail, agents=["coauthor"])))
