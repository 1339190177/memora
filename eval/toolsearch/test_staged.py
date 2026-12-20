import json
import unittest

from staged import CORE, GRANTS, Staged, inputs


class StagedTest(unittest.TestCase):
    def setUp(self):
        self.initial = [
            dict(name=name, description=name,
                 inputSchema=inputs({"query": {"type": "string"}}))
            for name in sorted(CORE)
        ]
        self.view = Staged(self.initial, GRANTS)
        self.target = "code.impact"
        self.args = {"query": self.target}
        self.page = dict(callable=[self.target], tools=[dict(
            name=self.target, description="Read impact",
            inputSchema=inputs({"symbol": {"type": "string"}}))])

    def test_only_granted_exact_discovery_switches_schema(self):
        original = json.dumps(self.view.tools)
        for page in [dict(self.page, callable=[]), dict(self.page, tools=[])]:
            text = json.dumps(page)
            self.assertEqual(self.view.observe("tool.search", self.args, text, False), text)
        for name, args, error in [
            ("code.read", self.args, False),
            ("tool.search", self.args, True),
            ("tool.search", {"query": "code.def"}, False),
            ("tool.search", {"query": self.target, "call": self.target}, False),
        ]:
            text = json.dumps(self.page)
            self.assertEqual(self.view.observe(name, args, text, error), text)
        self.assertEqual(json.dumps(self.view.tools), original)
        text = self.view.observe("tool.search", self.args, json.dumps(self.page), False)
        self.assertEqual(json.loads(text), {"callable": [self.target], "required": ["symbol"]})
        self.assertEqual(len(self.view.tools), 4)
        schema = self.view.search["parameters"]
        self.assertEqual(schema["required"], ["call", "arguments"])
        self.assertEqual(schema["properties"]["call"]["enum"], [self.target])
        self.assertEqual(schema["properties"]["arguments"]["required"], ["symbol"])
        self.assertEqual(json.dumps(Staged(self.initial, GRANTS).tools), original)

    def test_only_ambiguous_results_request_a_file(self):
        self.page["tools"][0]["inputSchema"]["properties"]["file"] = {"type": "string"}
        self.view.observe("tool.search", self.args, json.dumps(self.page), False)
        args = {"call": self.target, "arguments": {"symbol": "parse"}}
        single = json.dumps({"definitions": [{"path": "a.rs"}]})
        self.assertEqual(self.view.observe("tool.search", args, single, False), single)
        text = json.dumps({"definitions": [{"path": "b.rs"}, {"path": "a.rs"}]})
        self.assertEqual(self.view.observe("tool.search", args, text, True), text)
        reply = self.view.observe("tool.search", args, text, False)
        self.assertEqual(json.loads(reply)["files"], ["a.rs", "b.rs"])
        params = self.view.search["parameters"]["properties"]["arguments"]
        self.assertEqual(params["required"], ["symbol", "file"])
        self.assertNotIn("a.rs", json.dumps(self.view.tools))
        self.assertEqual(args["arguments"], {"symbol": "parse"})

    def test_host_grant_intersection(self):
        with self.assertRaises(ValueError):
            Staged(self.initial, ["memory.store"])
        view = Staged(self.initial, ["memory.store", "code.def"])
        text = json.dumps(self.page)
        self.assertEqual(view.observe("tool.search", self.args, text, False), text)
        self.assertEqual(view.search["parameters"]["properties"]["query"]["enum"], ["code.def"])
