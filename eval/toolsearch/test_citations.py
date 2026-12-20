import json
import unittest

from citations import cite, cited_hit
from ground import Turn


def symbol(name):
    return dict(id=name, qualified=name, path=f"{name}.rs", start=1)


def hop(name, depth, via=None):
    return dict(symbol=symbol(name), depth=depth, via_id=via, line=14,
                resolution="local", confidence=0.9)


class CitationTest(unittest.TestCase):
    def test_indirect_call_sites_belong_to_actual_callers(self):
        report = dict(definitions=[symbol("root")],
                      callers=[hop("top", 2, "middle"), hop("middle", 1)],
                      callees=[hop("child", 1), hop("leaf", 2, "child")])
        result = json.loads(cite("tool.search", {"call": "code.impact"},
                                 json.dumps(report), False))
        self.assertEqual(result["call_edges"], [
            "depth 2 | top.rs:14 | top -> middle | local | confidence 0.9",
            "depth 1 | middle.rs:14 | middle -> root | local | confidence 0.9",
            "depth 1 | root.rs:14 | root -> child | local | confidence 0.9",
            "depth 2 | child.rs:14 | child -> leaf | local | confidence 0.9",
        ])

    def test_no_inferred_graph_or_permission(self):
        args = {"call": "code.impact"}
        for raw in ['{"ambiguous":true}', json.dumps(dict(
                definitions=[symbol("root")], callers=[hop("top", 2, "absent")], callees=[]))]:
            self.assertEqual(cite("tool.search", args, raw, False), raw)
        self.assertEqual(cite("tool.search", args, "denied", True), "denied")
        self.assertEqual(cite("tool.search", {"query": "x"}, "{}", False), "{}")

    def test_guard_and_later_body_are_not_contiguous(self):
        hit = dict(name="run", path="lib", start=4, opening_lines=["run()", "guard"],
                   snippet_start=35, snippet="\nresult\n\nreturn")
        self.assertEqual(cited_hit(hit)["source"],
                         ["lib:4  run()", "lib:5  guard", "lib:36  result", "lib:38  return"])
        raw = json.dumps(dict(hits=[hit] * 5, stale=["lib"]))
        result = json.loads(cite("code.search", {}, raw, False))
        self.assertEqual(result["hidden_hits"], 2)
        self.assertEqual(result["stale"], ["lib"])

    def test_discovery_supplement_keeps_original_shape(self):
        hit = dict(name="A::go", path="lib", start=7, snippet="go()", snippet_start=7)

        def rpc(method, params):
            return {"content": [{"text": json.dumps({"hits": [hit]})}]}

        def supplement(render, name, target="code.impact"):
            event = dict(name=name, arguments={"query": target},
                         error=False, callable=[target])
            return Turn("A.go", render).observe(rpc, [event], event, "{}")

        self.assertEqual(supplement(None, "tool.search"), supplement(cited_hit, "tool.search"))
        self.assertIn("lib:7", supplement(cited_hit, "code.search"))
        self.assertIn("lib:7", supplement(cited_hit, "tool.search", "code.def"))

    def test_read_page_uses_its_own_coordinate_and_retains_byte_cursor(self):
        page = dict(path="f", text="甲\n乙", start=1, offset=12, next_offset=19)
        raw = json.dumps(page)
        self.assertEqual(cite("code.read", {}, raw, False), raw)
        page["page_start"] = 5
        result = json.loads(cite("code.read", {}, json.dumps(page), False))
        self.assertEqual(result["text"], "f:5  甲\nf:6  乙")
        self.assertEqual(result["next_offset"], 19)
