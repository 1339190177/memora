"""Check profiles, recovery and history against an isolated real stdio server."""
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from bench import client
from workflows import call, seed, seed_media


def verify(binary, root):
    seed(binary, root)
    history = root / "edges.sqlite"
    for mode in ["standard", "lean", "guided"]:
        flags = ["--tool-profile", mode, "--tool-task", "checkpoint.list then checkpoint.show"]
        with client(binary, "default", flags=flags, fixture=root) as send:
            tools = {t["name"]: t for t in send("tools/list", {})["tools"]}
            assert {"checkpoint.list", "checkpoint.show"} <= tools.keys()
            if mode != "standard":
                assert '"uint"' not in json.dumps(tools)
            failure = send("tools/call", dict(name="checkpoint.show", arguments={"id": "wc_missing"}))
            assert failure["isError"]
            if mode != "standard":
                assert "checkpoint.show" in failure["content"][-1]["text"]
            ident = call(send, "checkpoint.list")[0]["id"]
            detail = call(send, "checkpoint.show", id=ident)
            assert detail["changes"][0]["path"] == "src/parcel.rs"
            assert ("branch" in detail) == (mode == "standard")
            assert not send("tools/call", dict(name="tool.search", arguments={"query": "memory.list"}))["isError"]
    flags = ["--tool-profile", "guided", "--tool-task", "knowledge.query then knowledge.inspect then memory.explain",
             "--tool-history", str(history)]
    for _ in range(2):
        with client(binary, "default", flags=flags, fixture=root) as send:
            visible = {t["name"] for t in send("tools/list", {})["tools"]}
            assert {"knowledge.query", "knowledge.inspect", "memory.explain"} <= visible
            node = call(send, "knowledge.query", query="retry")[0]
            detail = call(send, "knowledge.inspect", id=node["id"])
            explanation = call(send, "memory.explain", id=detail["node"]["memory_id"])
            assert "codex" in json.dumps(explanation)
    with sqlite3.connect(history) as db:
        assert set(db.execute("SELECT * FROM memora_read_edges")) == {
            ("knowledge.query", "knowledge.inspect", 2),
            ("knowledge.inspect", "memory.explain", 2),
        }


def verify_sources(binary, root):
    seed_media(binary, root)
    task = "knowledge.query then memory.list then memory.explain"
    flags = ["--tool-profile", "guided", "--tool-task", task]
    with client(binary, "default", flags=flags, fixture=root) as send:
        visible = {t["name"] for t in send("tools/list", {})["tools"]}
        assert {"knowledge.query", "memory.list", "memory.explain"} <= visible
        assert "knowledge.inspect" not in visible

        def nodes(key, **args):
            return call(send, "knowledge.query", query="memory:" + key, **args)

        assert [n["memory_id"] for n in nodes("*")] == [4, 3, 2, 1]
        node, = nodes("3")
        assert node["aliases"] == ["memory:3"] and node["source"] == "memory:3"
        assert call(send, "memory.explain", id=node["memory_id"])["agents"] == ["lumen"]
        assert not nodes("5") and not nodes("999")
        for args in (dict(query="memory:0"), dict(query="memory:bad"),
                     dict(query="memory:*", include_candidates=True), dict(query="memory:*", limit=0)):
            assert send("tools/call", dict(name="knowledge.query", arguments=args))["isError"]
        # Keep the original connection alive while review state changes.
        subprocess.run([binary, "--project", root, "--db", root / "db", "--home", root / "home",
                        "review", "4", "revoke"], check=True, stdout=subprocess.DEVNULL)
        assert not nodes("4")
        assert nodes("*", limit=1) == [node]
        with sqlite3.connect(root / "db") as db:
            db.execute("UPDATE knowledge_node SET present=0 WHERE memory_id=3")
            db.execute("UPDATE knowledge_node SET project='other' WHERE memory_id=2")
            db.execute("UPDATE knowledge_node SET review_state='pending' WHERE memory_id=1")
        assert not nodes("*")
    with client(binary, "default", flags=[*flags, "--tool-task-tokens", "1"], fixture=root) as send:
        visible = {t["name"] for t in send("tools/list", {})["tools"]}
        assert not visible.intersection({"knowledge.query", "memory.list", "memory.explain"})


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        verify(sys.argv[1], Path(directory).resolve())
    with tempfile.TemporaryDirectory() as directory:
        verify_sources(sys.argv[1], Path(directory).resolve())
    print("Profiles, memory sources, recovery and cross-connection read history passed")
